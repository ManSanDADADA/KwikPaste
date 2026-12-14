//! 长截图：屏幕解除定格，边框窗口标出选区，控制窗口显示拼好的长图；滚动下面的窗口时截帧拼接。
//!
//! 两个窗口都是不激活的置顶 `PopUp`，原生地定位和显示（同覆盖窗口），都不进截帧；选区里的点击和
//! 滚轮落到下面的窗口。平台差别见 `windows.rs`、`macos.rs`。

#[cfg(target_os = "macos")]
mod macos;
mod session;
mod view;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
use self::macos as platform;
#[cfg(target_os = "windows")]
use self::windows as platform;

use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Entity, Global, Render, Window,
    WindowBackgroundAppearance, WindowOptions,
};
use kwikpaste_ui::theme;

use crate::capture::Monitor;
use crate::geometry::{Point, Rect};
#[cfg(target_os = "windows")]
use crate::keys::Key;
use crate::overlay::native::{self, Native};
use session::{End, Frames, ScrollSession};
use view::{BorderView, ControlView};

/// 长截图的范围：选区所在屏的信息和选区（这块屏的物理像素）。
#[derive(Clone, Debug)]
pub struct Area {
    /// 这块屏在屏幕坐标里的范围（同 [`Monitor::bounds`]）。
    pub bounds: Rect,
    /// 这块屏截图的像素宽高。
    pub width: u32,
    pub height: u32,
    pub selection: Rect,
    /// GPUI `DisplayId` 的原始值，macOS 截帧和建窗时用。
    pub display: u64,
}

impl Area {
    pub fn new(monitor: &Monitor, selection: Rect) -> Self {
        Self {
            bounds: monitor.bounds,
            width: monitor.width,
            height: monitor.height,
            selection,
            display: monitor.display,
        }
    }

    /// 选区在屏幕坐标里的范围。
    pub fn screen_selection(&self) -> Rect {
        let sx = f64::from(self.bounds.width()) / f64::from(self.width.max(1));
        let sy = f64::from(self.bounds.height()) / f64::from(self.height.max(1));
        let x = |value: i32| self.bounds.left + (f64::from(value) * sx).round() as i32;
        let y = |value: i32| self.bounds.top + (f64::from(value) * sy).round() as i32;
        Rect {
            left: x(self.selection.left),
            top: y(self.selection.top),
            right: x(self.selection.right),
            bottom: y(self.selection.bottom),
        }
    }
}

/// 边框环的宽度（屏幕坐标）。
const BORDER: i32 = 2;
/// 状态条和边框、控制窗口和边框之间的空隙，状态条最宽多少（逻辑像素）。
const CHIP_GAP: f32 = 4.;
const CHIP_MAX_WIDTH: f32 = 360.;
const CONTROL_GAP: f32 = 8.;

/// 两个窗口的摆放，都是屏幕坐标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub selection: Rect,
    /// 边框环的外沿：选区外扩 [`BORDER`]。
    pub outer: Rect,
    /// 边框窗口：边框环加上状态条可能占的地方。
    pub border: Rect,
    /// 状态条左上角：选区左上角外侧，上面放不下放左下角外侧，都放不下放进选区左上角。
    pub chip: Point,
    /// 控制窗口：选区右侧，放不下放左侧，再放不下放进选区右下角。
    pub control: Rect,
    /// 屏幕坐标每逻辑像素。
    pub scale: f32,
}

