//! 安装计划（装到哪、装给谁、建哪些快捷方式），以及要写的注册表值清单。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cli::Options;
use crate::detect::Installed;
use crate::manifest::{Identity, UNINSTALLER};
use crate::registry::{Scope, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub dir: PathBuf,
    pub scope: Scope,
    pub start_menu_shortcut: bool,
    pub desktop_shortcut: bool,
}

impl Plan {
    /// `/S`、`/P` 用：已有安装沿用原目录和范围，否则按命令行或默认值。
    /// 全新安装建开始菜单和桌面快捷方式，`/UPDATE`、`/NS` 不建（同 NSIS）。
    pub fn unattended(
        identity: &Identity,
        options: &Options,
        installed: Option<&Installed>,
    ) -> Self {
        let scope = installed
            .map(|installed| installed.scope)
            .or(options.scope)
            .unwrap_or(Scope::CurrentUser);
        let dir = installed
            .map(|installed| installed.dir.clone())
            .or_else(|| options.dir.clone())
            .unwrap_or_else(|| default_dir(identity, scope));
        let shortcuts = !options.update && !options.no_shortcuts;
        Self {
            dir,
            scope,
            start_menu_shortcut: shortcuts,
            desktop_shortcut: shortcuts,
        }
    }

    /// 界面里「更新 / 重新安装」用：沿用原目录和范围，补上开始菜单快捷方式，桌面快捷方式不动。
    pub fn reinstall(installed: &Installed) -> Self {
        Self {
            dir: installed.dir.clone(),
            scope: installed.scope,
            start_menu_shortcut: true,
            desktop_shortcut: false,
        }
    }

    pub fn exe(&self, identity: &Identity) -> PathBuf {
        self.dir.join(identity.exe_name())
    }
}

/// 默认安装目录：仅我 `%LOCALAPPDATA%\Programs\<产品名>`，所有用户 `%ProgramFiles%\<产品名>`
/// （同 NSIS 的 MultiUser.nsh）。
pub fn default_dir(identity: &Identity, scope: Scope) -> PathBuf {
    let base = match scope {
        Scope::CurrentUser => {
            std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs"))
        }
        Scope::AllUsers => std::env::var_os("ProgramW6432")
            .or_else(|| std::env::var_os("ProgramFiles"))
            .map(PathBuf::from),
    };
    base.unwrap_or_default().join(&identity.product_name)
}

/// 一条注册表写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub value: Value,
}

