//! 自测：`--selftest-screenshot <png>` 且 `KWIKPASTE_SELFTEST=1`。图片当作一块屏，放进普通窗口
//! （不置顶、不全屏、不装键盘钩子），自动框选一块，进译文模式，导出译图，各阶段耗时写到 stderr。
//!
//! 主程序接着 stdin / stdout 时（它一启动就发 `Context`）识别和翻译都交给它；没有主程序时用伪造的
//! 识别行和译文，只走段落合并、排版和导出。结果只写日志，不复制、不贴图。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, Entity};
use kwikpaste_ext_protocol::{ScreenshotReply, TextLine};

use crate::capture::{self, Capture, Frame, Monitor};
use crate::geometry::{Point, Rect};
use crate::host;
use crate::overlay::{self, Action, Mode, Session, Stage};

const FLAG: &str = "--selftest-screenshot";
/// 主程序启动扩展后立刻发 `Context`，等这么久没收到就当没有主程序。
const HOST_WAIT: Duration = Duration::from_millis(500);
/// 识别加翻译最多等这么久。
const JOBS_TIMEOUT: Duration = Duration::from_secs(30);
/// 结果在窗口里停留这么久再导出，方便看一眼。
const SHOW_FOR: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(100);

/// 要自测的图片；没要求自测时为 `None`。
pub fn requested() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != FLAG {
        return None;
    }
    let path = args.next()?;
    if std::env::var_os("KWIKPASTE_SELFTEST").is_none_or(|value| value != "1") {
        log::warn!("{FLAG} needs KWIKPASTE_SELFTEST=1");
        return None;
    }
    Some(path.into())
}

