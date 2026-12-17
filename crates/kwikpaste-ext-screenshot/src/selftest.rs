//! 自测，都要同时有环境变量 `KWIKPASTE_SELFTEST=1`：
//!
//! - `--selftest-screenshot <png> [interactive]`：图片当作一块屏，放进普通窗口（不置顶、不全屏、不装键盘钩子），
//!   带 interactive 时框选后交给手动测试工具栏，关闭选区窗口即退出。否则
//!   自动框选一块，先画每种标注各一个、带标注复制，再开一次进译文视图、导出译图，
//!   各阶段耗时写到 stderr。主程序接着 stdin / stdout 时
//!   （它一启动就发 `Context`）识别和翻译都交给它；没有主程序时用伪造的识别行和译文，只走段落合并、
//!   排版和导出。结果只写日志，不复制、不贴图。开窗口之前先把图片当长页面切帧，走一遍长截图拼接。
//! - `--selftest-translation <png> <output.png> [shift]`：框选整图，接测试宿主，输出实际 GPUI 译图。
//!   输出必须是新文件。可选 shift 在导出时保持原图预览，用来验证预览不会影响导出。
//! - `--selftest-scroll <left> <top> <right> <bottom> [auto]`：对这个矩形（屏幕坐标：Windows 物理
//!   像素，macOS point）开真的长截图，不接主程序；带 `auto` 时一开始就自动滚动。结束时长图只编码、
//!   写日志，不复制、不贴图、不保存；结束后退出。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, Entity};
use kwikpaste_ext_protocol::{ScreenshotReply, TextLine};

use crate::annotate::model::{Color, Filter, Level, Shape, Style};
use crate::capture::{self, Capture, Frame, Monitor};
use crate::geometry::{Point, Rect};
use crate::host;
use crate::overlay::{self, Action, Session, Stage, View};
use crate::stitch::{Outcome, Stitcher};

const FLAG: &str = "--selftest-screenshot";
const TRANSLATION_FLAG: &str = "--selftest-translation";
const SCROLL_FLAG: &str = "--selftest-scroll";
/// 主程序启动扩展后立刻发 `Context`，等这么久没收到就当没有主程序。
const HOST_WAIT: Duration = Duration::from_millis(500);
/// 识别加翻译最多等这么久。
const JOBS_TIMEOUT: Duration = Duration::from_secs(30);
/// 结果在窗口里停留这么久再导出，方便看一眼。
const SHOW_FOR: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(100);

pub enum Request {
    Screenshot(PathBuf, bool),
    Translation(PathBuf, PathBuf, bool),
    /// 选区（屏幕坐标），是否一开始就自动滚动。
    Scroll(Rect, bool),
}

/// 要做的自测；没要求自测时为 `None`。
pub fn requested() -> Option<Request> {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next()?;
    let request = match flag.to_str()? {
        FLAG => Request::Screenshot(
            args.next()?.into(),
            args.next().is_some_and(|arg| arg == "interactive"),
        ),
        TRANSLATION_FLAG => Request::Translation(
            args.next()?.into(),
            args.next()?.into(),
            args.next().is_some_and(|arg| arg == "shift"),
        ),
        SCROLL_FLAG => {
            let values: Option<Vec<i32>> = args
                .by_ref()
                .take(4)
                .map(|arg| arg.to_str()?.parse().ok())
                .collect();
            let selection = match values.as_deref() {
                Some(&[left, top, right, bottom]) => Rect {
                    left,
                    top,
                    right,
                    bottom,
                },
                _ => Rect::default(),
            };
            if selection.is_empty() {
                log::warn!("{SCROLL_FLAG} needs <left> <top> <right> <bottom>");
                return None;
            }
            Request::Scroll(selection, args.next().is_some_and(|arg| arg == "auto"))
        }
        _ => return None,
    };
    if std::env::var_os("KWIKPASTE_SELFTEST").is_none_or(|value| value != "1") {
        log::warn!("{} needs KWIKPASTE_SELFTEST=1", flag.to_string_lossy());
        return None;
    }
    Some(request)
}