impl Layout {
    /// `monitor` 是选区所在屏，`control` 是控制窗口的逻辑大小。
    pub fn new(selection: Rect, monitor: Rect, scale: f32, control: (f32, f32)) -> Self {
        let screen = |logical: f32| (logical * scale).round() as i32;
        let outer = Rect {
            left: selection.left - BORDER,
            top: selection.top - BORDER,
            right: selection.right + BORDER,
            bottom: selection.bottom + BORDER,
        };

        let (chip_height, chip_gap) = (screen(view::CHIP_HEIGHT), screen(CHIP_GAP));
        let left = outer.left.max(monitor.left);
        let chip = if outer.top - chip_gap - chip_height >= monitor.top {
            Point {
                x: left,
                y: outer.top - chip_gap - chip_height,
            }
        } else if outer.bottom + chip_gap + chip_height <= monitor.bottom {
            Point {
                x: left,
                y: outer.bottom + chip_gap,
            }
        } else {
            Point {
                x: selection.left + chip_gap,
                y: selection.top + chip_gap,
            }
        };
        let border = Rect {
            left: outer.left.min(chip.x),
            top: outer.top.min(chip.y),
            right: outer.right.max(chip.x + screen(CHIP_MAX_WIDTH)),
            bottom: outer.bottom.max(chip.y + chip_height),
        };

        let (width, height) = (screen(control.0), screen(control.1));
        let gap = screen(CONTROL_GAP);
        let top = selection.top.min(monitor.bottom - height).max(monitor.top);
        let (left, top) = if outer.right + gap + width <= monitor.right {
            (outer.right + gap, top)
        } else if outer.left - gap - width >= monitor.left {
            (outer.left - gap - width, top)
        } else {
            (
                selection.right - gap - width,
                selection.bottom - gap - height,
            )
        };
        Self {
            selection,
            outer,
            border,
            chip,
            control: Rect {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            scale,
        }
    }
}

#[derive(Default)]
struct Open(Option<Entity<ScrollSession>>);

impl Global for Open {}

fn open_session(cx: &App) -> Option<Entity<ScrollSession>> {
    cx.try_global::<Open>()?.0.clone()
}

/// 进入长截图。调用前覆盖层已经关掉。
pub fn start(area: Area, cx: &mut App) {
    if is_open(cx) {
        log::info!("a scrolling capture is already open");
        return;
    }
    let selection = area.screen_selection();
    if selection.is_empty() {
        log::warn!("the scrolling capture area is empty: {area:?}");
        return;
    }
    let scale = platform::scale(selection);
    let control = view::control_size(theme::text_scale(cx));
    let layout = Layout::new(selection, area.bounds, scale, control);
    log::info!("scrolling capture: {layout:?}");
    let (width, height) = (
        area.selection.width() as usize,
        area.selection.height() as usize,
    );
    // 预览图的清晰度：截图像素每逻辑像素。
    let pixels = scale * area.width as f32 / area.bounds.width().max(1) as f32;
    let frames = Frames::new(platform::Grabber::new(&area), width, height, pixels);
    let session = cx.new(|_| ScrollSession::new(selection, height));
    cx.set_global(Open(Some(session.clone())));
    platform::hook(false);

    cx.spawn(async move |cx| {
        if let Err(err) = open_windows(&session, &layout, area.display, cx) {
            log::error!("the scrolling capture windows could not open: {err:#}");
            session.update(cx, |session, cx| session.end(End::Cancel, cx));
        }
        session::run(session.downgrade(), frames, layout, cx).await;
    })
    .detach();
}

/// 自测用：开始自动滚动。
pub fn start_auto(cx: &mut App) {
    if let Some(session) = open_session(cx) {
        session.update(cx, |session, cx| session.set_auto(true, cx));
    }
}

/// 建好两个隐藏的窗口，再在 App 借用之外原生地定位、显示。窗口一建好就登记到会话，出错时由会话关掉。
fn open_windows(
    session: &Entity<ScrollSession>,
    layout: &Layout,
    display: u64,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let (border_view, border, control) = cx.update(|cx| -> anyhow::Result<_> {
        let mut options = native::options(display);
        // macOS 的边框窗口透明，只画边框环和状态条；Windows 靠窗口区域。
        if cfg!(target_os = "macos") {
            options.window_background = WindowBackgroundAppearance::Transparent;
        }
        let (handle, border_view, border) = build(layout.border, options, cx, {
            let (session, layout) = (session.clone(), *layout);
            move |_, cx| cx.new(|cx| BorderView::new(session, layout, cx))
        })?;
        session.update(cx, |session, _| session.add_window(handle, false));
        let (handle, _, control) = build(layout.control, native::options(display), cx, {
            let session = session.clone();
            move |window, cx| cx.new(|cx| ControlView::new(session, window, cx))
        })?;
        session.update(cx, |session, _| session.add_window(handle, true));
        Ok((border_view, border, control))
    })?;

    platform::show_border(&border, layout)?;
    platform::follow_chip(&border_view, &border, layout, cx);
    platform::show_control(&control)
}

/// 建一个隐藏的不激活窗口（在 App 借用里调用），返回窗口、视图和原生部分。两个窗口都不主动成为
/// key window（macOS 的控制窗口要被点过才收键盘）。
fn build<V: Render>(
    bounds: Rect,
    options: WindowOptions,
    cx: &mut App,
    view: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<(AnyWindowHandle, Entity<V>, Native)> {
    let mut attached = None;
    let (handle, view) = kwikpaste_ui::open_window(options, cx, |window, cx| {
        attached = Some(Native::attach(window, cx, bounds, false, || {}));
        view(window, cx)
    })?;
    match attached.unwrap_or_else(|| Err(anyhow::anyhow!("the window was not built"))) {
        Ok(native) => Ok((handle, view, native)),
        Err(err) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            Err(err)
        }
    }
}

/// 长截图开着（这时截图快捷键不响应）。交付完长图才算关上。
pub fn is_open(cx: &App) -> bool {
    open_session(cx).is_some()
}

/// 键盘钩子转来的键：`Esc` 放弃，`Enter` 复制，空格停止自动滚动。
#[cfg(target_os = "windows")]
pub fn key(key: Key, cx: &mut App) {
    if let Some(session) = open_session(cx) {
        session.update(cx, |session, cx| session.key(key, cx));
    }
}

/// 交付完（或放弃）之后：回到空闲，稍后收缩工作集。
fn closed(cx: &mut App) {
    cx.set_global(Open(None));
    crate::overlay::trim_when_idle(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    const MONITOR: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    #[test]
    fn the_status_goes_above_and_the_controls_to_the_right() {
        let layout = Layout::new(rect(400, 300, 1000, 800), MONITOR, 1.5, (240., 320.));
        assert_eq!(layout.outer, rect(398, 298, 1002, 802));
        assert_eq!(layout.chip, Point { x: 398, y: 259 });
        assert_eq!(layout.border, rect(398, 259, 1002, 802));
        assert_eq!(layout.control, rect(1014, 300, 1374, 780));
    }

    #[test]
    fn at_the_top_right_they_go_below_and_to_the_left() {
        let layout = Layout::new(rect(1500, 0, 1920, 600), MONITOR, 1., (240., 320.));
        assert_eq!(layout.chip, Point { x: 1498, y: 606 });
        assert_eq!(layout.border, rect(1498, -2, 1922, 628));
        assert_eq!(layout.control, rect(1250, 0, 1490, 320));
    }

    #[test]
    fn a_full_screen_selection_takes_both_inside() {
        let layout = Layout::new(MONITOR, MONITOR, 1., (240., 320.));
        assert_eq!(layout.chip, Point { x: 4, y: 4 });
        assert_eq!(layout.control, rect(1672, 752, 1912, 1072));
    }
}
