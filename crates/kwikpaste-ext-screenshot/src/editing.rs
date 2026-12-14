//! 输入文字标注时，让覆盖窗口临时能接收键盘和输入法。
//!
//! Windows 的覆盖窗口平时不激活，键由低级键盘钩子吞掉再转给界面，收不到输入法。照主程序
//! `platform/editing.rs` 的鼠标触发做法：在覆盖窗口上按下左键时去掉 `WS_EX_NOACTIVATE`，直接
//! `SetForegroundWindow`（本进程刚收到点击，系统允许），钩子放行所有按键；结束时恢复，覆盖窗口还是
//! 前台就把前台还给原窗口。不用 `AttachThreadInput`、GPUI 的 `activate` 这类会把按键漏给别的应用的兜底。
//!
//! macOS 的覆盖窗口是能成为 key window 的不激活面板，输入框直接收键和输入法，这里什么都不做。

use std::io;

use gpui::Window;
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::HWND;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, IsWindow, SetForegroundWindow,
    SetWindowLongPtrW, WS_EX_NOACTIVATE,
};

#[cfg(target_os = "windows")]
use crate::keys::windows::{HookMode, set_mode};

/// 正在输入：覆盖窗口能收键盘和输入法。输入结束时调用 [`Typing::end`]。
pub struct Typing {
    #[cfg(target_os = "windows")]
    hwnd: HWND,
    /// 开始输入前的前台窗口。
    #[cfg(target_os = "windows")]
    previous: HWND,
}

/// 让 `window` 接收键盘和输入法。拿不到前台时恢复原样，返回错误。
#[cfg(target_os = "windows")]
pub fn begin(window: &Window) -> io::Result<Typing> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|err| io::Error::other(format!("overlay window handle: {err:?}")))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Err(io::Error::other("the overlay is not a Win32 window"));
    };
    let hwnd = HWND(handle.hwnd.get() as _);
    let previous = unsafe { GetForegroundWindow() };

    set_activatable(hwnd, true);
    let accepted = unsafe { SetForegroundWindow(hwnd) }.as_bool();
    let foreground = unsafe { GetForegroundWindow() };
    if !accepted || foreground != hwnd {
        set_activatable(hwnd, false);
        return Err(io::Error::other(format!(
            "Windows refused to make the overlay the foreground window (foreground is {:?})",
            foreground.0
        )));
    }
    set_mode(HookMode::Typing);
    Ok(Typing { hwnd, previous })
}

#[cfg(target_os = "macos")]
pub fn begin(_: &Window) -> io::Result<Typing> {
    Ok(Typing {})
}

impl Typing {
    /// 输入结束：恢复不激活、钩子切回覆盖层；覆盖窗口还是前台时把前台还给原窗口。
    pub fn end(self) {
        #[cfg(target_os = "windows")]
        {
            let foreground = unsafe { GetForegroundWindow() } == self.hwnd;
            set_activatable(self.hwnd, false);
            set_mode(HookMode::Overlay);
            let previous = self.previous;
            if foreground
                && previous != self.hwnd
                && unsafe { IsWindow(Some(previous)) }.as_bool()
                && !unsafe { SetForegroundWindow(previous) }.as_bool()
            {
                log::info!("Windows refused to give the foreground back");
            }
        }
    }
}

/// 去掉或加回 `WS_EX_NOACTIVATE`。
#[cfg(target_os = "windows")]
fn set_activatable(hwnd: HWND, activatable: bool) {
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_NOACTIVATE.0 as isize;
        let next = if activatable {
            ex_style & !flag
        } else {
            ex_style | flag
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
    }
}
