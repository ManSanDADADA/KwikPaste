//! Windows：每块屏一个线程从屏幕 DC `BitBlt`（带 `CAPTUREBLT`，连分层窗口一起）到 DIB 段；
//! 同一时刻用 `EnumWindows` 取窗口列表。进程是 Per-Monitor V2 DPI 感知（GPUI 的清单），
//! 坐标都是物理像素。

use std::ffi::c_void;
use std::io;

use kwikpaste_ext_protocol::CaptureFailure;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, HDC, HMONITOR, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

use super::Frame;
use crate::geometry::Rect;

pub fn capture() -> Result<(Vec<Frame>, Vec<Rect>), CaptureFailure> {
    let monitors = monitors();
    std::thread::scope(|scope| {
        let grabs: Vec<_> = monitors
            .iter()
            .filter_map(|&bounds| {
                std::thread::Builder::new()
                    .name("capture".into())
                    .spawn_scoped(scope, move || (bounds, grab(bounds)))
                    .map_err(|err| log::warn!("no capture thread for {bounds:?}: {err}"))
                    .ok()
            })
            .collect();
        let windows = windows();

        let mut frames = Vec::new();
        for grab in grabs {
            match grab.join() {
                Ok((bounds, Ok(bgra))) => frames.push(Frame {
                    bounds,
                    width: bounds.width() as u32,
                    height: bounds.height() as u32,
                    bgra,
                    display: 0,
                }),
                Ok((bounds, Err(err))) => log::warn!("monitor {bounds:?} was skipped: {err}"),
                Err(_) => log::error!("a capture thread stopped"),
            }
        }
        Ok((frames, windows))
    })
}

fn monitors() -> Vec<Rect> {
    let mut monitors: Vec<Rect> = Vec::new();
    let data = LPARAM(&raw mut monitors as isize);
    if !unsafe { EnumDisplayMonitors(None, None, Some(monitor_proc), data) }.as_bool() {
        log::warn!("EnumDisplayMonitors failed: {}", io::Error::last_os_error());
    }
    monitors
}

unsafe extern "system" fn monitor_proc(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<Rect>) };
    if let Some(rect) = unsafe { rect.as_ref() } {
        monitors.push(from_win32(*rect));
    }
    true.into()
}

/// 截屏幕上的一块（屏幕坐标），返回 BGRA（Alpha 置 255：`BitBlt` 不写 Alpha，GPUI 会当成透明）。
pub fn grab(bounds: Rect) -> io::Result<Vec<u8>> {
    let screen = unsafe { GetDC(None) };
    if screen.is_invalid() {
        return Err(io::Error::other("GetDC failed"));
    }
    let memory = unsafe { CreateCompatibleDC(Some(screen)) };
    let pixels = if memory.is_invalid() {
        Err(io::Error::other("CreateCompatibleDC failed"))
    } else {
        let pixels = blit(screen, memory, bounds);
        let _ = unsafe { DeleteDC(memory) };
        pixels
    };
    unsafe { ReleaseDC(None, screen) };
    pixels
}

fn blit(screen: HDC, memory: HDC, bounds: Rect) -> io::Result<Vec<u8>> {
    let (width, height) = (bounds.width(), bounds.height());
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负高度：自上而下的行序，和 GPUI 的帧一致。
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap =
        unsafe { CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
            .map_err(io::Error::other)?;
    let previous = unsafe { SelectObject(memory, bitmap.into()) };
    let copied = unsafe {
        BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            bounds.left,
            bounds.top,
            SRCCOPY | CAPTUREBLT,
        )
    };
    let pixels = copied.map_err(io::Error::other).and_then(|()| {
        if bits.is_null() {
            return Err(io::Error::other("the DIB section has no bits"));
        }
        let length = width as usize * height as usize * 4;
        let mut pixels = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), length) }.to_vec();
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = u8::MAX;
        }
        Ok(pixels)
    });
    unsafe {
        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
    }
    pixels
}

/// 可见、没被 cloak（别的虚拟桌面、挂起的 UWP）、不是本进程的顶层窗口，矩形不含阴影。
fn windows() -> Vec<Rect> {
    let mut handles: Vec<HWND> = Vec::new();
    let data = LPARAM(&raw mut handles as isize);
    if let Err(err) = unsafe { EnumWindows(Some(window_proc), data) } {
        log::warn!("EnumWindows failed: {err}");
    }
    let own = unsafe { GetCurrentProcessId() };
    handles
        .into_iter()
        .filter_map(|hwnd| window_rect(hwnd, own))
        .collect()
}

unsafe extern "system" fn window_proc(hwnd: HWND, data: LPARAM) -> BOOL {
    let handles = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
    handles.push(hwnd);
    true.into()
}

fn window_rect(hwnd: HWND, own: u32) -> Option<Rect> {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // 点不中的透明窗口（显卡、录屏软件的全屏浮层）不算“鼠标下面的窗口”。
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if pid == own || ex_style & WS_EX_TRANSPARENT.0 as isize != 0 {
        return None;
    }
    let mut cloaked = 0_u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    }
    .ok()?;
    if cloaked != 0 {
        return None;
    }
    let mut rect = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .ok()?;
    let rect = from_win32(rect);
    (!rect.is_empty()).then_some(rect)
}

fn from_win32(rect: RECT) -> Rect {
    Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}