pub fn run(request: Request, cx: &mut App) {
    match request {
        Request::Screenshot(path, interactive) => screenshot(&path, interactive, cx),
        Request::Translation(path, output, shift) => translation(path, output, shift, cx),
        Request::Scroll(selection, auto) => scroll(selection, auto, cx),
    }
}

/// 截一次屏找到选区所在的屏，开长截图；它交付完（只写日志）就退出。
fn scroll(selection: Rect, auto: bool, cx: &mut App) {
    cx.spawn(async move |cx| {
        let captured = cx
            .background_executor()
            .spawn(async { capture::capture() })
            .await;
        let area = captured.ok().and_then(|capture| {
            capture.monitors.iter().find_map(|monitor| {
                let pixels = monitor.to_pixels(selection)?;
                Some(crate::scroll::Area::new(monitor, pixels))
            })
        });
        match area {
            Some(area) => {
                log::info!("selftest: scrolling capture of {selection:?}");
                cx.update(|cx| {
                    crate::scroll::start(area, cx);
                    if auto {
                        crate::scroll::start_auto(cx);
                    }
                });
                while cx.update(|cx| crate::scroll::is_open(cx)) {
                    cx.background_executor().timer(POLL).await;
                }
                log::info!("selftest: the scrolling capture is closed");
            }
            None => log::error!("selftest: no screen contains {selection:?}"),
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// 两轮：先在截图视图里画标注再复制（带标注导出），再开一次走译文流程。复制会关掉覆盖层，
/// 所以各开一次。
fn screenshot(path: &Path, interactive: bool, cx: &mut App) {
    let started = Instant::now();
    let path = path.to_owned();
    cx.spawn(async move |cx| {
        if let Some(session) = cx.update(|cx| open(&path, started, cx)) {
            if interactive {
                while cx.update(|cx| overlay::is_open(cx)) {
                    cx.background_executor().timer(POLL).await;
                }
                cx.update(|cx| cx.quit());
                return;
            }
            annotate(&session, cx).await;
            closed(cx).await;
        }
        if let Some(session) = cx.update(|cx| open(&path, started, cx)) {
            drive(&session, true, cx).await;
            closed(cx).await;
        }
        log::info!("selftest: done after {} ms", started.elapsed().as_millis());
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// 仅用调用方提供的样图，既不读取桌面，也不写系统剪贴板和历史。
fn translation(path: PathBuf, output: PathBuf, shift: bool, cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = async {
            let monitor = load(&path)?;
            let rect = monitor.pixel_bounds();
            let capture = Capture {
                monitors: vec![monitor],
                windows: vec![rect],
            };
            let (_, session) = cx
                .update(|cx| overlay::open_selftest(capture, cx))
                .ok_or_else(|| anyhow::anyhow!("could not open test window"))?;
            session.update(cx, |session, _| {
                session.select(Some(overlay::Selection { monitor: 0, rect }));
                session.shift = shift;
            });
            drive(&session, false, cx).await;
            closed(cx).await;
            let image = session
                .update(cx, |session, _| session.test_image.take())
                .ok_or_else(|| anyhow::anyhow!("translation export was empty"))?;
            let png = capture::encode_png(&image)?;
            use std::io::Write as _;
            std::fs::File::create_new(&output)?.write_all(&png)?;
            log::info!(
                "selftest: exported {}×{} to {}",
                image.width(),
                image.height(),
                output.display()
            );
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if let Err(err) = result {
            log::error!("translation selftest: {err:#}");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// 关闭后才编码和写日志；等覆盖层关掉、日志写完。
async fn closed(cx: &mut AsyncApp) {
    let started = Instant::now();
    while cx.update(|cx| overlay::is_open(cx)) {
        if started.elapsed() > JOBS_TIMEOUT {
            log::error!("selftest: waiting for export timed out");
            cx.update(overlay::close);
            break;
        }
        cx.background_executor().timer(POLL).await;
    }
    cx.background_executor().timer(Duration::from_secs(1)).await;
}

/// 打开自测窗口，框选后拖到左上角再回到原位，保持后续标注和识别的样图范围不变。
fn open(path: &Path, started: Instant, cx: &mut App) -> Option<Entity<Session>> {
    let monitor = match load(path) {
        Ok(monitor) => monitor,
        Err(err) => {
            log::error!("selftest: {} could not be loaded: {err:#}", path.display());
            return None;
        }
    };
    log::info!(
        "selftest: loaded {}×{} in {} ms",
        monitor.width,
        monitor.height,
        started.elapsed().as_millis()
    );
    stitch(&monitor);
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
    let (handle, session) = overlay::open_selftest(capture, cx)?;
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
    let selected = handle
        .update(cx, |_, window, cx| {
            session.update(cx, |session, cx| {
                session.press(0, from, 1, 1., window, cx);
                session.moved(0, to, cx);
                session.released(to, cx);

                let initial = session.selection?;
                let rect = initial.rect;
                // 小图的选区中心可能落在缩放手柄上。
                if rect.width().min(rect.height()) >= 32 {
                    let center = Point {
                        x: rect.left + rect.width() / 2,
                        y: rect.top + rect.height() / 2,
                    };
                    session.press(0, center, 1, 1., window, cx);
                    session.moved(0, Point::default(), cx);
                    let corner = session.selection.map(|s| s.rect);
                    session.released(center, cx);
                    let expected = Rect {
                        right: rect.width(),
                        bottom: rect.height(),
                        ..Rect::default()
                    };
                    if corner != Some(expected) || session.selection != Some(initial) {
                        log::error!(
                            "selftest: selection drag failed: {initial:?} → {corner:?} → {:?}",
                            session.selection
                        );
                    }
                }
                session.selection
            })
        })
        .ok()
        .flatten();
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
    Some(session)
}

/// 在选区里画每种标注各一个，停留一会儿再复制；导出耗时和 PNG 大小写在日志里。
async fn annotate(session: &Entity<Session>, cx: &mut AsyncApp) {
    session.update(cx, |session, cx| {
        let Some(selection) = session.selection else {
            return;
        };
        for (shape, color) in samples(selection.rect) {
            session.annotations.add(
                shape,
                Style {
                    color,
                    level: Level::Medium,
                },
            );
        }
        log::info!(
            "selftest: drew {} annotations",
            session.annotations.items().len()
        );
        cx.notify();
    });
    cx.background_executor().timer(SHOW_FOR).await;
    session.update(cx, |session, cx| session.run(Action::Copy, cx));
}

/// 选区分成 4 × 2 格，每格一种标注；文字写在第一格的矩形里。
fn samples(rect: Rect) -> Vec<(Shape, Color)> {
    let (width, height) = (rect.width() / 4, rect.height() / 2);
    let cell = |index: i32| {
        let (left, top) = (rect.left + index % 4 * width, rect.top + index / 4 * height);
        Rect {
            left: left + width / 8,
            top: top + height / 8,
            right: left + width * 7 / 8,
            bottom: top + height * 7 / 8,
        }
    };
    let corner = |rect: Rect, right: bool, bottom: bool| Point {
        x: if right { rect.right } else { rect.left },
        y: if bottom { rect.bottom } else { rect.top },
    };
    let zigzag = |rect: Rect| -> Vec<Point> {
        (0..=8)
            .map(|step| Point {
                x: rect.left + rect.width() * step / 8,
                y: if step % 2 == 0 { rect.top } else { rect.bottom },
            })
            .collect()
    };
    vec![
        (
            Shape::Rect {
                rect: cell(0),
                ellipse: false,
                filled: false,
            },
            Color::Red,
        ),
        (
            Shape::Rect {
                rect: cell(1),
                ellipse: true,
                filled: false,
            },
            Color::Orange,
        ),
        (
            Shape::Line {
                from: corner(cell(2), false, true),
                to: corner(cell(2), true, false),
                arrow: true,
            },
            Color::Green,
        ),
        (
            Shape::Pen {
                points: zigzag(cell(3)),
                highlighter: false,
            },
            Color::Blue,
        ),
        (
            Shape::Pen {
                points: zigzag(cell(4)),
                highlighter: true,
            },
            Color::Orange,
        ),
        (
            Shape::Number {
                center: corner(cell(5), false, false),
                value: 1,
            },
            Color::Red,
        ),
        (
            Shape::Filter {
                rect: cell(6),
                filter: Filter::Mosaic,
            },
            Color::Red,
        ),
        (
            Shape::Filter {
                rect: cell(7),
                filter: Filter::Blur,
            },
            Color::Red,
        ),
        (
            Shape::Text {
                at: corner(cell(0), false, false),
                text: "自测文字\n第二行".into(),
                extent: (0, 0),
            },
            Color::Black,
        ),
    ]
}

/// 进译文视图，等识别和翻译，停留一会儿再导出译图（没有译文时直接关闭）。
async fn drive(session: &Entity<Session>, allow_fake: bool, cx: &mut AsyncApp) {
    cx.background_executor().timer(HOST_WAIT).await;
    let attached = host::attached();
    if !attached && !allow_fake {
        log::error!("selftest: the translation fixture requires a host");
        session.update(cx, |session, cx| session.close(cx));
        return;
    }
    session.update(cx, |session, cx| {
        if attached {
            log::info!("selftest: the host is attached; recognizing and translating through it");
            session.run(Action::Translate, cx);
            if session.view != View::Translate {
                session.run(Action::Recognize, cx);
            }
            return;
        }
        log::info!("selftest: no host; using fake lines and translations");
        let Some(selection) = session.selection else {
            return;
        };
        // 先在截图视图注入识别结果，否则 recognized 会向未连接的宿主发请求，覆盖模拟译文。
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
        session.view = View::Translate;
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

    if let Some(reason) = session.read_with(cx, |session, cx| {
        if session.view == View::Shot {
            session.unavailable(Action::Recognize, cx)
        } else {
            None
        }
    }) {
        log::warn!("selftest: recognition and translation disabled: {reason}");
        session.update(cx, |session, cx| session.close(cx));
        return;
    }

    let waited = Instant::now();
    let translated = loop {
        let state = session.read_with(cx, |session, _| {
            match (&session.recognition, &session.translation) {
                (_, Stage::Done(_)) => Some(true),
                (Stage::Failed(_), _) | (_, Stage::Failed(_)) => Some(false),
                (Stage::Done(recognition), _)
                    if recognition.paragraphs.is_empty() || session.view != View::Translate =>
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

/// 长截图拼接：图片当作长页面，一帧是图高的一半，每次下移一帧高度的五分之一，切出来喂给拼接，
/// 结果应当和图片顶上那一段一样。不开窗口。
fn stitch(monitor: &Monitor) {
    let Some(page) = monitor.image.as_bytes(0) else {
        return;
    };
    let (width, height) = (monitor.width as usize, monitor.height as usize);
    let (frame_height, stride) = (height / 2, width * 4);
    let step = (frame_height / 5).max(1);
    let frame = |offset: usize| {
        page.get(offset * stride..(offset + frame_height) * stride)
            .map(<[u8]>::to_vec)
    };
    let started = Instant::now();
    let Some(mut stitcher) =
        frame(0).and_then(|first| Stitcher::new(width, frame_height, first, 1.))
    else {
        log::error!("selftest: the image is too small to stitch");
        return;
    };
    let mut offset = 0;
    while let Some(next) = frame(offset + step) {
        offset += step;
        let outcome = stitcher.push(&next);
        if !matches!(outcome, Outcome::Appended(_)) {
            log::warn!("selftest: the frame at row {offset} was {outcome:?}");
        }
    }
    let frames = stitcher.frames();
    let image = stitcher.finish();
    let expected = offset + frame_height;
    let same = page.get(..expected * stride) == Some(image.bgra.as_slice());
    log::info!(
        "selftest: stitched {frames} frames into {}×{} in {} ms (expected height {expected}, \
         same as the image: {same})",
        image.width,
        image.height,
        started.elapsed().as_millis()
    );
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
