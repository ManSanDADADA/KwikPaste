//! 应用图标和文件类型图标按 PNG 内容去重，数据库只保存文件名。
//! 两类目录分别迁移和清理，类型参数避免在调用处互换存储。

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use anyhow::Context;

use crate::error::Result;
use crate::paths::CorePaths;

pub type AppIconStore = IconStore<false>;
pub type FileIconStore = IconStore<true>;

#[derive(Clone)]
pub struct IconStore<const FILE_TYPE: bool> {
    root: Arc<RwLock<PathBuf>>,
}

impl<const FILE_TYPE: bool> IconStore<FILE_TYPE> {
    pub(crate) const DIR: &'static str = if FILE_TYPE { "file-icons" } else { "app-icons" };

    pub fn new(paths: &CorePaths) -> Result<Self> {
        Ok(Self {
            root: Arc::new(RwLock::new(paths.resources_dir()?.join(Self::DIR))),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(root: PathBuf) -> Self {
        Self {
            root: Arc::new(RwLock::new(root)),
        }
    }

    /// 迁移后所有持有此存储的对象都切换到新的资源目录。
    pub fn rebase(&self, paths: &CorePaths) -> Result<()> {
        let next = paths.resources_dir()?.join(Self::DIR);
        *self.root.write().unwrap_or_else(|err| err.into_inner()) = next;
        Ok(())
    }

    /// 仍用完整的 BLAKE3 十六进制摘要命名，重复内容直接复用原文件。
    pub fn store(&self, png: &[u8]) -> Result<String> {
        let name = format!("{}.png", blake3::hash(png).to_hex());
        let path = self.icon_path(&name);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create icon dir {parent:?}"))?;
            }
            std::fs::write(&path, png).with_context(|| format!("failed to write icon {path:?}"))?;
        }
        Ok(name)
    }

    pub fn icon_path(&self, file_name: &str) -> PathBuf {
        self.root
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .join(file_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_flat_under_root_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let apps = AppIconStore::for_test(dir.path().join(AppIconStore::DIR));
        let files = FileIconStore::for_test(dir.path().join(FileIconStore::DIR));
        let bytes = b"fake-png-bytes-for-test";
        let name = apps.store(bytes).unwrap();
        assert_eq!(name, format!("{}.png", blake3::hash(bytes).to_hex()));
        assert_eq!(apps.store(bytes).unwrap(), name);
        assert_eq!(files.store(bytes).unwrap(), name);
        for (path, folder) in [
            (apps.icon_path(&name), "app-icons"),
            (files.icon_path(&name), "file-icons"),
        ] {
            assert_eq!(path, dir.path().join(folder).join(&name));
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }
}
