//! 静默更新时右下角的进度条：主屏工作区右下角，不激活、置顶、不进任务栏，前台全屏时不出现。
//! 应用（下载、便携版和 macOS 换包）与安装器（`--setup /S /UPDATE`）共用，接力画同一条进度。

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, ImageSource,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img, point,
    prelude::FluentBuilder as _, px, relative, size,
};
#[cfg(target_os = "macos")]
use kwikpaste_os::mac::trigger_pause::foreground_is_fullscreen;
#[cfg(target_os = "windows")]
use kwikpaste_os::win::trigger_pause::foreground_is_fullscreen;
use kwikpaste_ui::KpStyled as _;
use kwikpaste_ui::theme::{self, TextSize, radius, space};

use crate::i18n::t_args;

const WIDTH: f32 = 300.;
const HEIGHT: f32 = 68.;
/// 与工作区边缘（任务栏、Dock 之上）的距离。
const MARGIN: f32 = 16.;

struct UpdateToast {
    version: SharedString,
    progress: f32,
}

impl Render for UpdateToast {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let progress = self.progress.clamp(0., 1.);

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(space(2.5))
            .px(space(3.5))
            .bg(tokens.surface.overlay)
            .border_1()
            .border_color(tokens.border.subtle)
            // Windows 由 DWM 把整个窗口切成圆角；macOS 的窗口透明，这里自己画。
            .when(cfg!(target_os = "macos"), |toast| toast.rounded(radius::LG))
            .text_color(tokens.text.primary)
            .kp_text(TextSize::Sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space(2.))
                    .child(
                        img(ImageSource::Image(crate::clipboard::view::app_logo()))
                            .size(space(4.5))
                            .flex_none(),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(t_args(
                        "common:update.silentTitle",
                        &[("version", self.version.as_ref())],
                    )))
                    .child(
                        div()
                            .flex_none()
                            .text_color(tokens.text.secondary)
                            .child(format!("{:.0}%", progress * 100.)),
                    ),
            )
            .child(
                div()
                    .h(px(6.))
                    .w_full()
                    .overflow_hidden()
                    .rounded_full()
                    .bg(tokens.fill.default)
                    .child(
                        div()
                            .h_full()
                            .w(relative(progress))
                            .rounded_full()
                            .bg(tokens.accent.solid),
                    ),
            )
    }
}

struct Shown {
    handle: AnyWindowHandle,
    view: Entity<UpdateToast>,
    /// Windows 是 HWND，macOS 是窗口号。
    native: isize,
}

/// 当前的进度条；`suppressed` 表示这一轮遇到过全屏，收起（`None`）之前不再出现。
#[derive(Default)]
struct ToastState {
    shown: Option<Shown>,
    suppressed: bool,
}

impl Global for ToastState {}

/// `Some(0–1)` 显示或推进进度条，`None` 收起。前台全屏时不显示，这一轮也不再显示。
pub fn set(version: &str, progress: Option<f32>, cx: &mut App) {
    let Some(progress) = progress else {
        hide(cx);
        return;
    };
    if cx.default_global::<ToastState>().suppressed {
        return;
    }
    if foreground_is_fullscreen() {
        log::info!("update progress hidden: the foreground app is fullscreen");
        hide(cx);
        cx.global_mut::<ToastState>().suppressed = true;
        return;
    }
    if let Some(view) = cx
        .global::<ToastState>()
        .shown
        .as_ref()
        .map(|shown| shown.view.clone())
    {
        view.update(cx, |toast, cx| {
            toast.progress = progress;
            cx.notify();
        });
        return;
    }
    match open(version, progress, cx) {
        Ok(shown) => cx.global_mut::<ToastState>().shown = Some(shown),
        Err(err) => log::warn!("the update progress window could not open: {err:#}"),
    }
}

/// 进度条窗口的原生标识（Windows HWND、macOS 窗口号）；判断“有没有快贴窗口可见”时排除它。
pub fn native_id(cx: &App) -> Option<isize> {
    cx.try_global::<ToastState>()?
        .shown
        .as_ref()
        .map(|shown| shown.native)
}

fn hide(cx: &mut App) {
    let state = cx.default_global::<ToastState>();
    state.suppressed = false;
    if let Some(shown) = state.shown.take() {
        let _ = shown
            .handle
            .update(cx, |_, window, _| window.remove_window());
    }
}

fn open(version: &str, progress: f32, cx: &mut App) -> anyhow::Result<Shown> {
    let display = cx
        .primary_display()
        .ok_or_else(|| anyhow::anyhow!("no display"))?;
    let area = display.visible_bounds();
    let window_size = size(px(WIDTH), px(HEIGHT));
    let origin = area.bottom_right() - point(px(WIDTH + MARGIN), px(HEIGHT + MARGIN));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, window_size))),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(display.id()),
        window_background: if cfg!(target_os = "macos") {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    };
    let version = SharedString::from(version.to_owned());
    let mut native = None;
    let (handle, view) = kwikpaste_ui::open_window(options, cx, |window, cx| {
        native = Some(native::install(window, cx));
        cx.new(|_| UpdateToast { version, progress })
    })?;
    let native = match native.ok_or_else(|| anyhow::anyhow!("the toast window was not built"))? {
        Ok(native) => native,
        Err(err) => {
            // 已经显示出来的窗口不留在屏幕上。
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return Err(err);
        }
    };
    #[cfg(target_os = "macos")]
    handle.update(cx, |_, window, cx| {
        kwikpaste_ui::set_root_translucent(window, true, cx)
    })?;

    Ok(Shown {
        handle,
        view,
        native,
    })
}

#[cfg(target_os = "windows")]
mod native {
    use anyhow::{anyhow, bail};
    use gpui::{App, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// 点击不夺前台、DWM 圆角；首帧画好前先隐藏，免得露出一块空窗框。
    pub fn install(window: &mut Window, cx: &mut App) -> anyhow::Result<isize> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|err| anyhow!("toast window handle: {err:?}"))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            bail!("not a Win32 window");
        };
        let hwnd = handle.hwnd.get();
        kwikpaste_os::win::set_no_activate(hwnd);
        kwikpaste_os::win::material::set_round_corners(hwnd);
        crate::platform::reveal_after_first_frame(window, cx, |_, _| {});
        Ok(hwnd)
    }
}

#[cfg(target_os = "macos")]
mod native {
    use anyhow::{anyhow, bail};
    use gpui::{App, Window};
    use kwikpaste_os::mac::panel::Panel;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// 鼠标穿透、不随应用失活隐藏；透明底由调用方在 `Root` 建好后设置。
    pub fn install(window: &mut Window, _cx: &mut App) -> anyhow::Result<isize> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|err| anyhow!("toast window handle: {err:?}"))?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            bail!("not an AppKit window");
        };
        // SAFETY: GPUI 的窗口视图在窗口存活期间有效，这里只在建窗回调里用一次。
        let panel = unsafe { Panel::from_raw(handle.ns_view) };
        Ok(panel.install_toast()?)
    }
}
