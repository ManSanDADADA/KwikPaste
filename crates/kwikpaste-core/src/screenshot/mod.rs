//! 截图扩展的宿主桥接：监督常驻子进程，分派它的识字、翻译、复制、贴图和入库请求。
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::Context;
pub use kwikpaste_ext_protocol::ScreenshotMode;
use kwikpaste_ext_protocol::{
    CaptureFailure, ScreenshotCommand as Command, ScreenshotContent, ScreenshotContext,
    ScreenshotEvent as Event, ScreenshotReply as Reply, TranslateAvailability,
};
use tokio::sync::watch;

use crate::clipboard::{ClipboardPayload, ImagePayload};
use crate::extensions::process::ProcessHost;
use crate::root::CoreInner;
use crate::settings::Theme;
use crate::{Core, CoreEvent, Result};

/// 扩展写临时图片的目录；只有这里面的文件会被读取。
const TEMP_DIR: &str = "kwikpaste-screenshot";

#[derive(Default)]
pub(crate) struct ScreenshotService {
    sender: Mutex<Option<Arc<mpsc::SyncSender<Command>>>>,
    lifecycle: tokio::sync::Mutex<()>,
    task: Mutex<Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
    closed: AtomicBool,
}

impl ScreenshotService {
    fn send(&self, command: Command) -> anyhow::Result<()> {
        lock(&self.sender)
            .as_ref()
            .context("screenshot process is not running")?
            .try_send(command)
            .map_err(|err| anyhow::anyhow!("screenshot command queue unavailable: {err}"))
    }

    /// 安装操作串行调用；扩展已启用才运行，离线模式不影响它。
    pub async fn apply(&self, core: &Arc<CoreInner>) {
        let _lifecycle = self.lifecycle.lock().await;
        if self.closed.load(Ordering::Acquire)
            || !core.extensions.enabled("screenshot")
            || lock(&self.task).is_some()
        {
            return;
        }
        let (stop, receiver) = watch::channel(false);
        let task = core.rt.spawn(supervise(Arc::downgrade(core), receiver));
        *lock(&self.task) = Some((stop, task));
    }

    pub async fn stop(&self) {
        let _lifecycle = self.lifecycle.lock().await;
        let task = lock(&self.task).take();
        if let Some((stop, task)) = task {
            let _ = stop.send(true);
            if let Err(err) = task.await {
                log::warn!("screenshot supervisor join failed: {err}");
            }
        }
        lock(&self.sender).take();
    }

    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.stop().await;
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|p| p.into_inner())
}

