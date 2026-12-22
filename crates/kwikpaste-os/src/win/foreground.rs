//! 把普通（可激活）窗口带到前台，例如偏好设置窗口。
//!
//! 托盘点击、全局热键之后本进程通常有前台权限，`SetForegroundWindow` 直接成功。被系统的前台锁
//! 拒绝时，按面板编辑态的做法注入一次带标记的 Alt、由自己的键盘钩子吞掉，再取前台：钩子没在运行
//! （面板隐藏）就临时装上、关掉导航，用完卸下。绝不注入会漏给目标应用的普通 Alt。

use std::ffi::c_void;
use std::io;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsZoomed, SW_MAXIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowPos, ShowWindow,
};

use super::{keyboard, monitor, rect_from_win32, set_foreground};
use crate::geometry::center_in;

/// 钩子确认吞掉带标记的 Alt 的最长等待（实测约 1.5 ms）。
const MARKED_ALT_TIMEOUT: Duration = Duration::from_millis(50);

/// 窗口不在光标所在的显示器上就挪过去居中，最小化的先还原，最大化的挪完仍最大化。
pub fn move_to_cursor_monitor(hwnd: isize) -> io::Result<()> {
    let window = HWND(hwnd as *mut c_void);
    let current = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    if current.0 as u64 == monitor::handle_at_cursor()? {
        return Ok(());
    }

    let work_area = monitor::at_cursor()?.work_area;
    if unsafe { IsIconic(window) }.as_bool() {
        let _ = unsafe { ShowWindow(window, SW_RESTORE) };
    }
    let maximized = unsafe { IsZoomed(window) }.as_bool();
    if maximized {
        let _ = unsafe { ShowWindow(window, SW_RESTORE) };
    }
    // 先只移位置：两块屏缩放不同时系统会发 `WM_DPICHANGED`，GPUI 换算完大小再居中。
    let flags = SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe {
        SetWindowPos(
            window,
            None,
            work_area.left,
            work_area.top,
            0,
            0,
            flags | SWP_NOSIZE,
        )
    }
    .map_err(io::Error::other)?;
    let mut rect = RECT::default();
    unsafe { GetWindowRect(window, &mut rect) }.map_err(io::Error::other)?;
    let target = center_in(work_area, rect_from_win32(rect).size());
    unsafe {
        SetWindowPos(
            window,
            None,
            target.left,
            target.top,
            target.width(),
            target.height(),
            flags,
        )
    }
    .map_err(io::Error::other)?;
    if maximized {
        let _ = unsafe { ShowWindow(window, SW_MAXIMIZE) };
    }
    Ok(())
}

/// 最小化了就先还原，再取前台。返回之后它是否是前台窗口。
pub fn bring_to_front(hwnd: isize) -> bool {
    let window = HWND(hwnd as *mut c_void);
    if unsafe { IsIconic(window) }.as_bool() {
        let _ = unsafe { ShowWindow(window, SW_RESTORE) };
    }
    if set_foreground(hwnd) {
        return true;
    }

    let started_here = !keyboard::is_running();
    if started_here {
        if let Err(err) = keyboard::start() {
            log::warn!("keyboard hook unavailable for taking the foreground: {err}");
            return false;
        }
        keyboard::set_navigation(false);
    }
    let taken = keyboard::swallow_marked_alt(MARKED_ALT_TIMEOUT) && set_foreground(hwnd);
    if started_here {
        keyboard::stop();
    }
    taken
}
