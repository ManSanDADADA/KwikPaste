//! 认出已有安装：1.x、2.x 的 NSIS 安装和本安装器装的，键都一样。

use std::cmp::Ordering;
use std::path::PathBuf;

use crate::manifest::Identity;
use crate::registry::{Registry, Scope};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub scope: Scope,
    pub dir: PathBuf,
    pub version: Option<String>,
}

/// 先 HKCU 再 HKLM：卸载项存在、`Software\<发布者>\<产品名>` 的默认值是现存目录，才算装了。
pub fn detect(identity: &Identity, registry: &dyn Registry) -> Option<Installed> {
    [Scope::CurrentUser, Scope::AllUsers]
        .into_iter()
        .find_map(|scope| {
            if !registry.key_exists(scope, &identity.uninstall_key()) {
                return None;
            }
            let dir = registry.get_string(scope, &identity.install_key(), "")?;
            let dir = PathBuf::from(dir.trim().trim_matches('"'));
            if !dir.is_dir() {
                return None;
            }
            let version = registry.get_string(scope, &identity.uninstall_key(), "DisplayVersion");
            Some(Installed {
                scope,
                dir,
                version,
            })
        })
}

/// 已装版本相对安装包版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Older,
    Same,
    Newer,
}

/// 版本读不出来按旧版本处理（会被更新）。
pub fn relation(installed: Option<&str>, package: &str) -> Relation {
    let parse = |text: &str| semver::Version::parse(text.trim()).ok();
    match (installed.and_then(parse), parse(package)) {
        (Some(installed), Some(package)) => match installed.cmp(&package) {
            Ordering::Less => Relation::Older,
            Ordering::Equal => Relation::Same,
            Ordering::Greater => Relation::Newer,
        },
        _ => Relation::Older,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Value;
    use crate::registry::memory::MemoryRegistry;

    #[test]
    fn detects_current_user_first_and_needs_an_existing_dir() {
        let identity = Identity::production();
        let registry = MemoryRegistry::default();
        assert_eq!(detect(&identity, &registry), None);

        let machine_dir = tempfile::tempdir().unwrap();
        let user_dir = tempfile::tempdir().unwrap();
        let set = |scope, key: &str, name: &str, value: &str| {
            registry
                .set(scope, key, name, &Value::Str(value.to_owned()))
                .unwrap();
        };
        set(
            Scope::AllUsers,
            &identity.uninstall_key(),
            "DisplayVersion",
            "1.4.0",
        );
        set(
            Scope::AllUsers,
            &identity.install_key(),
            "",
            &machine_dir.path().display().to_string(),
        );
        let found = detect(&identity, &registry).unwrap();
        assert_eq!(found.scope, Scope::AllUsers);
        assert_eq!(found.version.as_deref(), Some("1.4.0"));

        // 只有目录键、没有卸载项不算。
        set(
            Scope::CurrentUser,
            &identity.install_key(),
            "",
            &user_dir.path().display().to_string(),
        );
        assert_eq!(detect(&identity, &registry).unwrap().scope, Scope::AllUsers);

        set(
            Scope::CurrentUser,
            &identity.uninstall_key(),
            "DisplayVersion",
            "2.1.0",
        );
        assert_eq!(
            detect(&identity, &registry).unwrap().scope,
            Scope::CurrentUser
        );

        // 目录没了也不算。
        drop(user_dir);
        assert_eq!(detect(&identity, &registry).unwrap().scope, Scope::AllUsers);
    }

    #[test]
    fn compares_versions() {
        assert_eq!(relation(Some("2.1.0"), "2.2.0"), Relation::Older);
        assert_eq!(relation(Some("2.2.0"), "2.2.0"), Relation::Same);
        assert_eq!(relation(Some("2.10.0"), "2.2.0"), Relation::Newer);
        assert_eq!(relation(Some("2.2.0-beta.1"), "2.2.0"), Relation::Older);
        assert_eq!(relation(None, "2.2.0"), Relation::Older);
        assert_eq!(relation(Some("garbage"), "2.2.0"), Relation::Older);
    }
}