/// 扩展需要知道的外部状态；任何一项变了都整份重发。
fn context(core: &CoreInner) -> ScreenshotContext {
    let settings = core.settings.snapshot();
    let language = core.language();
    let (first_language, second_language) =
        crate::translate::languages(&settings.extensions.translate, language);
    let translate = if core.extensions.resolve("translate").is_none() {
        TranslateAvailability::NotInstalled
    } else if core.offline() {
        TranslateAvailability::Offline
    } else {
        TranslateAvailability::Ready
    };
    ScreenshotContext {
        theme: match settings.appearance.theme {
            Theme::Auto => "auto",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
        .to_owned(),
        text_scale: settings.appearance.text_size.factor() as f32,
        locale: match language {
            crate::settings::Language::ZhCN => "zh-CN",
            crate::settings::Language::EnUS => "en-US",
        }
        .to_owned(),
        ocr: core
            .extensions
            .resolve_ppocr(crate::extensions::OcrTarget::Screenshot)
            .is_some(),
        translate,
        first_language,
        second_language,
        store_history: settings.extensions.screenshot.store_history,
        toolbar_layout: core
            .extensions
            .screenshot_toolbar_supported()
            .then_some(settings.extensions.screenshot.toolbar_layout),
    }
}

/// 设置或扩展变化后调用；进程没在跑就什么都不做。
pub(crate) fn context_changed(core: &CoreInner) {
    if lock(&core.screenshot.sender).is_none() {
        return;
    }
    if let Err(err) = core.screenshot.send(Command::Context(context(core))) {
        log::warn!("screenshot context not sent: {err}");
    }
}

/// 只在仍启用且非正常停机时重启，连续失败的退避不超过一分钟。
fn restart_delay(enabled: bool, stopping: bool, failures: u32) -> Option<Duration> {
    (enabled && !stopping)
        .then(|| Duration::from_secs(1u64 << failures.min(6)).min(Duration::from_secs(60)))
}

async fn supervise(core: Weak<CoreInner>, mut stop: watch::Receiver<bool>) {
    let mut failures = 0;
    loop {
        let Some(owner) = core.upgrade() else {
            break;
        };
        if *stop.borrow() || !owner.extensions.enabled("screenshot") {
            break;
        }
        let started = owner
            .extensions
            .resolve("screenshot")
            .context("screenshot executable missing")
            .and_then(|exe| {
                let mut host = ProcessHost::<Command, Event>::start_duplex(
                    "screenshot",
                    &exe,
                    &[],
                    kwikpaste_ext_protocol::MAX_FRAME_BYTES,
                )?;
                let events = host.take_events()?;
                Ok((host, events))
            });
        let mut error = None;
        match started {
            Ok((mut host, mut rx)) => {
                let sender = host.sender().ok().map(Arc::new);
                let reply_to = sender.as_ref().map(Arc::downgrade).unwrap_or_default();
                *lock(&owner.screenshot.sender) = sender;
                context_changed(&owner);
                let at = Instant::now();
                drop(owner);
                loop {
                    let event = tokio::select! {
                        _ = stop.changed() => break,
                        event = rx.recv() => event,
                    };
                    match event {
                        Some(Ok(event)) => {
                            let Some(owner) = core.upgrade() else {
                                break;
                            };
                            let tasks = owner.rt.clone();
                            tasks.spawn(serve(owner, event, reply_to.clone()));
                        }
                        Some(Err(err)) => {
                            error = Some(err.to_string());
                            break;
                        }
                        None => {
                            error = Some("extension events disconnected".to_owned());
                            break;
                        }
                    }
                }
                // 先解除事件通道背压，再等待读写线程退出。
                drop(rx);
                if let Some(owner) = core.upgrade() {
                    lock(&owner.screenshot.sender).take();
                    owner.translate.clear_screenshot();
                }
                if let Err(err) = tokio::task::spawn_blocking(move || host.stop()).await {
                    log::warn!("screenshot stop task failed: {err}");
                }
                if at.elapsed() >= Duration::from_secs(60) {
                    failures = 0;
                }
            }
            Err(err) => error = Some(err.to_string()),
        }
        let Some(owner) = core.upgrade() else {
            break;
        };
        if let Some(error) = &error {
            log::warn!("screenshot process failed: {error}");
        }
        let delay = restart_delay(
            owner.extensions.enabled("screenshot"),
            *stop.borrow(),
            failures,
        );
        drop(owner);
        let Some(delay) = delay else {
            break;
        };
        failures = failures.saturating_add(1);
        tokio::select! { _ = stop.changed() => break, _ = tokio::time::sleep(delay) => {} }
    }
}

/// 处理扩展的一个请求；除 `CaptureFailed` 外都回一个 `Reply`。
async fn serve(core: Arc<CoreInner>, event: Event, reply_to: Weak<mpsc::SyncSender<Command>>) {
    let (job_id, result) = match event {
        Event::CaptureFailed { reason } => {
            core.events.emit(CoreEvent::ScreenshotCaptureFailed {
                permission: matches!(reason, CaptureFailure::Permission),
            });
            return;
        }
        Event::Recognize { job_id, path } => (job_id, recognize(&core, &path).await),
        Event::Translate {
            job_id,
            paragraphs,
            target,
        } => {
            // 进度允许被背压丢弃，最终帧总是完整的。旧扩展只识别 Reply。
            let mut update = |offset, texts: &[String]| {
                if let Some(tx) = reply_to.upgrade() {
                    let _ = tx.try_send(Command::TranslationProgress {
                        job_id: job_id.clone(),
                        offset,
                        texts: texts.to_vec(),
                    });
                }
            };
            let progressive = job_id.starts_with(kwikpaste_ext_protocol::PROGRESS_JOB_PREFIX);
            let progress = progressive.then_some(&mut update as crate::translate::Progress<'_>);
            let result = translate(&core, &paragraphs, target.as_deref(), progress).await;
            (job_id, result)
        }
        Event::Copy { job_id, content } => (job_id, copy(&core, content).await),
        Event::Pin {
            job_id,
            path,
            original,
        } => (job_id, pin(&core, &path, original.as_deref()).await),
        Event::Store {
            job_id,
            path,
            lines,
        } => (job_id, store(&core, &path, lines).await),
    };
    let result = result.unwrap_or_else(|err| {
        log::warn!("screenshot request failed: {err:#}");
        Reply::Failed {
            message: err.to_string(),
        }
    });
    // 扩展可能已经被更新或重启，旧请求禁止发给新进程。
    if let Some(tx) = reply_to.upgrade() {
        match tx.try_send(Command::Reply { job_id, result }) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(reply)) => {
                // 进度帧可跳过，完成帧必须等待管道腾出位置。不能阻塞运行时线程。
                if !matches!(
                    tokio::task::spawn_blocking(move || tx.send(reply)).await,
                    Ok(Ok(()))
                ) {
                    log::warn!("screenshot reply queue disconnected");
                }
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                log::warn!("screenshot reply queue disconnected")
            }
        }
    }
}

