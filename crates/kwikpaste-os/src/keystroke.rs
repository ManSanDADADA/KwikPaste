//! 模拟系统级粘贴（1.x 的 `keystroke/`）。
//!
//! 写回剪贴板由 core 负责；这里只做「按键注入」这一步，监听回环由 core 的写回守卫抑制。
//!
//! - Windows：`SendInput` 的 Ctrl+V。默认不用 Shift+Insert：Monaco 等编辑器把 Insert 当成切换改写模式；
//!   只有 Ctrl+V 不是粘贴的几个终端（WindTerm、PuTTY 等）改发 Shift+Insert。
//! - macOS：按事件投递权限发送 ⌘V，受限时只投给已授权的前台应用。

#[cfg(target_os = "macos")]
use crate::mac::keystroke as platform;
#[cfg(target_os = "windows")]
use crate::win::keystroke as platform;

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PasteTarget {
    Global,
    Process(i32),
}

/// 全局事件和按应用授权是两条独立路径。拒绝时不投递，也不从定向投递重试全局投递。
#[cfg(any(target_os = "macos", test))]
pub(crate) fn paste_target(
    can_post: bool,
    supports_scoped: bool,
    trusted_pid: impl FnOnce() -> Option<i32>,
) -> std::io::Result<PasteTarget> {
    if can_post {
        return Ok(PasteTarget::Global);
    }
    if supports_scoped && let Some(pid) = trusted_pid() {
        return Ok(PasteTarget::Process(pid));
    }
    Err(std::io::ErrorKind::PermissionDenied.into())
}

/// 向系统事件队列投递一次粘贴（Windows Ctrl+V，少数终端 Shift+Insert；macOS ⌘V），落到当前前台窗口。
pub fn simulate_paste() -> std::io::Result<()> {
    platform::simulate_paste()
}

/// 全局快捷键命中时用户还按着修饰键；Windows 上 Alt / Win 在没有其它按键参与时松开，会激活目标窗口的
/// 菜单栏或弹出开始菜单。趁它们还按着时注入一次无意义的按键，让这次松开不再被当成单独按下。
/// macOS 松开 ⌥ / ⌘ 没有这个副作用，什么都不做。
pub fn mask_modifier_release() -> std::io::Result<()> {
    platform::mask_modifier_release()
}

/// 用户是否还按着任意修饰键（Ctrl / Shift / Alt / Win，macOS 是 ⌃ ⇧ ⌥ ⌘）。
pub fn modifiers_pressed() -> bool {
    platform::modifiers_pressed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_post_access_needs_no_target_request() {
        for scoped in [false, true] {
            assert_eq!(
                paste_target(true, scoped, || unreachable!()).unwrap(),
                PasteTarget::Global
            );
        }
    }

    #[test]
    fn scoped_paste_checks_the_current_target_each_time() {
        assert_eq!(
            paste_target(false, true, || Some(42)).unwrap(),
            PasteTarget::Process(42)
        );
        assert_eq!(
            paste_target(false, true, || None).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            paste_target(false, false, || unreachable!())
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
