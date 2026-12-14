//! 覆盖层：截屏后每块屏一个不激活的置顶窗口，共享一个会话 [`Session`]。
//!
//! 打开顺序：后台线程截屏 → 建好隐藏的窗口 → 在 GPUI 借用之外原生地铺满整块屏、不激活地显示
//! （Windows 首帧画好之前窗口是 cloak 的）。同时只有一个覆盖层；开着或正在截屏时再收到 `Start` 忽略。

pub mod native;
mod session;
mod view;

use std::time::Instant;

use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Entity, Global, WindowBounds, WindowOptions,
};
use kwikpaste_ext_protocol::{ScreenshotEvent, ScreenshotMode};

pub(crate) use session::deliver;
pub use session::{Action, Session, Stage, View};

use crate::capture::{self, Capture};
use crate::geometry::Rect;
use crate::host;
#[cfg(target_os = "windows")]
use crate::keys::{self, Key};
use view::OverlayView;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Capturing,
    Open(Entity<Session>),
}

#[derive(Default)]
struct Overlay(State);

impl Global for Overlay {}

/// 启动时调用一次（Windows）：把键盘钩子转来的按键交给开着的会话，没有时交给长截图。
#[cfg(target_os = "windows")]
pub fn forward_hook_keys(cx: &mut App) {
    let (sink, keys) = async_channel::unbounded::<Key>();
    keys::windows::set_sink(sink);
    cx.spawn(async move |cx| {
        while let Ok(key) = keys.recv().await {
            cx.update(|cx| match open_session(cx) {
                Some(session) => session.update(cx, |session, cx| session.key(key, cx)),
                None => crate::scroll::key(key, cx),
            });
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
pub use native::set_accessory;

/// 覆盖层开着（自测等它关闭）。
pub fn is_open(cx: &App) -> bool {
    open_session(cx).is_some()
}

fn open_session(cx: &App) -> Option<Entity<Session>> {
    match cx.try_global::<Overlay>().map(|overlay| &overlay.0) {
        Some(State::Open(session)) => Some(session.clone()),
        _ => None,
    }
}

/// 快捷键按下：截所有屏，打开覆盖层；全部失败时告诉主程序。
pub fn start(mode: ScreenshotMode, cx: &mut App) {
    if crate::scroll::is_open(cx) {
        log::info!("Start ignored: a scrolling capture is open");
        return;
    }
    let overlay = cx.default_global::<Overlay>();
    if !matches!(overlay.0, State::Idle) {
        log::info!("Start ignored: the overlay is already open");
        return;
    }
    overlay.0 = State::Capturing;
    let started = Instant::now();
    cx.spawn(async move |cx| {
        let captured = cx
            .background_executor()
            .spawn(async { capture::capture() })
            .await;
        match captured {
            Ok(capture) => {
                log::info!(
                    "captured {} screen(s) in {} ms",
                    capture.monitors.len(),
                    started.elapsed().as_millis()
                );
                open(capture, View::from(mode), started, cx);
            }
            Err(reason) => {
                log::warn!("capture failed: {reason:?}");
                cx.update(|cx| cx.default_global::<Overlay>().0 = State::Idle);
                if let Err(err) = host::send(&ScreenshotEvent::CaptureFailed { reason }) {
                    log::error!("CaptureFailed could not be sent: {err}");
                }
            }
        }
    })
    .detach();
}

/// 每块屏建一个隐藏的覆盖窗口，再在借用之外原生地显示出来。
fn open(capture: Capture, view: View, started: Instant, cx: &mut AsyncApp) {
    let shown = cx.update(|cx| {
        let bounds: Vec<Rect> = capture
            .monitors
            .iter()
            .map(|monitor| monitor.bounds)
            .collect();
        let options: Vec<WindowOptions> = capture
            .monitors
            .iter()
            .map(|monitor| native::options(monitor.display))
            .collect();
        let session = cx.new(|cx| Session::new(capture, view, host::context(cx), false));
        let mut shown = Vec::new();
        for (index, (bounds, options)) in bounds.into_iter().zip(options).enumerate() {
            let mut native = None;
            let opened = kwikpaste_ui::open_window(options, cx, |window, cx| {
                native = native::Native::attach(window, cx, bounds, index == 0, move || {
                    log::info!(
                        "screen {index} frozen {} ms after Start",
                        started.elapsed().as_millis()
                    );
                })
                .inspect_err(|err| log::error!("overlay window {index}: {err:#}"))
                .ok();
                let session = session.clone();
                cx.new(|cx| OverlayView::new(session, index, window, cx))
            });
            match (opened, native) {
                (Ok((handle, _)), Some(native)) => {
                    session.update(cx, |session, _| session.add_window(index, handle));
                    shown.push(native);
                }
                (Ok((handle, _)), None) => {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                (Err(err), _) => log::error!("overlay window {index} could not open: {err:#}"),
            }
        }
        if shown.is_empty() {
            cx.default_global::<Overlay>().0 = State::Idle;
            return shown;
        }
        cx.default_global::<Overlay>().0 = State::Open(session);
        #[cfg(target_os = "windows")]
        if let Err(err) = keys::windows::start() {
            log::error!("the keyboard hook could not be installed: {err}");
        }
        shown
    });
    // 原生定位会同步触发 GPUI 的窗口过程（DPI、尺寸变化），必须在 App 借用之外。
    for native in shown {
        native.show();
    }
}

/// 自测：图片当作一块屏，放进普通大小的窗口（不置顶、不全屏、不装键盘钩子）。
pub fn open_selftest(capture: Capture, cx: &mut App) -> Option<(AnyWindowHandle, Entity<Session>)> {
    let size = capture.monitors.first().map(|monitor| {
        // 逻辑像素，最大 1000×700，保持比例。
        let (width, height) = (monitor.width as f32, monitor.height as f32);
        let fit = (1000. / width).min(700. / height).min(1.);
        gpui::size(gpui::px(width * fit), gpui::px(height * fit))
    })?;
    let session = cx.new(|cx| Session::new(capture, View::Shot, host::context(cx), true));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size, cx)),
        focus: false,
        ..Default::default()
    };
    let opened = kwikpaste_ui::open_window(options, cx, |window, cx| {
        let session = session.clone();
        cx.new(|cx| OverlayView::new(session, 0, window, cx))
    });
    match opened {
        Ok((handle, _)) => {
            session.update(cx, |session, _| session.add_window(0, handle));
            cx.default_global::<Overlay>().0 = State::Open(session.clone());
            Some((handle, session))
        }
        Err(err) => {
            log::error!("the selftest window could not open: {err:#}");
            None
        }
    }
}

/// 关掉覆盖层（如果开着），进程退出前调用。
pub fn close(cx: &mut App) {
    if let Some(session) = open_session(cx) {
        session.update(cx, |session, cx| session.close(cx));
    }
}

/// 会话关完窗口后调用：回到空闲，稍后收缩工作集。
fn closed(cx: &mut App) {
    cx.default_global::<Overlay>().0 = State::Idle;
    trim_when_idle(cx);
}

/// 一秒后仍然空闲（覆盖层和长截图都没开）就把工作集还给系统（启动后、覆盖层和长截图关闭后调用；
/// 等窗口销毁、截图和纹理释放）。
pub fn trim_when_idle(cx: &mut App) {
    #[cfg(target_os = "windows")]
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(1))
            .await;
        let idle = cx.update(|cx| open_session(cx).is_none() && !crate::scroll::is_open(cx));
        if idle {
            native::trim_working_set();
        }
    })
    .detach();
    #[cfg(target_os = "macos")]
    let _ = cx;
}