/// 路径规范化后必须在 `root` 之下。
fn checked_in(root: &Path, path: &str) -> anyhow::Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    if !path.starts_with(std::fs::canonicalize(root)?) {
        anyhow::bail!("path is outside the screenshot directory");
    }
    Ok(path)
}

fn checked(path: &str) -> anyhow::Result<PathBuf> {
    checked_in(&std::env::temp_dir().join(TEMP_DIR), path)
}

async fn read(path: &str) -> anyhow::Result<Vec<u8>> {
    Ok(tokio::fs::read(checked(path)?).await?)
}

async fn recognize(core: &Arc<CoreInner>, path: &str) -> anyhow::Result<Reply> {
    let (lines, engine) = crate::ocr::recognize_file(core, &checked(path)?).await?;
    Ok(Reply::Recognized { lines, engine })
}

async fn translate(
    core: &Arc<CoreInner>,
    paragraphs: &[String],
    target: Option<&str>,
    progress: Option<crate::translate::Progress<'_>>,
) -> anyhow::Result<Reply> {
    let (texts, piece) =
        crate::translate::translate_paragraphs(core, paragraphs, target, progress).await?;
    Ok(Reply::Translated {
        texts,
        source: piece.source,
        target: piece.target,
        provider: piece.provider,
    })
}

async fn copy(core: &Arc<CoreInner>, content: ScreenshotContent) -> anyhow::Result<Reply> {
    match content {
        ScreenshotContent::Text { text } => core.clipboard()?.set_text(text)?,
        ScreenshotContent::Image { path } => {
            let png = read(&path).await?;
            core.clipboard()?.set_png(png)?;
        }
    }
    Ok(Reply::Done)
}

async fn pin(core: &Arc<CoreInner>, path: &str, original: Option<&str>) -> anyhow::Result<Reply> {
    let image: Arc<[u8]> = read(path).await?.into();
    let original = match original {
        Some(path) => Some(Arc::from(read(path).await?)),
        None => None,
    };
    core.events.emit(CoreEvent::PinImage { image, original });
    Ok(Reply::Done)
}

/// 把截图记成一条图片记录；关闭时已识别的行直接写成识别结果，调度器不会再识别它。
async fn store(
    core: &Arc<CoreInner>,
    path: &str,
    lines: Vec<kwikpaste_ext_protocol::TextLine>,
) -> anyhow::Result<Reply> {
    if !core.settings.snapshot().extensions.screenshot.store_history {
        return Ok(Reply::Done);
    }
    let bytes = read(path).await?;
    let (width, height) = crate::imaging::from_bytes(&bytes)?.into_dimensions()?;
    let payload = ClipboardPayload::Image(ImagePayload {
        bytes,
        width,
        height,
    });
    let _publication = core.cleanup.image_publication().await;
    let Some(item) = Core(core.clone()).build_item(&payload)? else {
        return Ok(Reply::Done);
    };
    let result = crate::clipboard::persist::persist_and_notify(core, &item, None).await?;
    if !lines.is_empty() {
        crate::ocr::save_lines(core, &result.id, &item.content_hash, lines).await?;
    }
    Ok(Reply::Done)
}

impl Core {
    /// 截图快捷键按下：扩展进程在跑时让它开始截图。
    pub fn screenshot_start(&self, mode: ScreenshotMode) {
        if let Err(err) = self.0.screenshot.send(Command::Start { mode }) {
            log::warn!("screenshot hotkey ignored: {err}");
        } else if mode == ScreenshotMode::Translate {
            self.0.translate.warm_screenshot();
        }
    }

    /// 把贴图上当前显示的 PNG 写回剪贴板；监听会把它记成一条新的图片记录。
    pub async fn copy_png(&self, png: Vec<u8>) -> Result<()> {
        let core = self.clone();
        self.hop(async move { core.0.clipboard()?.set_png(png) })
            .await
    }
}
