//! macOS 的「卸载快贴」：把应用移到废纸篓、关掉登录时启动、退出，可以同时删除本机数据。
//! Windows 由 `uninstall.exe` 卸载（见 kwikpaste-setup）。
//!
//! 数据等本进程退出后再删，不然退出前的落盘又会写回来：先拉起另一个自己等着，应用移走了才退出。

use std::process::Command;

use anyhow::Context as _;
use gpui::App;
use kwikpaste_core::CorePaths;
use kwikpaste_os::mac::install;

const DELETE_DATA_AFTER: &str = "--delete-data-after";

/// 等指定的进程退出后删除数据。在日志、单实例之前分流，免得把数据目录又建回来。
pub fn delete_data_if_requested() -> bool {
    let mut args = kwikpaste_os::args().skip(1);
    if args.next().as_deref() != Some(DELETE_DATA_AFTER) {
        return false;
    }
    if let Some(pid) = args.next().and_then(|value| value.parse().ok()) {
        crate::health::wait_for_process(pid);
        let identity = crate::identity::current();
        if let Ok(paths) = CorePaths::for_native(identity.identifier, identity.env) {
            paths.delete_all_data();
        }
    }
    true
}

/// 移到废纸篓失败时什么都不改，返回原因。
pub fn uninstall(delete_data: bool, cx: &mut App) -> anyhow::Result<()> {
    let bundle = install::running_bundle().context("KwikPaste is not running from an app")?;
    let mut helper = delete_data
        .then(|| {
            Command::new(std::env::current_exe()?)
                .arg(DELETE_DATA_AFTER)
                .arg(std::process::id().to_string())
                .spawn()
        })
        .transpose()?;
    if let Err(err) = install::move_to_trash(&bundle) {
        if let Some(helper) = &mut helper {
            let _ = helper.kill();
            let _ = helper.wait();
        }
        return Err(err.into());
    }
    log::info!("uninstalled {bundle:?}, delete data: {delete_data}");
    super::autostart::turn_off();
    cx.quit();
    Ok(())
}
