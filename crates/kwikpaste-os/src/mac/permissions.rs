//! macOS 剪贴板读取、跨应用粘贴与系统设置入口。

use std::io;

use objc2::available;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardAccessBehavior, NSWorkspace};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use crate::dialogs::open_url;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: &'static NSString;
    fn AXIsProcessTrustedWithOptions(options: &NSDictionary<NSString, AnyObject>) -> u8;
}

/// 不同 macOS 版本中，发送粘贴按键对应的「隐私与安全性」设置。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PastePermission {
    Accessibility,
    DeviceControl,
    ProtectionOverride,
}

/// 以当前运行的系统版本为准，兼容使用旧 SDK 构建的安装包。
pub fn paste_permission() -> PastePermission {
    if available!(macos = 27.3) {
        PastePermission::ProtectionOverride
    } else if available!(macos = 27.0) {
        PastePermission::DeviceControl
    } else {
        PastePermission::Accessibility
    }
}

/// 只读取授权策略，不读取剪贴板内容，也不把尚未询问或每次询问当成拒绝。
pub fn pasteboard_read_denied() -> bool {
    available!(macos = 15.4)
        && NSPasteboard::generalPasteboard().accessBehavior()
            == NSPasteboardAccessBehavior::AlwaysDeny
}

/// 27.3 起，进程级的 AXIsProcessTrusted 无法判断能否控制当前目标。
/// 只查询前台应用的授权。若系统需要交互，本次不补发按键，避免焦点已切换。
pub(super) fn trusted_frontmost_pid() -> Option<i32> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    if pid <= 0 || pid as u32 == std::process::id() {
        return None;
    }
    let bundle = app.bundleIdentifier()?;

    let Some(key) = target_bundle_key() else {
        log::warn!("macOS target-specific AX permission check is unavailable");
        return None;
    };
    let prompt = NSNumber::numberWithBool(true);
    let options = NSDictionary::<NSString, AnyObject>::from_slices(
        &[key, unsafe { kAXTrustedCheckOptionPrompt }],
        &[&bundle, &prompt],
    );
    let trusted = unsafe { AXIsProcessTrustedWithOptions(&options) != 0 };
    let active = app.isActive();
    log::debug!("macOS scoped paste check: trusted={trusted}, active={active}");
    (trusted && active).then_some(pid)
}

/// 旧系统没有这个常量，强链接会导致启动失败。符号地址指向系统持有的 CFStringRef，
/// 可桥接为 NSString；ApplicationServices 在进程生命周期内始终加载。
fn target_bundle_key() -> Option<&'static NSString> {
    unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"kAXTrustedCheckOptionTargetBundleIdentifier".as_ptr(),
        )
        .cast::<*const NSString>()
        .as_ref()?
        .as_ref()
    }
}

/// 27.3 仍用 Privacy_Accessibility 定位普通应用的「系统与 App 保护覆盖」。
pub fn open_accessibility_settings() -> io::Result<()> {
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
}

/// 27.3 移除了 Privacy_AllFiles 深链接，改从「隐私与安全性」进入。
pub fn open_full_disk_access_settings() -> io::Result<()> {
    if available!(macos = 27.3) {
        return open_privacy_settings();
    }
    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
}

pub fn open_privacy_settings() -> io::Result<()> {
    open_url("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_access_key_resolves_without_requesting_control() {
        if paste_permission() == PastePermission::ProtectionOverride {
            assert!(target_bundle_key().is_some());
        }
    }
}
