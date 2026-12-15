//! 截图只缓存最近一次已打码的 PNG 摘要与识别行。历史调度和扩展替换共用失效栅栏。
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{
    client,
    protocol::{Outcome, Request, Response, TextLine},
};
use crate::{
    extensions::OcrTarget,
    i18n::commands::{label, Key},
    root::CoreInner,
};

// OCR 扩展在 10 秒无消息时自行退出，命中缓存不延长进程寿命。
const KEEP_WARM: Duration = Duration::from_secs(8);

pub(super) struct Recent {
    at: Instant,
    exe: PathBuf,
    digest: blake3::Hash,
    lines: Vec<TextLine>,
    client: client::Client,
}

impl Recent {
    fn available(&self, exe: &Path) -> bool {
        self.exe == exe && self.at.elapsed() < KEEP_WARM
    }
}

/// 同一图片在不同临时路径也能复用。摘要计算放在工作线程，不保留原始图像。
pub(crate) async fn recognize_file(
    core: &Arc<CoreInner>,
    path: &Path,
) -> anyhow::Result<(Vec<TextLine>, String)> {
    let _serial = core.ocr.probe_lock.lock().await;
    let (engine, exe) = core
        .extensions
        .resolve_ppocr(OcrTarget::Screenshot)
        .ok_or_else(|| anyhow::anyhow!(label(core.language(), Key::ScreenshotNeedsPpOcr)))?;
    let path = path.to_owned();
    let (path, digest) = tokio::task::spawn_blocking(move || {
        let hash = blake3::Hasher::new()
            .update_reader(std::fs::File::open(&path)?)?
            .finalize();
        Ok::<_, std::io::Error>((path, hash))
    })
    .await??;
    let warm = {
        let mut state = core.ocr.state();
        anyhow::ensure!(!state.stopped, "OCR stopped");
        if let Some(recent) = &state.screenshot {
            if recent.available(&exe) && recent.digest == digest {
                return Ok((recent.lines.clone(), engine.to_owned()));
            }
        }
        state.screenshot.take()
    };
    let _pause = core.ocr.suspend().await;
    let generation = core.ocr.state().generation;
    let worker = core.clone();
    let result = tokio::task::spawn_blocking(move || {
        let warm = warm
            .filter(|recent| recent.available(&exe))
            .map(|recent| recent.client);
        recognize(&worker, generation, &exe, &path, warm)
            .map(|(lines, client)| (lines, exe, client))
    })
    .await;
    let mut state = core.ocr.state();
    state.active_shot = None;
    anyhow::ensure!(
        !state.stopped && generation == state.generation,
        "OCR interrupted"
    );
    let (lines, exe, client) = result?.map_err(|err| {
        log::warn!("screenshot {engine} error: {err:#}");
        anyhow::anyhow!(label(core.language(), Key::ScreenshotPpOcrFailed))
    })?;
    {
        let at = Instant::now();
        state.screenshot = Some(Recent {
            at,
            exe,
            digest,
            lines: lines.clone(),
            client,
        });
        let owner = Arc::downgrade(core);
        core.rt.spawn(async move {
            tokio::time::sleep(KEEP_WARM).await;
            if let Some(core) = owner.upgrade() {
                let _serial = core.ocr.probe_lock.lock().await;
                let idle = core.ocr.state().screenshot.take_if(|s| s.at == at);
                if let Some(idle) = idle {
                    let _ = tokio::task::spawn_blocking(move || drop(idle)).await;
                }
            }
        });
    }
    Ok((lines, engine.to_owned()))
}

/// 直接提交首帧，无需额外探测。只对断开的旧进程重启一次。
fn recognize(
    core: &CoreInner,
    generation: u64,
    exe: &Path,
    path: &Path,
    mut warm: Option<client::Client>,
) -> anyhow::Result<(Vec<TextLine>, client::Client)> {
    loop {
        let reused = warm.is_some();
        let mut helper = match warm.take() {
            Some(helper) => helper,
            None => client::Client::start_screenshot(exe)?,
        };
        {
            let mut state = core.ocr.state();
            anyhow::ensure!(
                !state.stopped && state.generation == generation,
                "OCR interrupted"
            );
            state.active_shot = Some(helper.child.clone());
        }
        let response = helper.request(&Request::Recognize {
            job_id: super::protocol::SCREENSHOT_JOB.into(),
            path: path.to_string_lossy().into_owned(),
        });
        match response {
            Ok(Response::Recognize { job_id, outcome })
                if job_id == super::protocol::SCREENSHOT_JOB =>
            {
                match outcome {
                    Outcome::Done { lines, .. } => return Ok((lines, helper)),
                    Outcome::Failed { reason } | Outcome::Skipped { reason } => {
                        anyhow::bail!("{reason}")
                    }
                }
            }
            Err(error) if reused && error.kind() != std::io::ErrorKind::TimedOut => continue,
            Err(error) => return Err(error.into()),
            _ => anyhow::bail!("unexpected OCR response"),
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::testing::{block_on, Fixture};

    #[test]
    #[ignore = "需要已构建的 PP-OCR Tiny 扩展"]
    fn screenshot_helper_reuses_recovers_and_expires() {
        let fixture = Fixture::new();
        let core = fixture.start();
        let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../extensions/ppocr/target/release/kwikpaste-ext-ocr-tiny.exe");
        let staged = fixture.root().join("staged");
        std::fs::copy(exe, &staged).unwrap();
        block_on(core.install_extension(
            "ocr-tiny",
            "1.0.0",
            crate::extensions::OCR_PROTOCOL,
            &staged,
        ))
        .unwrap();
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../kwikpaste-ext-screenshot/fixtures");
        let doc = root.join("screenshot-en.png");
        let settings = root.join("screenshot-settings.png");
        let copy = fixture.root().join("copy.png");
        std::fs::copy(&doc, &copy).unwrap();
        let owner = core.0.clone();
        block_on(core.hop(async move {
            let recent = || {
                let state = owner.ocr.state();
                let s = state.screenshot.as_ref().unwrap();
                (s.at, s.client.child.clone())
            };
            let (first, _) = recognize_file(&owner, &doc)
                .await
                .map_err(crate::AppError::from)?;
            assert!(!first.is_empty());
            let (start, child) = recent();
            let (again, _) = recognize_file(&owner, &copy)
                .await
                .map_err(crate::AppError::from)?;
            assert_eq!(again, first);
            assert_eq!(recent().0, start);
            let (changed, _) = recognize_file(&owner, &settings)
                .await
                .map_err(crate::AppError::from)?;
            assert_ne!(changed, first);
            assert!(Arc::ptr_eq(&recent().1, &child));
            client::kill(&child);
            let (recovered, _) = recognize_file(&owner, &doc)
                .await
                .map_err(crate::AppError::from)?;
            assert_eq!(recovered, first);
            assert!(!Arc::ptr_eq(&recent().1, &child));
            tokio::time::sleep(KEEP_WARM + Duration::from_millis(500)).await;
            assert!(owner.ocr.state().screenshot.is_none());
            Ok(())
        }))
        .unwrap();
        block_on(core.shutdown()).unwrap();
    }
}
