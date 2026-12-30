//! 开机自启，与 1.x（`src-tauri/src/autostart`）相同：`auto-launch` crate，启动项名由调用方给
//! （正式版 `KwikPaste`，便携版 `KwikPaste Portable`），参数固定 `--auto-launch`。
//!
//! - Windows：`HKCU\…\Run` 的值 `"<exe>" --auto-launch`，同时把任务管理器的
//!   `StartupApproved\Run` 标成启用。HKLM 里有同名值（老版本或管理员装的）时先尝试删掉；删不掉
//!   （标准用户）就保留它作为唯一的启动项，不再写 HKCU。关闭时只在 HKLM 真有这个值时才去删，
//!   标准用户关闭自启不会因为没有 HKLM 写权限而报错（1.x 会）。
//! - macOS：`~/Library/LaunchAgents/<name>.plist`（`auto-launch` 的 LaunchAgent 模式）。
//!
//! 开发版、自测必须传和正式版不同的名字（由 identifier 派生），否则会改掉本机已安装应用的启动项。

use std::io;
use std::path::Path;

use auto_launch::{AutoLaunch, AutoLaunchBuilder};

/// 自启及静默更新重启的参数：首实例隐藏进托盘，第二实例不唤起窗口。
pub const AUTO_LAUNCH_ARG: &str = "--auto-launch";

/// 一个启动项。
pub struct Autostart {
    inner: AutoLaunch,
    name: String,
}

impl Autostart {
    /// `name` 是启动项名（注册表值名 / plist 名），`exe` 是要启动的可执行文件。
    pub fn new(name: &str, exe: &Path) -> io::Result<Self> {
        let exe = exe.to_string_lossy();
        #[cfg(target_os = "windows")]
        let app_path = crate::win::args::quote_arg(&exe);
        #[cfg(target_os = "macos")]
        let app_path = exe.into_owned();

        let mut builder = AutoLaunchBuilder::new();
        builder
            .set_app_name(name)
            .set_app_path(&app_path)
            .set_args(&[AUTO_LAUNCH_ARG]);
        #[cfg(target_os = "windows")]
        builder.set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser);
        // 默认情况下快贴一退出，launchd 会把同组的子进程一起结束：更新后负责重新打开的脚本、卸载时
        // 删数据的进程都等不到自己动手。
        #[cfg(target_os = "macos")]
        builder.set_agent_extra_config("<key>AbandonProcessGroup</key>\n  <true/>");
        let inner = builder.build().map_err(io::Error::other)?;

        Ok(Self {
            inner,
            name: name.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// 系统里是否注册了这个启动项（并且没在任务管理器里被禁用）。
    pub fn is_enabled(&self) -> io::Result<bool> {
        self.inner.is_enabled().map_err(io::Error::other)
    }

    /// 打开或关闭。
    pub fn set_enabled(&self, enabled: bool) -> io::Result<()> {
        #[cfg(target_os = "windows")]
        {
            if enabled {
                if crate::win::autostart::keep_system_entry(&self.name)? {
                    return Ok(());
                }
                return self.inner.enable().map_err(io::Error::other);
            }
            crate::win::autostart::remove_entries(&self.name)
        }
        #[cfg(target_os = "macos")]
        {
            if enabled {
                self.inner.enable().map_err(io::Error::other)
            } else {
                self.inner.disable().map_err(io::Error::other)
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;
    use std::time::Duration;
    use std::{fs, thread};

    use super::*;

    #[test]
    fn a_child_outlives_the_app_started_at_login() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, marker) = (dir.path().join("app"), dir.path().join("done"));
        let script = format!("#!/bin/sh\n(sleep 1; touch '{}') &\n", marker.display());
        fs::write(&exe, script).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let name = format!("kwikpaste-test-{}", std::process::id());
        let entry = Autostart::new(&name, &exe).unwrap();
        entry.set_enabled(true).unwrap();
        let plist = Path::new(&std::env::var("HOME").unwrap())
            .join(format!("Library/LaunchAgents/{name}.plist"));
        let launchctl = |action: &str| {
            let output = Command::new("launchctl").arg(action).arg(&plist).output();
            println!("launchctl {action}: {output:?}");
        };

        launchctl("load");
        thread::sleep(Duration::from_secs(4));
        launchctl("unload");
        entry.set_enabled(false).unwrap();

        assert!(marker.exists());
    }
}