pub fn run(path: &Path, cx: &mut App) {
    let started = Instant::now();
    let monitor = match load(path) {
        Ok(monitor) => monitor,
        Err(err) => {
            log::error!("selftest: {} could not be loaded: {err:#}", path.display());
            cx.quit();
            return;
        }
    };
    log::info!(
        "selftest: loaded {}×{} in {} ms",
        monitor.width,
        monitor.height,
        started.elapsed().as_millis()
    );
    let bounds = monitor.pixel_bounds();
    // 一个假窗口，单击时选中它。
    let window = Rect {
        left: bounds.width() / 10,
        top: bounds.height() / 10,
        right: bounds.width() / 2,
        bottom: bounds.height() / 2,
    };
    let capture = Capture {
        monitors: vec![monitor],
        windows: vec![window],
    };
    let Some((handle, session)) = overlay::open_selftest(capture, cx) else {
        cx.quit();
        return;
    };
    let _ = handle.update(cx, |_, window, _| {
        window.on_next_frame(move |_, _| {
            log::info!("selftest: first frame {} ms", started.elapsed().as_millis());
        });
    });

    let from = Point {
        x: bounds.width() / 4,
        y: bounds.height() / 4,
    };
    let to = Point {
        x: bounds.width() * 3 / 4,
        y: bounds.height() * 3 / 5,
    };
    let selected = session.update(cx, |session, cx| {
        session.press(0, from, 1, 8, cx);
        session.moved(0, to, false, cx);
        session.released(to, cx);
        session.selection
    });
    log::info!("selftest: selected {selected:?}");

    let crop_started = Instant::now();
    let image =
        selected.and_then(|selection| session.read(cx).monitors.first()?.crop(selection.rect));
    let cropped = crop_started.elapsed();
    match image.map(|image| capture::encode_png(&image)) {
        Some(Ok(png)) => log::info!(
            "selftest: crop {} ms, png {} ms ({} bytes)",
            cropped.as_millis(),
            (crop_started.elapsed() - cropped).as_millis(),
            png.len()
        ),
        Some(Err(err)) => log::error!("selftest: png encoding failed: {err}"),
        None => log::error!("selftest: nothing was selected"),
    }

    cx.spawn(async move |cx| {
        drive(&session, cx).await;
        // 导出后关闭覆盖层，编码和日志在关闭之后；等它写完再退出。
        while cx.update(|cx| overlay::is_open(cx)) {
            cx.background_executor().timer(POLL).await;
        }
        cx.background_executor().timer(Duration::from_secs(1)).await;
        log::info!("selftest: done after {} ms", started.elapsed().as_millis());
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// 进译文模式，等识别和翻译，停留一会儿再导出译图（没有译文时直接关闭）。
async fn drive(session: &Entity<Session>, cx: &mut AsyncApp) {
    cx.background_executor().timer(HOST_WAIT).await;
    let attached = host::attached();
    session.update(cx, |session, cx| {
        if attached {
            log::info!("selftest: the host is attached; recognizing and translating through it");
            session.set_mode(Mode::Translate, cx);
            if session.mode != Mode::Translate {
                session.set_mode(Mode::Text, cx);
            }
            return;
        }
        log::info!("selftest: no host; using fake lines and translations");
        let Some(selection) = session.selection else {
            return;
        };
        session.mode = Mode::Translate;
        let lines = fake_lines(selection.rect);
        session.recognized(
            ScreenshotReply::Recognized {
                lines,
                engine: "selftest".into(),
            },
            Duration::ZERO,
            cx,
        );
        let texts = session
            .recognition
            .done()
            .map_or(Vec::new(), |recognition| {
                recognition
                    .paragraphs
                    .iter()
                    .map(|paragraph| format!("自测译文：{}", paragraph.text))
                    .collect()
            });
        session.translated(
            ScreenshotReply::Translated {
                texts,
                source: Some("en".into()),
                target: "zh-Hans".into(),
                provider: "selftest".into(),
            },
            Duration::ZERO,
            cx,
        );
    });

    let waited = Instant::now();
    let translated = loop {
        let state = session.read_with(cx, |session, _| {
            match (&session.recognition, &session.translation) {
                (_, Stage::Done(_)) => Some(true),
                (Stage::Failed(_), _) | (_, Stage::Failed(_)) => Some(false),
                (Stage::Done(recognition), _)
                    if recognition.paragraphs.is_empty() || session.mode != Mode::Translate =>
                {
                    Some(false)
                }
                _ => None,
            }
        });
        if let Some(translated) = state {
            break translated;
        }
        if waited.elapsed() > JOBS_TIMEOUT {
            log::error!("selftest: recognition and translation timed out");
            break false;
        }
        cx.background_executor().timer(POLL).await;
    };
    cx.background_executor().timer(SHOW_FOR).await;
    session.update(cx, |session, cx| {
        if translated {
            session.run(Action::CopyTranslatedImage, cx);
        } else {
            log::warn!("selftest: nothing was translated; closing");
            session.close(cx);
        }
    });
}

/// 选区里排几段假的识别行（坐标相对选区，归一化）：三行一段、一个标题、两行一段。
fn fake_lines(rect: Rect) -> Vec<TextLine> {
    let line = |text: &str, x: f32, y: f32, width: f32, height: f32| TextLine {
        text: text.into(),
        quad: [
            [x, y],
            [x + width, y],
            [x + width, y + height],
            [x, y + height],
        ],
    };
    // 行高按选区高度算，保持在一般正文的大小。
    let h = (24. / rect.height().max(1) as f32).min(0.08);
    vec![
        line("Northwind keeps your notes in sync on", 0.05, 0.08, 0.85, h),
        line(
            "every device you sign in to. Changes usu-",
            0.05,
            0.08 + 1.3 * h,
            0.88,
            h,
        ),
        line(
            "ally appear within a few seconds.",
            0.05,
            0.08 + 2.6 * h,
            0.6,
            h,
        ),
        line("Turn on sync", 0.05, 0.12 + 4.6 * h, 0.4, 1.4 * h),
        line(
            "Open Settings, choose Account, and select",
            0.05,
            0.16 + 6.6 * h,
            0.85,
            h,
        ),
        line("Sync now.", 0.05, 0.16 + 7.9 * h, 0.2, h),
    ]
}

fn load(path: &Path) -> anyhow::Result<Monitor> {
    let mut image = image::open(path)?.into_rgba8();
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let (width, height) = image.dimensions();
    Monitor::new(Frame {
        bounds: Rect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        },
        width,
        height,
        bgra: image.into_raw(),
        display: 0,
    })
    .ok_or_else(|| anyhow::anyhow!("the image has no pixels"))
}
