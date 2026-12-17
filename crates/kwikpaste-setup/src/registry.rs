//! 注册表。安装和卸载经 [`Registry`] 读写，正式运行用 [`SystemRegistry`]，测试用内存实现。
//! `Scope` 决定写 HKCU 还是 HKLM（NSIS 模板里的 `SHCTX`）。

use serde::{Deserialize, Serialize};

/// 安装范围：仅当前用户（HKCU、`%LOCALAPPDATA%`）或这台电脑的所有用户（HKLM、`%ProgramFiles%`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    CurrentUser,
    AllUsers,
}

impl Scope {
    /// 卸载项里记范围的值名（NSIS MultiUser 的 `$MultiUser.InstallMode`）。
    pub fn marker(self) -> &'static str {
        match self {
            Self::CurrentUser => "CurrentUser",
            Self::AllUsers => "AllUsers",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Dword(u32),
}

/// 值名为空字符串表示默认值。删除不存在的键或值不算错。
pub trait Registry {
    fn get_string(&self, scope: Scope, key: &str, name: &str) -> Option<String>;
    fn key_exists(&self, scope: Scope, key: &str) -> bool;
    fn set(&self, scope: Scope, key: &str, name: &str, value: &Value) -> anyhow::Result<()>;
    fn delete_value(&self, scope: Scope, key: &str, name: &str) -> anyhow::Result<()>;
    fn delete_tree(&self, scope: Scope, key: &str) -> anyhow::Result<()>;
    /// 没有子键也没有值时删掉这个键。
    fn delete_key_if_empty(&self, scope: Scope, key: &str) -> anyhow::Result<()>;
}

#[cfg(target_os = "windows")]
pub use system::SystemRegistry;

#[cfg(target_os = "windows")]
mod system {
    use anyhow::Context as _;
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

    use super::{Registry, Scope, Value};

    /// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`
    const NOT_FOUND: i32 = 0x8007_0002_u32 as i32;

    pub struct SystemRegistry;

    fn root(scope: Scope) -> &'static Key {
        match scope {
            Scope::CurrentUser => CURRENT_USER,
            Scope::AllUsers => LOCAL_MACHINE,
        }
    }

    fn ignore_missing(result: windows_registry::Result<()>, what: &str) -> anyhow::Result<()> {
        match result {
            Err(error) if error.code().0 == NOT_FOUND => Ok(()),
            other => other.with_context(|| format!("failed to delete {what}")),
        }
    }

    impl Registry for SystemRegistry {
        fn get_string(&self, scope: Scope, key: &str, name: &str) -> Option<String> {
            root(scope).open(key).ok()?.get_string(name).ok()
        }

        fn key_exists(&self, scope: Scope, key: &str) -> bool {
            root(scope).open(key).is_ok()
        }

        fn set(&self, scope: Scope, key: &str, name: &str, value: &Value) -> anyhow::Result<()> {
            let handle = root(scope)
                .create(key)
                .with_context(|| format!("failed to open registry key {key}"))?;
            match value {
                Value::Str(text) => handle.set_string(name, text),
                Value::Dword(number) => handle.set_u32(name, *number),
            }
            .with_context(|| format!("failed to write registry value {key}\\{name}"))
        }

        fn delete_value(&self, scope: Scope, key: &str, name: &str) -> anyhow::Result<()> {
            let handle = match root(scope).options().read().write().open(key) {
                Ok(handle) => handle,
                Err(error) if error.code().0 == NOT_FOUND => return Ok(()),
                Err(error) => {
                    return Err(anyhow::Error::from(error)
                        .context(format!("failed to open registry key {key}")));
                }
            };
            ignore_missing(
                handle.remove_value(name),
                &format!("registry value {key}\\{name}"),
            )
        }

        fn delete_tree(&self, scope: Scope, key: &str) -> anyhow::Result<()> {
            ignore_missing(root(scope).remove_tree(key), &format!("registry key {key}"))
        }

        fn delete_key_if_empty(&self, scope: Scope, key: &str) -> anyhow::Result<()> {
            let Ok(handle) = root(scope).open(key) else {
                return Ok(());
            };
            let empty = handle.keys()?.next().is_none() && handle.values()?.next().is_none();
            drop(handle);
            if !empty {
                return Ok(());
            }
            // 从根键按完整路径删：HKLM\Software\Classes 这类父键不让以写权限打开。
            ignore_missing(root(scope).remove_tree(key), &format!("registry key {key}"))
        }
    }
}

#[cfg(test)]
pub(crate) mod memory {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{Registry, Scope, Value};

    /// 测试用：键名不分大小写，和真注册表一样。
    #[derive(Default)]
    pub struct MemoryRegistry {
        keys: RefCell<BTreeMap<(u8, String), BTreeMap<String, Value>>>,
    }

    fn id(scope: Scope, key: &str) -> (u8, String) {
        (scope as u8, key.to_ascii_lowercase())
    }

    impl MemoryRegistry {
        pub fn value(&self, scope: Scope, key: &str, name: &str) -> Option<Value> {
            self.keys
                .borrow()
                .get(&id(scope, key))?
                .get(&name.to_ascii_lowercase())
                .cloned()
        }
    }

    impl Registry for MemoryRegistry {
        fn get_string(&self, scope: Scope, key: &str, name: &str) -> Option<String> {
            match self.value(scope, key, name)? {
                Value::Str(text) => Some(text),
                Value::Dword(_) => None,
            }
        }

        fn key_exists(&self, scope: Scope, key: &str) -> bool {
            let prefix = format!("{}\\", key.to_ascii_lowercase());
            self.keys.borrow().keys().any(|(owner, name)| {
                *owner == scope as u8
                    && (*name == key.to_ascii_lowercase() || name.starts_with(&prefix))
            })
        }

        fn set(&self, scope: Scope, key: &str, name: &str, value: &Value) -> anyhow::Result<()> {
            self.keys
                .borrow_mut()
                .entry(id(scope, key))
                .or_default()
                .insert(name.to_ascii_lowercase(), value.clone());
            Ok(())
        }

        fn delete_value(&self, scope: Scope, key: &str, name: &str) -> anyhow::Result<()> {
            if let Some(values) = self.keys.borrow_mut().get_mut(&id(scope, key)) {
                values.remove(&name.to_ascii_lowercase());
            }
            Ok(())
        }

        fn delete_tree(&self, scope: Scope, key: &str) -> anyhow::Result<()> {
            let lower = key.to_ascii_lowercase();
            let prefix = format!("{lower}\\");
            self.keys.borrow_mut().retain(|(owner, name), _| {
                *owner != scope as u8 || (*name != lower && !name.starts_with(&prefix))
            });
            Ok(())
        }

        fn delete_key_if_empty(&self, scope: Scope, key: &str) -> anyhow::Result<()> {
            let lower = key.to_ascii_lowercase();
            let prefix = format!("{lower}\\");
            let mut keys = self.keys.borrow_mut();
            let has_children = keys
                .keys()
                .any(|(owner, name)| *owner == scope as u8 && name.starts_with(&prefix));
            let has_values = keys
                .get(&id(scope, key))
                .is_some_and(|values| !values.is_empty());
            if !has_children && !has_values {
                keys.remove(&id(scope, key));
            }
            Ok(())
        }
    }
}
