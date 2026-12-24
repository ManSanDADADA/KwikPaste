//! Windows 的应用识别（1.x `clipboard/source.rs` 与 `apps_registry.rs` 的 `mod windows`）。
//! 应用 id 是 exe 绝对路径，显示名是 exe 文件名去扩展名。

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};

use kwikpaste_core::app_ids::same_app;
use kwikpaste_core::db::models::Platform;
use kwikpaste_core::platform::{FrontmostApp, ScannedApp};
use kwikpaste_core::{AppError, Result};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PWSTR, w};

/// 当前前台窗口所属进程的 exe。在剪贴板变化回调里同步调用；拿不到时返回 `None`。
///
/// 不过滤自身：自身写回由 core 的写回守卫按内容判定，与 macOS 一致。
pub fn frontmost_app() -> Option<FrontmostApp> {
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    let path = process_image_name(window_process(window)?)?;
    Some(app_from_process_path(String::from_utf16_lossy(&path)))
}

/// 使用已采样的剪贴板所有者，拿不到时才查询前台窗口。
pub fn clipboard_source_app(owner: Option<&Path>) -> Option<FrontmostApp> {
    owner
        .map(|path| app_from_process_path(path.to_string_lossy().into_owned()))
        .or_else(frontmost_app)
}

/// 前台与剪贴板所有者共用同一套 id、名称和图标路径规则。
fn app_from_process_path(id: String) -> FrontmostApp {
    // 与 1.x 一致：前台应用的 id 用系统给的原样路径，不做规范化。
    let name = Path::new(&id)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(&id)
        .to_owned();

    FrontmostApp {
        icon_source: Some(PathBuf::from(&id)),
        id,
        name,
        platform: Platform::Windows,
    }
}

/// 剪贴板当前所有者窗口所属进程的 exe；剪贴板没有所有者或查不到时返回 `None`。
pub fn clipboard_owner() -> Option<PathBuf> {
    let window = unsafe { GetClipboardOwner() }.ok()?;
    let path = process_image_name(window_process(window)?)?;
    Some(PathBuf::from(OsString::from_wide(&path)))
}

pub fn cursor_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&raw mut point) }.ok()?;

    Some((point.x, point.y))
}

/// `point`（物理像素）处最上面的应用窗口所属的应用，跳过 `skip` 自己的窗口（截图工具的覆盖层可能还没关）。
pub fn app_at(point: (i32, i32), skip: &str) -> Option<FrontmostApp> {
    let mut windows = Vec::<HWND>::new();
    // 按 Z 序从上到下。
    let _ = unsafe { EnumWindows(Some(collect_window), LPARAM(&raw mut windows as isize)) };

    windows
        .into_iter()
        .filter(|window| is_app_window_at(*window, point))
        .map(|window| {
            let path = process_image_name(window_process(content_window(window))?)?;
            Some(String::from_utf16_lossy(&path))
        })
        .find(|id| !id.as_deref().is_some_and(|id| same_app(id, skip)))
        .flatten()
        .map(app_from_process_path)
}

/// 用户看得见、点得到的普通窗口，并且盖住 `point`；浮动工具条、点击穿透的全屏浮层不算。
fn is_app_window_at(window: HWND, (x, y): (i32, i32)) -> bool {
    let ex_style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
    let shown = unsafe {
        IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
            && GetWindowTextLengthW(window) > 0
    };
    if !shown
        || ex_style & (WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0) != 0
        || super::is_cloaked(window)
    {
        return false;
    }

    let mut frame = RECT::default();
    let read = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
    };
    read.is_ok() && (frame.left..frame.right).contains(&x) && (frame.top..frame.bottom).contains(&y)
}

/// 商店应用的外框窗口属于 ApplicationFrameHost，里面的 CoreWindow 才属于应用自己。
fn content_window(window: HWND) -> HWND {
    unsafe { FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None) }
        .unwrap_or(window)
}

unsafe extern "system" fn collect_window(window: HWND, lparam: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    windows.push(window);

    true.into()
}

