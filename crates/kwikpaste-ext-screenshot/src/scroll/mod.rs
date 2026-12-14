//! 长截图：屏幕解除定格，边框窗口标出选区，控制窗口显示拼好的长图；滚动下面的窗口时截帧拼接。

#[cfg(target_os = "windows")]
pub mod border;
#[cfg(target_os = "windows")]
mod windows;

use gpui::App;

use crate::capture::Monitor;
use crate::geometry::Rect;

/// 长截图的范围：选区所在屏的信息和选区（这块屏的物理像素）。
#[derive(Clone, Debug)]
#[allow(dead_code)]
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
}

/// 进入长截图。调用前覆盖层已经关掉。
pub fn start(area: Area, _cx: &mut App) {
    log::info!("scrolling capture is not available yet: {area:?}");
}

/// 长截图开着（这时截图快捷键不响应）。
pub fn is_open(_cx: &App) -> bool {
    false
}
