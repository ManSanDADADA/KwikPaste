//! macOS 的应用识别（1.x `clipboard/source.rs` 与 `apps_registry.rs` 的 `mod macos`）。
//! 应用 id 是 bundle id，显示名取本地化名称。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kwikpaste_core::app_ids::same_app;
use kwikpaste_core::db::models::Platform;
use kwikpaste_core::platform::{FrontmostApp, ScannedApp};
use kwikpaste_core::{AppError, Result};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSPasteboard, NSRunningApplication, NSWorkspace,
};
use objc2_core_foundation::{CFArray, CFDictionary};
use objc2_core_graphics::{
    CGEvent, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowLayer,
    kCGWindowOwnerPID,
};

use objc2_foundation::NSString;

use super::trigger_pause::{window_bounds, window_number};

/// 当前前台应用。在剪贴板变化回调里同步调用；没有 bundle id 的进程（命令行子进程等）返回 `None`，
/// 避免主键不稳定。
/// macOS 的粘贴板没有「所有者进程」这个概念。
pub fn clipboard_owner() -> Option<PathBuf> {
    None
}

/// 写这次剪贴板内容的应用：写的一方带了 nspasteboard.org 约定的来源标记（bundle id）就按它，
/// 否则按前台应用。
pub fn clipboard_source_app(_owner: Option<&Path>) -> Option<FrontmostApp> {
    autoreleasepool(|_| {
        let id = NSPasteboard::generalPasteboard()
            .stringForType(&NSString::from_str("org.nspasteboard.source"))?;
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&id)
            .iter()
            .find_map(|app| running_app(&app))
    })
    .or_else(frontmost_app)
}

/// 有没有应用包文件名为 `bundle_name`（如 `WeType.app`）的应用在运行，包括输入法这类后台应用。
pub fn process_running(bundle_name: &str) -> bool {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter_map(|app| bundle_path(&app))
            .any(|path| path.file_name().is_some_and(|name| name == bundle_name))
    })
}

pub fn frontmost_app() -> Option<FrontmostApp> {
    autoreleasepool(|_| running_app(&*NSWorkspace::sharedWorkspace().frontmostApplication()?))
}

fn running_app(app: &NSRunningApplication) -> Option<FrontmostApp> {
    let id = app.bundleIdentifier()?.to_string();
    let name = app
        .localizedName()
        .map(|name| name.to_string())
        .unwrap_or_else(|| id.clone());

    Some(FrontmostApp {
        icon_source: bundle_path(app),
        id,
        name,
        platform: Platform::Macos,
    })
}

pub fn cursor_position() -> Option<(i32, i32)> {
    let event = CGEvent::new(None)?;
    let point = CGEvent::location(Some(&event));

    Some((point.x as i32, point.y as i32))
}

/// `point` 处最上面的普通（layer 0）窗口所属的应用，跳过 `skip` 自己的窗口。只读窗口的所属进程、
/// 层级和位置，不需要屏幕录制权限。
pub fn app_at((x, y): (i32, i32), skip: &str) -> Option<FrontmostApp> {
    let (x, y) = (f64::from(x), f64::from(y));
    autoreleasepool(|_| {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID)?;
        // SAFETY: 窗口列表的每一项都是 CFDictionary（CGWindow.h）。
        let windows: &CFArray<CFDictionary> = unsafe { windows.cast_unchecked() };

        // 列表从前往后排。
        (0..windows.len())
            .filter_map(|index| windows.get(index))
            .filter(|info| window_number(info, unsafe { kCGWindowLayer }) == Some(0))
            .filter(|info| {
                window_bounds(info).is_some_and(|frame| {
                    (frame.origin.x..frame.origin.x + frame.size.width).contains(&x)
                        && (frame.origin.y..frame.origin.y + frame.size.height).contains(&y)
                })
            })
            .filter_map(|info| window_number(&info, unsafe { kCGWindowOwnerPID }))
            .filter_map(NSRunningApplication::runningApplicationWithProcessIdentifier)
            .filter_map(|app| running_app(&app))
            .find(|app| !same_app(&app.id, skip))
    })
}

/// activationPolicy 为 Regular 的运行中应用，按 bundle id 去重。
pub fn running_apps() -> Vec<ScannedApp> {
    autoreleasepool(|_| {
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for app in apps.iter() {
            if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
                continue;
            }
            let Some(id) = app.bundleIdentifier().map(|id| id.to_string()) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let name = app
                .localizedName()
                .map(|name| name.to_string())
                .unwrap_or_else(|| id.clone());
            out.push(ScannedApp {
                path: bundle_path(&app),
                id,
                name,
                platform: Platform::Macos,
            });
        }

        out
    })
}

