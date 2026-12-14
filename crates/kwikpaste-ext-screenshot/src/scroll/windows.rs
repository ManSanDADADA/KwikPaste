//! 长截图窗口的 Windows 部分：窗口区域和截屏排除。

use anyhow::bail;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, HRGN, RGN_DIFF, RGN_ERROR, SetWindowRgn,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

use crate::geometry::Rect;

/// 窗口只留 `outer` 减去 `inner` 的环形区域（屏幕坐标），环外的点击和滚轮落到下面的窗口。
/// 在窗口定好位置之后调用：区域按窗口左上角（含非客户区）为原点。
pub fn set_ring(hwnd: HWND, outer: Rect, inner: Rect) -> anyhow::Result<()> {
    let mut window = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut window) }?;
    let local = |rect: Rect| Rect {
        left: rect.left - window.left,
        top: rect.top - window.top,
        right: rect.right - window.left,
        bottom: rect.bottom - window.top,
    };
    let (outer, inner) = (local(outer), local(inner));
    let ring = rect_region(outer);
    let hole = rect_region(inner);
    let combined = unsafe { CombineRgn(Some(ring), Some(ring), Some(hole), RGN_DIFF) };
    let _ = unsafe { DeleteObject(hole.into()) };
    if ring.is_invalid() || hole.is_invalid() || combined == RGN_ERROR {
        let _ = unsafe { DeleteObject(ring.into()) };
        bail!("the ring region could not be built");
    }
    // 成功后区域归系统所有，不能再删。
    if unsafe { SetWindowRgn(hwnd, Some(ring), true) } == 0 {
        let _ = unsafe { DeleteObject(ring.into()) };
        bail!("SetWindowRgn failed: {}", std::io::Error::last_os_error());
    }
    log::info!(
        "the border window is at {window:?} on screen; its region is {outer:?} minus {inner:?} \
         in window coordinates"
    );
    Ok(())
}

fn rect_region(rect: Rect) -> HRGN {
    unsafe { CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom) }
}

/// 截屏（包括本扩展自己的 `BitBlt`）里看不到这个窗口。Windows 10 2004 起才有。
pub fn exclude_from_capture(hwnd: HWND) -> windows::core::Result<()> {
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }
}
