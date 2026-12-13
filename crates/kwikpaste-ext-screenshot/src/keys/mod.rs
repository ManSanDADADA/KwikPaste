//! 覆盖层处理的按键。Windows 的覆盖窗口不激活、收不到键盘消息，按键由低级键盘钩子转发；
//! macOS 的覆盖窗口能成为 key window，按键照常从 GPUI 来。

#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    /// 方向键：这一下移动的像素（按住 Shift 时是 10）。
    Arrow {
        dx: i32,
        dy: i32,
    },
    /// Shift 按下 / 松开（译文模式按住看原图）。
    Shift(bool),
    /// `C`：复制放大镜下的颜色值。
    C,
    /// `Ctrl+A`（macOS `Cmd+A`）。
    SelectAll,
    /// `Ctrl+C`（macOS `Cmd+C`）。
    Copy,
}

/// 方向键一下移动的像素。
pub fn arrow_step(shift: bool) -> i32 {
    if shift { 10 } else { 1 }
}