/// 用户手动选择的应用：只接受 `.app` 包，读 Info.plist 与本地化名称。调用方已确认路径存在。
pub fn app_from_path(path: &Path) -> Result<ScannedApp> {
    if path.extension().and_then(|extension| extension.to_str()) != Some("app") {
        return Err(AppError::Clipboard(
            "please choose a macOS app bundle".to_owned(),
        ));
    }

    scan_app_bundle(path)
        .ok_or_else(|| AppError::Clipboard("app bundle metadata is invalid".to_owned()))
}

/// 按 bundle id 找 `.app`：先问 Spotlight，没建索引时回落到几个已知的系统应用路径。
pub fn app_from_id(id: &str) -> Option<ScannedApp> {
    known_app_bundle_paths(id)
        .iter()
        .find_map(|path| scan_app_bundle(path))
}

fn scan_app_bundle(path: &Path) -> Option<ScannedApp> {
    let info_path = path.join("Contents/Info.plist");
    let info = match plist::Value::from_file(&info_path) {
        Ok(value) => value,
        Err(err) => {
            log::debug!(
                "app bundle {} has no readable Info.plist: {err}",
                path.display()
            );
            return None;
        }
    };
    let dict = info.as_dictionary()?;
    let id = dict.get("CFBundleIdentifier")?.as_string()?.to_owned();
    let fallback_name = dict
        .get("CFBundleDisplayName")
        .and_then(|value| value.as_string())
        .or_else(|| dict.get("CFBundleName").and_then(|value| value.as_string()))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&id)
                .to_owned()
        });

    Some(ScannedApp {
        name: localized_bundle_name(path).unwrap_or(fallback_name),
        id,
        path: Some(path.to_path_buf()),
        platform: Platform::Macos,
    })
}

fn bundle_path(app: &NSRunningApplication) -> Option<PathBuf> {
    let path = app.bundleURL()?.path()?;

    Some(PathBuf::from(path.to_string()))
}

/// Finder 展示的本地化名称（`mdls kMDItemDisplayName`），拿不到时返回 `None`。
fn localized_bundle_name(path: &Path) -> Option<String> {
    let output = std::process::Command::new("/usr/bin/mdls")
        .args(["-name", "kMDItemDisplayName", "-raw"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let text = raw.trim().trim_end_matches('\0').trim();
    if text.is_empty() || text == "(null)" {
        return None;
    }
    let name = text.strip_suffix(".app").unwrap_or(text);

    (!name.is_empty()).then(|| name.to_owned())
}

fn known_app_bundle_paths(id: &str) -> Vec<PathBuf> {
    if let Some(path) = path_from_spotlight(id) {
        return vec![path];
    }

    match id {
        "com.apple.keychainaccess" => vec![PathBuf::from(
            "/System/Library/CoreServices/Applications/Keychain Access.app",
        )],
        "com.apple.Passwords" => vec![PathBuf::from("/System/Applications/Passwords.app")],
        _ => Vec::new(),
    }
}

fn path_from_spotlight(id: &str) -> Option<PathBuf> {
    let query = format!("kMDItemCFBundleIdentifier == \"{id}\"");
    let output = std::process::Command::new("/usr/bin/mdfind")
        .arg(query)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .find(|path| path.extension().and_then(|extension| extension.to_str()) == Some("app"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_app_uses_localized_name() {
        let path = PathBuf::from("/System/Applications/Passwords.app");
        if !path.exists() {
            eprintln!("skipped: Passwords.app is not present on this macOS");
            return;
        }

        let localized = localized_bundle_name(&path);

        println!("Passwords localized: {localized:?}");
        assert!(localized.is_some());
    }

    #[test]
    fn keychain_access_can_be_found_by_bundle_id() {
        let Some(app) = app_from_id("com.apple.keychainaccess") else {
            eprintln!("skipped: Keychain Access.app is neither indexed nor at its known path");
            return;
        };
        let path = app.path.expect("Keychain Access has a bundle path");

        let png = kwikpaste_core::clipboard::icon_png(&path, None).expect("an app icon");

        assert_eq!(app.id, "com.apple.keychainaccess");
        assert!(png.len() > 100);
    }

    #[test]
    fn only_app_bundles_can_be_chosen() {
        let err = app_from_path(Path::new("/bin/ls")).unwrap_err();

        assert_eq!(err.to_string(), "please choose a macOS app bundle");
    }
}
