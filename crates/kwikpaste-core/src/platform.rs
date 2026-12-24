//! 只能由平台层实现、core 又要用到的能力。
//!
//! 按 workspace 的分工，直接调用 Win32 / AppKit 的代码放 `kwikpaste-os`：前台应用识别、
//! 运行中应用枚举、应用包元信息读取、提示音播放。core 只定义接口，宿主在启动后用
//! `Core::set_platform_services` 接上实现；没接上时用 [`NoPlatformServices`]，相关功能静默降级。

use std::path::{Path, PathBuf};

use crate::db::models::Platform;
use crate::error::{AppError, Result};
use crate::settings::CopySoundTone;

/// 前台应用或剪贴板来源应用。必须在剪贴板变化回调里**同步**探测，避免延后时来源已经变了。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostApp {
    /// 稳定主键。macOS = bundle id（如 `com.apple.Safari`），Windows = exe 绝对路径。
    pub id: String,
    /// 显示名（macOS localizedName；Windows exe 文件名去扩展名）。
    pub name: String,
    pub platform: Platform,
    /// 抽取应用图标用的路径（macOS `.app` 包 / Windows exe）；拿不到则 `None`。
    pub icon_source: Option<PathBuf>,
}

/// 扫描到的一个应用：运行中应用、用户手动选择的应用包或按 id 查到的应用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedApp {
    pub id: String,
    pub name: String,
    /// 应用包 / exe 路径，用来抽图标。
    pub path: Option<PathBuf>,
    pub platform: Platform,
}

/// 平台层提供给 core 的能力。方法可能在任意线程上调用，实现必须线程安全；
/// 应用来源与剪贴板所有者在监听线程同步探测；其它查询可能较慢，core 放到阻塞线程池里调用。
/// [`PlatformServices::play_copy_sound`] 不阻塞调用方。
pub trait PlatformServices: Send + Sync + 'static {
    /// 当前前台应用；失败、没有前台应用或拿不到稳定 id 时返回 `None`。
    /// 1.x 实现：macOS `NSWorkspace.frontmostApplication`（无 bundle id 的进程返回 `None`），
    /// Windows `GetForegroundWindow` + `QueryFullProcessImageNameW`。
    fn frontmost_app(&self) -> Option<FrontmostApp>;

    /// 剪贴板来源应用；Windows 优先使用本次采样的所有者路径，其它平台沿用前台应用。
    fn clipboard_source_app(&self, _owner: Option<&Path>) -> Option<FrontmostApp> {
        self.frontmost_app()
    }

    /// 剪贴板当前所有者进程的 exe（Windows `GetClipboardOwner`）；macOS 没有这个概念，返回 `None`。
    fn clipboard_owner(&self) -> Option<PathBuf> {
        None
    }

    /// 光标位置（Windows 为物理像素，macOS 为左上角原点的全局坐标），供 [`Self::app_at`] 使用。
    fn cursor_position(&self) -> Option<(i32, i32)> {
        None
    }

    /// `point` 处最上面的应用窗口属于哪个应用，跳过 `skip` 这个应用自己的窗口；没有窗口或认不出时返回 `None`。
    fn app_at(&self, _point: (i32, i32), _skip: &str) -> Option<FrontmostApp> {
        None
    }

    /// 有没有文件名为 `exe_name` 的进程在运行（Windows 进程快照）；macOS 不检测，返回 `false`。
    fn process_running(&self, _exe_name: &str) -> bool {
        false
    }

    /// 当前运行中的用户应用，按 id 去重。1.x 实现：macOS 取 activationPolicy 为 Regular 的
    /// `runningApplications`；Windows 枚举可见且有标题的顶层窗口所属进程的 exe（规范化路径）。
    fn running_apps(&self) -> Vec<ScannedApp>;

    /// 用户手动选择的应用。macOS 只接受 `.app` 包（读 Info.plist 与本地化名称），
    /// Windows 只接受 `.exe`（规范化路径）。路径不合法时返回用户可读错误。
    fn app_from_path(&self, path: &Path) -> Result<ScannedApp>;

    /// 按应用 id 查应用（macOS 用 Spotlight 按 bundle id 找 `.app`；Windows 没有对应能力返回 `None`）。
    /// 用于把默认忽略的应用（钥匙串访问、密码）补成完整记录。
    fn app_from_id(&self, id: &str) -> Option<ScannedApp>;

    /// 异步播放一次复制提示音，不阻塞调用方；音量为 0 时静音，超过 100 时夹到 100。
    fn play_copy_sound(&self, tone: CopySoundTone, volume_percent: u8);
}

/// 没接平台层时的默认实现：识别不到前台应用、没有运行中应用、不播放提示音。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoPlatformServices;

impl PlatformServices for NoPlatformServices {
    fn frontmost_app(&self) -> Option<FrontmostApp> {
        None
    }

    fn running_apps(&self) -> Vec<ScannedApp> {
        Vec::new()
    }

    fn app_from_path(&self, _path: &Path) -> Result<ScannedApp> {
        Err(AppError::Clipboard(
            "app lookup is not available on this platform".to_owned(),
        ))
    }

    fn app_from_id(&self, _id: &str) -> Option<ScannedApp> {
        None
    }

    fn play_copy_sound(&self, _tone: CopySoundTone, _volume_percent: u8) {}
}
