//! 引擎的卸载（确认框在外壳里）。`update` 时保留快捷方式、开机自启、计划任务和数据：
//! 旧 NSIS 安装包「安装前卸载旧版」会带 `/UPDATE` 调用。

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::manifest::{Identity, UNINSTALLER};
use crate::registry::{Registry, Scope};
use crate::{process, shortcut};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub delete_data: bool,
    pub update: bool,
    /// 静默卸载：不弹 UAC。
    pub silent: bool,
}

/// 这个目录是装在哪个范围下的；对不上时按仅我处理。
pub fn scope_of(identity: &Identity, registry: &dyn Registry, dir: &Path) -> Scope {
    [Scope::AllUsers, Scope::CurrentUser]
        .into_iter()
        .find(|scope| {
            registry
                .get_string(*scope, &identity.install_key(), "")
                .is_some_and(|recorded| {
                    process::same_path(Path::new(recorded.trim().trim_matches('"')), dir)
                })
        })
        .unwrap_or(Scope::CurrentUser)
}

pub fn uninstall(
    identity: &Identity,
    dir: &Path,
    scope: Scope,
    options: Options,
    registry: &dyn Registry,
) -> anyhow::Result<()> {
    log::info!(
        "uninstalling {} from {dir:?} ({scope:?}), {options:?}",
        identity.product_name
    );
    let exe = dir.join(identity.exe_name());
    process::quit_running(&exe, true)?;
    match fs::remove_file(&exe) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(anyhow::Error::from(error).context(format!("failed to delete {exe:?}")));
        }
        _ => {}
    }
    let _ = fs::remove_dir_all(dir.join("local-extensions"));
    // 就地运行（`_?=`）时删不掉正在运行的自己，调用它的旧安装包随后会覆盖它。
    let _ = fs::remove_file(dir.join(UNINSTALLER));
    let _ = fs::remove_dir(dir);

    if !options.update {
        let link_name = format!("{}.lnk", identity.product_name);
        for folder in [shortcut::start_menu(scope), shortcut::desktop(scope)]
            .into_iter()
            .flatten()
        {
            let link = folder.join(&link_name);
            if shortcut::target(&link).is_some_and(|target| process::same_path(&target, &exe)) {
                let _ = fs::remove_file(&link);
            }
        }
        registry.delete_value(Scope::CurrentUser, RUN_KEY, &identity.product_name)?;
    }

    if let Some(association) = &identity.file_association {
        let ext_key = format!(r"Software\Classes\.{}", association.ext);
        registry.delete_value(scope, &ext_key, &format!("{}_backup", association.class))?;
        if registry.get_string(scope, &ext_key, "").as_deref() == Some(association.class.as_str()) {
            registry.delete_value(scope, &ext_key, "")?;
        }
        registry.delete_key_if_empty(scope, &ext_key)?;
        registry.delete_tree(scope, &format!(r"Software\Classes\{}", association.class))?;
        shortcut::notify_association_changed();
    }
    registry.delete_tree(scope, &identity.uninstall_key())?;
    registry.delete_value(scope, &identity.install_key(), "")?;
    if options.delete_data && !options.update {
        // NSIS 在这里记过安装语言（`Installer Language`）。
        registry.delete_tree(Scope::CurrentUser, &identity.install_key())?;
        registry.delete_key_if_empty(Scope::CurrentUser, &identity.publisher_key())?;
    }
    registry.delete_key_if_empty(scope, &identity.install_key())?;
    registry.delete_key_if_empty(scope, &identity.publisher_key())?;
    // 放在最后：等 UAC 时别的都已删完，用户拒绝也不算卸载失败。
    if !options.update
        && let Err(error) = process::delete_task(&identity.admin_task(), !options.silent)
    {
        log::warn!("{error:#}");
    }
    log::info!("uninstalled");

    if options.delete_data && !options.update {
        delete_data(identity);
    }
    Ok(())
}

/// 删数据：`%LOCALAPPDATA%\<id>`、1.x 留下的 `%APPDATA%\<id>`，以及 `storage.json` 指向的
/// 自定义数据目录（只删 `<父目录>\KwikPasteData\<env>` 这一层）。删完不再写日志，免得把日志目录建回来。
fn delete_data(identity: &Identity) {
    let Some(local) =
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join(&identity.identifier))
    else {
        return;
    };
    if let Ok(envs) = fs::read_dir(&local) {
        for env in envs.flatten() {
            if let Some(custom) = custom_data_dir(&env.path().join("storage.json")) {
                log::info!("deleting the custom data directory {custom:?}");
                let _ = fs::remove_dir_all(&custom);
                if let Some(parent) = custom.parent() {
                    let _ = fs::remove_dir(parent);
                }
            }
        }
    }
    log::info!("deleting {local:?}");
    let _ = fs::remove_dir_all(&local);
    if let Some(roaming) = std::env::var_os("APPDATA") {
        let _ = fs::remove_dir_all(PathBuf::from(roaming).join(&identity.identifier));
    }
}

/// `storage.json` 里的 `dataDir`，必须是 `…\KwikPasteData\<env>` 的形状，否则不碰。
fn custom_data_dir(storage: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(storage).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let dir = PathBuf::from(value.get("dataDir")?.as_str()?);
    let env = value.get("environment")?.as_str()?;
    let mut components = dir.components().rev();
    let shaped = matches!(components.next(), Some(Component::Normal(last)) if last == env)
        && matches!(components.next(), Some(Component::Normal(parent)) if parent == "KwikPasteData");
    (shaped && dir.is_absolute()).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_deletes_shaped_custom_data_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage.json");
        let write = |data_dir: &str| {
            let json = serde_json::json!({
                "version": 1,
                "environment": "prod",
                "dataDir": data_dir,
                "updatedAt": "2026-12-17T00:00:00Z",
            });
            fs::write(&storage, json.to_string()).unwrap();
        };

        write(r"D:\Data\KwikPasteData\prod");
        assert_eq!(
            custom_data_dir(&storage),
            Some(PathBuf::from(r"D:\Data\KwikPasteData\prod"))
        );
        write(r"D:\Data");
        assert_eq!(custom_data_dir(&storage), None);
        write(r"D:\KwikPasteData\dev");
        assert_eq!(custom_data_dir(&storage), None);
        write(r"KwikPasteData\prod");
        assert_eq!(custom_data_dir(&storage), None);
    }
}
