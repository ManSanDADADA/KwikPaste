//! 截图扩展的整屏失败提示。没有窗口可挂提示，用原生对话框，同更新器的公告。

use gpui::App;
use kwikpaste_os::dialogs::{self, DialogButton};

use crate::i18n::t;

/// macOS 屏幕录制权限的系统设置页。
#[cfg(target_os = "macos")]
const SCREEN_CAPTURE_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// 扩展一块屏都没截到：缺屏幕录制权限时引导去系统设置，其他原因只告知失败。
pub fn capture_failed(permission: bool, cx: &mut App) {
    let title = t("preferences:extensions.screenshot.name").to_string();
    let (body, buttons) = if permission {
        (
            t("preferences:extensions.screenshot.permission").to_string(),
            vec![
                DialogButton::new(t("preferences:extensions.screenshot.openSettings")),
                DialogButton::new(t("common:actions.cancel")),
            ],
        )
    } else {
        (
            t("preferences:extensions.screenshot.captureFailed").to_string(),
            vec![DialogButton::new(t("common:ui.ok"))],
        )
    };
    cx.background_executor()
        .spawn(async move {
            #[cfg(target_os = "macos")]
            if permission
                && dialogs::show(&title, &body, &buttons) == Some(0)
                && let Err(err) = dialogs::open_url(SCREEN_CAPTURE_SETTINGS)
            {
                log::warn!("screen recording settings could not be opened: {err}");
            }
            #[cfg(not(target_os = "macos"))]
            dialogs::show(&title, &body, &buttons);
        })
        .detach();
}
