//! KwikPaste 的 Windows 安装器（设计稿 `rewrite-plan/installer.md`）。
//!
//! - 安装包 = 外壳 `kwikpaste-setup.exe` + xz 安装数据（清单 + 文件），见 [`payload`]。
//! - 外壳解压到临时目录后：`/S` 直接调用引擎安装；交互或 `/P` 运行临时目录里的
//!   `KwikPaste.exe --setup`，由主程序画界面、调用同一个引擎。
//! - `uninstall.exe` 是外壳本体加只有清单的数据，确认框和卸载逻辑都在外壳里。
//!
//! 安装身份（注册表、目录、快捷方式、文件关联）与原来 Tauri CLI 的 NSIS 模板逐项一致，
//! 命令行认 NSIS 的 `/S /P /R /UPDATE /ARGS /NS /D=`：已发布的更新器靠这些识别安装版、拉起安装包。

pub mod cli;
pub mod detect;
pub mod manifest;
pub mod payload;
pub mod plan;
pub mod registry;

#[cfg(target_os = "windows")]
pub mod install;
#[cfg(target_os = "windows")]
pub mod logger;
#[cfg(target_os = "windows")]
pub mod process;
#[cfg(target_os = "windows")]
mod shortcut;
#[cfg(target_os = "windows")]
pub mod uninstall;

/// 退出码：用户取消（含拒绝 UAC），与 MSI 的 `ERROR_INSTALL_USEREXIT` 相同。
pub const EXIT_CANCELLED: i32 = 1602;
/// 退出码：系统版本过低（`ERROR_OLD_WIN_VERSION`），与原 NSIS 钩子相同。
pub const EXIT_OLD_WINDOWS: i32 = 1150;
/// 退出码：安装界面要求提权（`ERROR_ELEVATION_REQUIRED`），计划已写进解压目录的 `plan.json`。
pub const EXIT_ELEVATION_REQUIRED: i32 = 740;
/// 退出码：其他失败。
pub const EXIT_FAILED: i32 = 1;

/// 快贴还在运行、结束不了。界面和外壳据此显示「从托盘退出后再试」。
#[derive(Debug)]
pub struct StillRunning;

impl std::fmt::Display for StillRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KwikPaste is still running")
    }
}

impl std::error::Error for StillRunning {}

/// 用户取消了 UAC。
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the elevation prompt was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// 系统界面语言是不是中文（任何 zh-* 都算），决定外壳对话框和安装界面的语言。
#[cfg(target_os = "windows")]
pub fn system_is_chinese() -> bool {
    // SAFETY: 无参数、只读当前用户的界面语言。
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    language & 0x3ff == 0x04
}