/// 有没有文件名为 `exe_name`（不区分大小写）的进程在运行；只读进程快照，不打开任何进程。
pub fn process_running(exe_name: &str) -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = false;
    let mut next = unsafe { Process32FirstW(snapshot, &raw mut entry) }.is_ok();
    while next {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(exe_name) {
            found = true;
            break;
        }
        next = unsafe { Process32NextW(snapshot, &raw mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

/// 可见且有标题的顶层窗口所属进程的 exe，按规范化后的路径去重。
pub fn running_apps() -> Vec<ScannedApp> {
    let mut paths = Vec::<PathBuf>::new();
    let result = unsafe { EnumWindows(Some(collect_window_exe), LPARAM(&raw mut paths as isize)) };
    if let Err(err) = result {
        log::debug!("enumerating windows for running apps stopped early: {err}");
    }

    let mut seen = HashSet::new();
    paths
        .into_iter()
        .map(normalize_exe_path)
        .filter_map(|path| {
            let id = path.to_string_lossy().into_owned();
            seen.insert(id.clone()).then(|| ScannedApp {
                id,
                name: exe_display_name(&path),
                path: Some(path),
                platform: Platform::Windows,
            })
        })
        .collect()
}

/// 进程 `pid` 有没有真正显示在屏幕上的带标题窗口：先藏着画首帧的（被 DWM 隐藏）不算。
pub fn window_on_screen(pid: u32) -> bool {
    struct Search {
        pid: u32,
        found: bool,
    }

    unsafe extern "system" fn visit(window: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        search.found = window_process(window) == Some(search.pid)
            && unsafe { IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 }
            && !super::is_cloaked(window);
        (!search.found).into()
    }

    let mut search = Search { pid, found: false };
    // 找到就停，这时枚举会返回错误。
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}

/// 用户手动选择的应用：只接受 `.exe`，id 用规范化路径。调用方已确认路径存在。
pub fn app_from_path(path: &Path) -> Result<ScannedApp> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if extension.as_deref() != Some("exe") {
        return Err(AppError::Clipboard(
            "please choose a Windows executable".to_owned(),
        ));
    }

    let normalized = path
        .canonicalize()
        .map(normalize_verbatim_path)
        .map_err(|_| AppError::Clipboard("app path cannot be resolved".to_owned()))?;
    Ok(ScannedApp {
        id: normalized.to_string_lossy().into_owned(),
        name: exe_display_name(&normalized),
        path: Some(normalized),
        platform: Platform::Windows,
    })
}

/// 进程 exe 的两种 id 写法：系统给的原样路径（剪贴板来源记录沿用 1.x 用它）和规范化路径（运行中
/// 应用、手动选择用它）。应用列表里两种都可能出现，匹配时两种都要比。
pub fn process_app_ids(pid: u32) -> Option<[String; 2]> {
    let raw = PathBuf::from(OsString::from_wide(&process_image_name(pid)?));
    let normalized = normalize_exe_path(raw.clone());

    Some([
        raw.to_string_lossy().into_owned(),
        normalized.to_string_lossy().into_owned(),
    ])
}

/// Windows 没有按 id 找应用的能力。
pub fn app_from_id(_id: &str) -> Option<ScannedApp> {
    None
}

unsafe extern "system" fn collect_window_exe(window: HWND, lparam: LPARAM) -> BOOL {
    let titled = unsafe { IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 };
    if !titled {
        return true.into();
    }
    if let Some(path) = window_process(window).and_then(process_image_name) {
        let paths = unsafe { &mut *(lparam.0 as *mut Vec<PathBuf>) };
        paths.push(PathBuf::from(OsString::from_wide(&path)));
    }

    true.into()
}

fn window_process(window: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };

    (pid != 0).then_some(pid)
}

/// 进程 exe 的完整路径（UTF-16）。`PROCESS_QUERY_LIMITED_INFORMATION` 不需要管理员权限。
fn process_image_name(pid: u32) -> Option<Vec<u16>> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    let queried = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut size,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    if queried.is_err() || size == 0 {
        return None;
    }

    Some(buffer[..size as usize].to_vec())
}

fn normalize_exe_path(path: PathBuf) -> PathBuf {
    path.canonicalize()
        .map(normalize_verbatim_path)
        .unwrap_or(path)
}

/// 把 `canonicalize` 给出的 verbatim 路径（`\\?\` 前缀）还原成 Shell 图标 API 接受的形式。
fn normalize_verbatim_path(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }

    path
}

fn exe_display_name(path: &Path) -> String {
    match path.file_stem().and_then(|stem| stem.to_str()) {
        Some(name) => name.to_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_owner_uses_the_same_raw_id_as_the_foreground_process() {
        let path = r"C:\Program Files\所有者\Owner App.exe";
        let source = clipboard_source_app(Some(Path::new(path))).expect("owner app");

        assert_eq!(source, app_from_process_path(path.to_owned()));
        assert_eq!(source.id, path);
        assert_eq!(source.name, "Owner App");
        assert_eq!(source.icon_source.as_deref(), Some(Path::new(path)));
    }

    #[test]
    fn verbatim_prefixes_are_stripped() {
        assert_eq!(
            normalize_verbatim_path(PathBuf::from(r"\\?\C:\Tools\app.exe")),
            PathBuf::from(r"C:\Tools\app.exe")
        );
        assert_eq!(
            normalize_verbatim_path(PathBuf::from(r"\\?\UNC\server\share\app.exe")),
            PathBuf::from(r"\\server\share\app.exe")
        );
        assert_eq!(
            normalize_verbatim_path(PathBuf::from(r"C:\Tools\app.exe")),
            PathBuf::from(r"C:\Tools\app.exe")
        );
    }

    #[test]
    fn an_exe_is_named_after_its_file_stem() {
        assert_eq!(
            exe_display_name(Path::new(r"C:\Program Files\Foo\Foo Bar.exe")),
            "Foo Bar"
        );
    }

    #[test]
    fn only_executables_can_be_chosen() {
        let not_exe = std::env::temp_dir();

        let err = app_from_path(&not_exe).unwrap_err();

        assert_eq!(err.to_string(), "please choose a Windows executable");
    }

    #[test]
    fn a_chosen_executable_gets_its_canonical_path_as_id() {
        let exe = std::env::current_exe().expect("test exe path");

        let app = app_from_path(&exe).expect("the test exe is an app");

        assert!(!app.id.starts_with(r"\\?\"), "{}", app.id);
        assert_eq!(app.path.as_deref(), Some(Path::new(&app.id)));
        assert_eq!(app.name, exe.file_stem().unwrap().to_string_lossy());
        assert_eq!(app.platform, Platform::Windows);
    }

    #[test]
    fn running_apps_are_unique_exe_paths() {
        let apps = running_apps();

        let mut ids = HashSet::new();
        for app in &apps {
            assert!(ids.insert(app.id.as_str()), "duplicate {}", app.id);
            assert!(!app.id.starts_with(r"\\?\"), "{}", app.id);
        }
    }

    #[test]
    fn this_process_image_name_is_its_exe() {
        let path = process_image_name(std::process::id()).expect("own image name");

        let own = std::env::current_exe().expect("test exe path");
        assert_eq!(
            PathBuf::from(OsString::from_wide(&path))
                .canonicalize()
                .ok(),
            own.canonicalize().ok()
        );
    }
}
