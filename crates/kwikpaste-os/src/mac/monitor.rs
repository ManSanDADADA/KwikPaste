//! macOS 的显示器几何。

use objc2::{MainThreadMarker, available};
use objc2_app_kit::NSScreen;
use objc2_core_graphics::{CGError, CGEvent, CGGetDisplaysWithPoint};

/// 一块显示器的范围（point，左上角为原点、向下为正，与 `CGDisplayBounds` 相同）与缩放。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// `backingScaleFactor`。
    pub scale: f64,
    /// 刘海占去的高度；没有刘海时为 0。
    pub notch: f64,
}

/// 光标所在显示器的 `CGDirectDisplayID`，数值就是 GPUI 的 `DisplayId`。
pub fn display_at_cursor() -> Option<u32> {
    let event = CGEvent::new(None)?;
    let point = CGEvent::location(Some(&event));
    let (mut display, mut count) = (0, 0);
    // SAFETY: 两个指针都指向本次调用期间存活的变量，`max_displays` 与缓冲区大小一致。
    let status = unsafe { CGGetDisplaysWithPoint(point, 1, &mut display, &mut count) };
    (status == CGError::Success && count > 0).then_some(display)
}

/// 全部显示器。`NSScreen` 只能在主线程上读；不在主线程时返回空。
pub fn screens() -> Vec<ScreenFrame> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    // NSScreen 的 frame 以主屏左下角为原点、向上为正；按主屏高度翻成左上角原点。
    let Some(primary_height) = screens
        .iter()
        .next()
        .map(|screen| screen.frame().size.height)
    else {
        return Vec::new();
    };

    screens
        .iter()
        .map(|screen| {
            let frame = screen.frame();
            ScreenFrame {
                x: frame.origin.x,
                y: primary_height - frame.origin.y - frame.size.height,
                width: frame.size.width,
                height: frame.size.height,
                scale: screen.backingScaleFactor(),
                notch: if available!(macos = 12.0) {
                    screen.safeAreaInsets().top
                } else {
                    0.
                },
            }
        })
        .collect()
}
