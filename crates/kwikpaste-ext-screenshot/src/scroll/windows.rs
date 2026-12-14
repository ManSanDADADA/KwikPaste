//! 长截图的 Windows 部分：屏幕缩放、边框窗口的区域、截屏排除、截帧和自动滚动的输入。
//! 屏幕坐标都是物理像素（进程是 Per-Monitor V2 DPI 感知）。

use std::rc::Rc;

use anyhow::bail;
use gpui::{App, AsyncApp, Entity, Window};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, HRGN, MONITOR_DEFAULTTONEAREST, MonitorFromRect,
    RGN_COMBINE_MODE, RGN_DIFF, RGN_ERROR, RGN_OR, SetWindowRgn,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SetCursorPos, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    WHEEL_DELTA,
};

use super::view::BorderView;
use super::{Area, Layout};
use crate::capture;
use crate::geometry::{Point, Rect};
use crate::keys::windows::{self as hook, HookMode};
use crate::overlay::native::Native;

/// 屏幕坐标每逻辑像素：选区所在屏的 DPI / 96。
pub fn scale(rect: Rect) -> f32 {
    let monitor = unsafe { MonitorFromRect(&to_win32(rect), MONITOR_DEFAULTTONEAREST) };
    let (mut x, mut y) = (0, 0);
    match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) if x > 0 => x as f32 / 96.,
        result => {
            log::warn!("the monitor DPI is unknown ({result:?}); using 96");
            1.
        }
    }
}

/// 边框窗口：定好位置，窗口只留边框环，截屏排除，最后才显示（先设区域，选区里不会闪出整块强调色）。
/// 区域设不上就不显示：整块窗口会盖住选区、挡住滚轮。
pub fn show_border(native: &Native, layout: &Layout) -> anyhow::Result<()> {
    native.place()?;
    set_region(native.hwnd(), layout, None)?;
    exclude_from_capture(native.hwnd());
    native.show_window();
    Ok(())
}

pub fn show_control(native: &Native) -> anyhow::Result<()> {
    native.place()?;
    exclude_from_capture(native.hwnd());
    native.show_window();
    Ok(())
}

/// 状态条每次量出新的大小，就把它并进边框窗口的区域。
pub fn follow_chip(view: &Entity<BorderView>, native: &Native, layout: &Layout, cx: &mut AsyncApp) {
    let (hwnd, layout) = (native.hwnd(), *layout);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.on_chip(
                Rc::new(move |chip: Rect, window: &mut Window, cx: &mut App| {
                    // 设窗口区域会同步发窗口消息，要在 App 借用之外。
                    window
                        .spawn(cx, async move |_| {
                            if let Err(err) = set_region(hwnd, &layout, Some(chip)) {
                                log::error!("the status could not join the border: {err:#}");
                            }
                        })
                        .detach();
                }),
                cx,
            );
        });
    });
}

/// 边框窗口的区域：边框环（`layout.outer` 减去选区），量出状态条后再并上它（屏幕坐标）。
/// 区域按窗口左上角（含非客户区）为原点。
fn set_region(hwnd: HWND, layout: &Layout, chip: Option<Rect>) -> anyhow::Result<()> {
    let mut window = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut window) }?;
    let local = |rect: Rect| {
        let region = unsafe {
            CreateRectRgn(
                rect.left - window.left,
                rect.top - window.top,
                rect.right - window.left,
                rect.bottom - window.top,
            )
        };
        (!region.is_invalid()).then_some(region)
    };
    let Some(region) = local(layout.outer) else {
        bail!("CreateRectRgn failed");
    };
    let combined = combine(region, local(layout.selection), RGN_DIFF)
        && chip.is_none_or(|chip| combine(region, local(chip), RGN_OR));
    // 成功后区域归系统所有，不能再删。
    if !combined || unsafe { SetWindowRgn(hwnd, Some(region), true) } == 0 {
        let _ = unsafe { DeleteObject(region.into()) };
        bail!(
            "the border region could not be set: {}",
            std::io::Error::last_os_error()
        );
    }
    log::info!(
        "the border window is at {window:?}; its region is {:?} minus the selection {:?}, plus \
         the status {chip:?}",
        layout.outer,
        layout.selection
    );
    Ok(())
}

/// `region` 和 `other` 按 `mode` 合并到 `region`，用完删掉 `other`。
fn combine(region: HRGN, other: Option<HRGN>, mode: RGN_COMBINE_MODE) -> bool {
    let Some(other) = other else {
        return false;
    };
    let combined = unsafe { CombineRgn(Some(region), Some(region), Some(other), mode) };
    let _ = unsafe { DeleteObject(other.into()) };
    combined != RGN_ERROR
}

/// 截屏（包括本扩展自己截帧用的 `BitBlt`）里看不到这个窗口。Windows 10 2004 起才有；
/// 没有时控制窗口放进选区会被截进去，只记日志。
fn exclude_from_capture(hwnd: HWND) {
    if let Err(err) = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } {
        log::warn!("the window is not excluded from capture: {err}");
    }
}

/// 截帧：每次从屏幕 DC 截选区。
pub struct Grabber {
    rect: Rect,
}

impl Grabber {
    pub fn new(area: &Area) -> Self {
        Self {
            rect: area.screen_selection(),
        }
    }

    pub fn grab(&mut self) -> anyhow::Result<Vec<u8>> {
        Ok(capture::windows::grab(self.rect)?)
    }
}

/// 长截图期间的键盘钩子：只吞 `Esc`、`Enter`，自动滚动时再吞空格。
pub fn hook(auto: bool) {
    if let Err(err) = hook::start() {
        log::error!("the keyboard hook could not be installed: {err}");
    }
    hook::set_mode(HookMode::Scroll { space: auto });
}

pub fn unhook() {
    hook::stop();
}

/// 指针移到 `rect` 中央。
pub fn center_cursor(rect: Rect) {
    let (x, y) = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
    if let Err(err) = unsafe { SetCursorPos(x, y) } {
        log::warn!("the pointer could not be moved: {err}");
    }
}

pub fn cursor_in(rect: Rect) -> bool {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.is_ok()
        && rect.contains(Point {
            x: point.x,
            y: point.y,
        })
}

/// 在指针处向下滚一格。
pub fn wheel_down() {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                // 负值向下滚；字段是 u32，按位存。
                mouseData: (-(WHEEL_DELTA as i32)) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    if unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } != 1 {
        log::warn!(
            "the wheel could not be sent: {}",
            std::io::Error::last_os_error()
        );
    }
}

fn to_win32(rect: Rect) -> RECT {
    RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}