fn entry(key: &str, name: &str, value: Value) -> Entry {
    Entry {
        key: key.to_owned(),
        name: name.to_owned(),
        value,
    }
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// 要写的注册表值，与原 NSIS 模板逐项一致；两处不同：打开命令给 exe 路径加了引号，
/// 不再写 `<类名>_backup`。写在 `scope` 对应的 HKCU / HKLM 下。
pub fn registry_entries(
    identity: &Identity,
    version: &str,
    dir: &Path,
    scope: Scope,
    estimated_kb: u32,
) -> Vec<Entry> {
    let exe = dir.join(identity.exe_name());
    let exe = exe.display();
    let dir_text = dir.display();
    let uninstall = identity.uninstall_key();
    let uninstall = uninstall.as_str();

    let mut entries = vec![
        entry(&identity.install_key(), "", text(dir_text.to_string())),
        entry(uninstall, scope.marker(), text("1")),
        entry(uninstall, "MainBinaryName", text(identity.exe_name())),
        entry(uninstall, "DisplayName", text(&identity.product_name)),
        entry(uninstall, "DisplayIcon", text(format!("\"{exe}\""))),
        entry(uninstall, "DisplayVersion", text(version)),
        entry(uninstall, "Publisher", text(&identity.publisher)),
        entry(
            uninstall,
            "InstallLocation",
            text(format!("\"{dir_text}\"")),
        ),
        entry(
            uninstall,
            "UninstallString",
            text(format!("\"{}\"", dir.join(UNINSTALLER).display())),
        ),
        entry(uninstall, "NoModify", Value::Dword(1)),
        entry(uninstall, "NoRepair", Value::Dword(1)),
        entry(uninstall, "EstimatedSize", Value::Dword(estimated_kb)),
    ];
    if !identity.homepage.is_empty() {
        for name in ["URLInfoAbout", "URLUpdateInfo", "HelpLink"] {
            entries.push(entry(uninstall, name, text(&identity.homepage)));
        }
    }
    if let Some(association) = &identity.file_association {
        let class = format!(r"Software\Classes\{}", association.class);
        entries.extend([
            entry(
                &format!(r"Software\Classes\.{}", association.ext),
                "",
                text(&association.class),
            ),
            entry(&class, "", text(&association.description)),
            entry(
                &format!(r"{class}\DefaultIcon"),
                "",
                text(format!("{exe},0")),
            ),
            entry(&format!(r"{class}\shell"), "", text("open")),
            entry(
                &format!(r"{class}\shell\open"),
                "",
                text(format!("Open with {}", identity.product_name)),
            ),
            entry(
                &format!(r"{class}\shell\open\command"),
                "",
                text(format!("\"{exe}\" \"%1\"")),
            ),
        ]);
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(entries: &'a [Entry], key: &str, name: &str) -> &'a Value {
        &entries
            .iter()
            .find(|entry| entry.key == key && entry.name == name)
            .unwrap_or_else(|| panic!("missing {key}\\{name}"))
            .value
    }

    #[test]
    fn entries_match_the_nsis_template() {
        let identity = Identity::production();
        let dir = Path::new(r"C:\Users\me\AppData\Local\KwikPaste");
        let entries = registry_entries(&identity, "2.2.0", dir, Scope::CurrentUser, 20_480);
        let uninstall = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\KwikPaste";

        let expected = [
            (
                r"Software\fastthree\KwikPaste",
                "",
                text(r"C:\Users\me\AppData\Local\KwikPaste"),
            ),
            (uninstall, "CurrentUser", text("1")),
            (uninstall, "MainBinaryName", text("KwikPaste.exe")),
            (uninstall, "DisplayName", text("KwikPaste")),
            (
                uninstall,
                "DisplayIcon",
                text(r#""C:\Users\me\AppData\Local\KwikPaste\KwikPaste.exe""#),
            ),
            (uninstall, "DisplayVersion", text("2.2.0")),
            (uninstall, "Publisher", text("fastthree")),
            (
                uninstall,
                "InstallLocation",
                text(r#""C:\Users\me\AppData\Local\KwikPaste""#),
            ),
            (
                uninstall,
                "UninstallString",
                text(r#""C:\Users\me\AppData\Local\KwikPaste\uninstall.exe""#),
            ),
            (uninstall, "NoModify", Value::Dword(1)),
            (uninstall, "NoRepair", Value::Dword(1)),
            (uninstall, "EstimatedSize", Value::Dword(20_480)),
            (
                uninstall,
                "URLInfoAbout",
                text("https://paste.fastthree.com"),
            ),
            (
                uninstall,
                "URLUpdateInfo",
                text("https://paste.fastthree.com"),
            ),
            (uninstall, "HelpLink", text("https://paste.fastthree.com")),
            (r"Software\Classes\.kwikpastebak", "", text("快贴备份")),
            (r"Software\Classes\快贴备份", "", text("快贴历史备份")),
            (
                r"Software\Classes\快贴备份\DefaultIcon",
                "",
                text(r"C:\Users\me\AppData\Local\KwikPaste\KwikPaste.exe,0"),
            ),
            (r"Software\Classes\快贴备份\shell", "", text("open")),
            (
                r"Software\Classes\快贴备份\shell\open",
                "",
                text("Open with KwikPaste"),
            ),
            (
                r"Software\Classes\快贴备份\shell\open\command",
                "",
                text(r#""C:\Users\me\AppData\Local\KwikPaste\KwikPaste.exe" "%1""#),
            ),
        ];
        assert_eq!(entries.len(), expected.len());
        for (key, name, value) in expected {
            assert_eq!(find(&entries, key, name), &value, "{key}\\{name}");
        }

        let machine = registry_entries(&identity, "2.2.0", dir, Scope::AllUsers, 1);
        assert_eq!(find(&machine, uninstall, "AllUsers"), &text("1"));
    }

    #[test]
    fn unattended_plans_follow_nsis() {
        let identity = Identity::test();
        let installed = Installed {
            scope: Scope::AllUsers,
            dir: PathBuf::from(r"D:\Apps\Kwik"),
            version: Some("2.1.0".to_owned()),
        };
        let update = crate::cli::parse("/S /R /UPDATE /ARGS --auto-launch");
        let plan = Plan::unattended(&identity, &update, Some(&installed));
        assert_eq!(plan.dir, installed.dir);
        assert_eq!(plan.scope, Scope::AllUsers);
        assert!(!plan.start_menu_shortcut && !plan.desktop_shortcut);

        let fresh = crate::cli::parse("/S /D=E:\\Kwik");
        let plan = Plan::unattended(&identity, &fresh, None);
        assert_eq!(plan.dir, PathBuf::from("E:\\Kwik"));
        assert_eq!(plan.scope, Scope::CurrentUser);
        assert!(plan.start_menu_shortcut && plan.desktop_shortcut);
    }
}
