//! 安装包清单：版本、最低系统 build、安装身份和要装的文件。外壳、`pack` 和 `--setup` 共用。

use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};

pub const FORMAT: u32 = 1;
/// 解压目录里的清单。
pub const MANIFEST_FILE: &str = "setup.json";
/// 解压目录里的外壳本体，安装时写成 `uninstall.exe`。
pub const STUB_FILE: &str = "kwikpaste-setup.exe";
/// 安装目录里的卸载程序。已发布的更新器也靠它认出安装版。
pub const UNINSTALLER: &str = "uninstall.exe";
/// 需要管理员权限时，安装界面写进解压目录的安装计划，提权的外壳照它安装。
pub const PLAN_FILE: &str = "plan.json";
/// 提权的外壳没装成时写下的原因，由安装界面显示。
pub const ERROR_FILE: &str = "error.txt";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: u32,
    pub version: String,
    pub min_build: u32,
    pub identity: Identity,
    /// 按顺序拼在清单后面的文件；uninstall.exe 里为空。
    #[serde(default)]
    pub files: Vec<FileEntry>,
}

/// 安装身份：正式版与原 NSIS 模板的取值一致，测试身份与 `packaging/test-identity` 一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub product_name: String,
    pub main_binary_name: String,
    pub identifier: String,
    pub publisher: String,
    pub homepage: String,
    pub file_association: Option<FileAssociation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAssociation {
    pub ext: String,
    pub class: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    /// 相对安装目录的路径，`/` 分隔。
    pub path: String,
    pub size: u64,
}

impl Identity {
    pub fn production() -> Self {
        Self {
            product_name: "KwikPaste".to_owned(),
            main_binary_name: "KwikPaste".to_owned(),
            identifier: "com.fastthree.kwikpaste".to_owned(),
            publisher: "fastthree".to_owned(),
            homepage: "https://paste.fastthree.com".to_owned(),
            file_association: Some(FileAssociation {
                ext: "kwikpastebak".to_owned(),
                class: "快贴备份".to_owned(),
                description: "快贴历史备份".to_owned(),
            }),
        }
    }

    /// 装在开发机上的一次性身份：另一个产品名、主程序名、注册表键、发布者和扩展名，碰不到正式版。
    pub fn test() -> Self {
        Self {
            product_name: "KwikPasteBundleTest".to_owned(),
            main_binary_name: "KwikPasteBundleTest".to_owned(),
            identifier: "com.fastthree.kwikpaste.bundletest".to_owned(),
            publisher: "fastthree-bundletest".to_owned(),
            homepage: "https://paste.fastthree.com".to_owned(),
            file_association: Some(FileAssociation {
                ext: "kwikpastebundletest".to_owned(),
                class: "KwikPasteBundleTestFile".to_owned(),
                description: "KwikPaste bundle test file".to_owned(),
            }),
        }
    }

    pub fn exe_name(&self) -> String {
        format!("{}.exe", self.main_binary_name)
    }

    /// 应用为「管理员权限启动」建的计划任务，正式版的名字与应用里的 `OFFICIAL_TASK` 一致。
    pub fn admin_task(&self) -> String {
        format!("{}Admin", self.product_name)
    }

    pub fn uninstall_key(&self) -> String {
        format!(
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}",
            self.product_name
        )
    }

    /// 默认值记安装目录（NSIS 模板的 `MANUPRODUCTKEY`）。
    pub fn install_key(&self) -> String {
        format!(r"Software\{}\{}", self.publisher, self.product_name)
    }

    pub fn publisher_key(&self) -> String {
        format!(r"Software\{}", self.publisher)
    }
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes).context("unreadable setup manifest")?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("failed to read {path:?}"))?;
        Self::parse(&bytes)
    }

    /// 格式号对得上、文件路径都在安装目录之内。
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.format != FORMAT {
            bail!("unsupported setup manifest format {}", self.format);
        }
        for file in &self.files {
            if relative_path(&file.path).is_none() {
                bail!("unsafe file path in the setup manifest: {}", file.path);
            }
        }
        Ok(())
    }

    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

/// 清单里的路径转成相对路径；绝对路径、盘符、`..`、空段一律拒绝。
pub fn relative_path(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    let normal = out
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    (normal && !out.as_os_str().is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_outside_the_install_dir() {
        assert_eq!(
            relative_path("local-extensions/a.exe"),
            Some(PathBuf::from("local-extensions").join("a.exe"))
        );
        for bad in ["", "/a", "a//b", "../a", "a/../b", "C:/a", "C:a", "./a"] {
            assert_eq!(relative_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn production_identity_matches_the_nsis_template() {
        let identity = Identity::production();
        assert_eq!(identity.exe_name(), "KwikPaste.exe");
        assert_eq!(identity.admin_task(), "KwikPasteAdmin");
        assert_eq!(identity.install_key(), r"Software\fastthree\KwikPaste");
        assert_eq!(
            identity.uninstall_key(),
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\KwikPaste"
        );
    }
}
