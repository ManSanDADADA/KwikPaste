//! 本机官方扩展；下载与签名验证由更新器负责。
pub mod process;
#[cfg(test)]
mod tests;

use crate::{Core, CoreEvent, Result};
pub use kwikpaste_ext_protocol::{
    OCR_PROTOCOL, SCREENSHOT_PROTOCOL, TRANSLATE_PROTOCOL, WETYPE_PROTOCOL,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::RwLock,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledExtension {
    pub version: String,
    pub protocol: u32,
    pub enabled: bool,
    /// 旧版只装一档，缺省时两处沿用该档。只有 PP-OCR 条目保存选择。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_usage: Option<OcrUsage>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct OcrUsage {
    history: bool,
    screenshot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrTarget {
    History,
    Screenshot,
}

impl OcrTarget {
    /// Windows x64 的截图只用 PP-OCR；其余情况都能用系统引擎，也就是「图片文字识别」扩展。
    pub const fn allows_system(self) -> bool {
        matches!(self, Self::History) || !cfg!(all(target_os = "windows", target_arch = "x86_64"))
    }
}

impl InstalledExtension {
    /// 本地整包使用同次构建的截图程序，安装记录则可能仍来自旧版。
    pub fn supports_toolbar_layout(&self) -> bool {
        cfg!(kwikpaste_local_extensions) || self.protocol == SCREENSHOT_PROTOCOL
    }

    /// 截图协议 1 仍可收发原有命令，只是上下文中不能包含工具栏布局。
    fn compatible(&self, id: &str) -> bool {
        (id == "screenshot" && self.protocol == 1) || Some(self.protocol) == known(id).ok()
    }

    fn usage(&self) -> OcrUsage {
        self.ocr_usage.unwrap_or(OcrUsage {
            history: true,
            screenshot: true,
        })
    }

    pub fn selected_for(&self, target: OcrTarget) -> bool {
        self.enabled
            && self.protocol == OCR_PROTOCOL
            && match target {
                OcrTarget::History => self.usage().history,
                OcrTarget::Screenshot => self.usage().screenshot,
            }
    }
}

pub type InstalledExtensions = BTreeMap<String, InstalledExtension>;

pub(crate) struct ExtensionStore {
    dir: PathBuf,
    #[cfg(any(kwikpaste_local_extensions, test))]
    local_dir: Option<PathBuf>,
    installed: RwLock<InstalledExtensions>,
    operations: tokio::sync::Mutex<()>,
}

pub const OCR_TIERS: [&str; 3] = ["ocr-tiny", "ocr-small", "ocr-medium"];

/// PP-OCR 只有 Windows x64 和 macOS 的构建。
pub const PP_OCR: bool = cfg!(any(
    target_os = "macos",
    all(target_os = "windows", target_arch = "x86_64")
));

fn is_ocr(id: &str) -> bool {
    id == "ocr" || is_ocr_tier(id)
}

fn is_ocr_tier(id: &str) -> bool {
    OCR_TIERS.contains(&id)
}

fn known(id: &str) -> anyhow::Result<u32> {
    match id {
        "ocr" => Ok(OCR_PROTOCOL),
        id if is_ocr_tier(id) => Ok(OCR_PROTOCOL),
        "wetype" => Ok(WETYPE_PROTOCOL),
        "translate" => Ok(TRANSLATE_PROTOCOL),
        "screenshot" => Ok(SCREENSHOT_PROTOCOL),
        _ => anyhow::bail!("unknown extension: {id}"),
    }
}

fn validate_version(version: &str) -> anyhow::Result<()> {
    semver::Version::parse(version)?;
    Ok(())
}

/// 只有已知 ID 和合法语义版本可用于拼接扩展目录路径。
pub fn executable_name(id: &str) -> anyhow::Result<String> {
    known(id)?;
    #[cfg(target_os = "windows")]
    let suffix = ".exe";
    #[cfg(target_os = "macos")]
    let suffix = "";
    Ok(format!("kwikpaste-ext-{id}{suffix}"))
}

impl ExtensionStore {
    pub(crate) fn load(dir: PathBuf) -> Self {
        let mut installed: InstalledExtensions = match fs::read(dir.join("installed.json")) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(installed) => installed,
                Err(err) => {
                    log::warn!("failed to load installed extensions: {err}");
                    BTreeMap::new()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => {
                log::warn!("failed to read installed extensions: {err}");
                BTreeMap::new()
            }
        };
        installed.retain(|id, entry| {
            if known(id).is_err() {
                return false;
            }
            if let Err(err) = validate_version(&entry.version) {
                log::warn!("ignoring installed extension {id} with invalid version: {err}");
                return false;
            }
            true
        });
        Self {
            dir,
            #[cfg(all(kwikpaste_local_extensions, not(test)))]
            local_dir: std::env::current_exe()
                .map(|exe| exe.with_file_name("local-extensions"))
                .inspect_err(|err| log::error!("cannot locate bundled extensions: {err}"))
                .ok(),
            #[cfg(test)]
            local_dir: None,
            installed: RwLock::new(installed),
            operations: Default::default(),
        }
    }

    fn list(&self) -> InstalledExtensions {
        self.installed
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn enabled(&self, id: &str) -> bool {
        let installed = self.installed.read().unwrap_or_else(|p| p.into_inner());
        installed
            .get(id)
            .is_some_and(|entry| entry.enabled && entry.compatible(id))
    }

    pub(crate) fn screenshot_toolbar_supported(&self) -> bool {
        self.installed
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get("screenshot")
            .is_some_and(InstalledExtension::supports_toolbar_layout)
    }

    pub(crate) fn resolve(&self, id: &str) -> Option<PathBuf> {
        let installed = self.installed.read().unwrap_or_else(|p| p.into_inner());
        let entry = installed.get(id)?;
        if !entry.enabled {
            return None;
        }
        self.installed_file(id, entry)
    }

    /// 兼容性和文件校验与启用状态分开，已禁用的模型也可以直接复用。
    fn installed_file(&self, id: &str, entry: &InstalledExtension) -> Option<PathBuf> {
        if !entry.compatible(id) {
            return None;
        }
        let name = executable_name(id).ok()?;
        let installed = self.dir.join(id).join(&entry.version).join(&name);
        if !installed.is_file() {
            return None;
        }
        // 仅本地包替换执行路径。保留安装、启用、协议和模型选择的原有约束；
        // 随包文件缺失时不悄悄运行旧版本，也不覆盖用户下载的文件。
        #[cfg(any(kwikpaste_local_extensions, test))]
        if let Some(dir) = &self.local_dir {
            let local = dir.join(name);
            return local.is_file().then_some(local);
        }
        Some(installed)
    }

    /// 历史识别仍由图片文字识别扩展控制，未选 PP-OCR 时使用系统引擎。
    pub(crate) fn resolve_ocr(&self) -> Option<PathBuf> {
        let system = self.resolve("ocr")?;
        Some(
            self.resolve_ppocr(OcrTarget::History)
                .map_or(system, |(_, exe)| exe),
        )
    }

    /// 截图仅接受指定的 PP-OCR 档位，模型损坏时不能换引擎。
    pub(crate) fn resolve_ppocr(&self, target: OcrTarget) -> Option<(&'static str, PathBuf)> {
        let entries = self.installed.read().unwrap_or_else(|p| p.into_inner());
        let (id, entry) = OCR_TIERS
            .into_iter()
            .filter_map(|id| entries.get(id).map(|entry| (id, entry)))
            .find(|(_, entry)| entry.selected_for(target))?;
        self.installed_file(id, entry).map(|exe| (id, exe))
    }

    /// 截图识别用的引擎和它的可执行文件。
    pub(crate) fn resolve_screenshot_ocr(&self) -> Option<(&'static str, PathBuf)> {
        let target = OcrTarget::Screenshot;
        self.resolve_ppocr(target).or_else(|| {
            let exe = target.allows_system().then(|| self.resolve("ocr"))??;
            Some(("ocr", exe))
        })
    }

    /// 同一次原子写入切换该用途，保留另一个用途和已下载的其他模型。
    fn select_ocr(&self, target: OcrTarget, id: &str) -> anyhow::Result<()> {
        let mut entries = self.list();
        if id != "ocr" || !target.allows_system() {
            anyhow::ensure!(is_ocr_tier(id), "unknown PP-OCR model");
            let entry = entries
                .get_mut(id)
                .ok_or_else(|| anyhow::anyhow!("PP-OCR model is not installed"))?;
            anyhow::ensure!(
                self.installed_file(id, entry).is_some(),
                "PP-OCR model is unavailable"
            );
            if !entry.enabled {
                // 仅恢复本次点选的用途，不能同时改变另一处正在用的引擎。
                entry.ocr_usage = Some(OcrUsage {
                    history: false,
                    screenshot: false,
                });
                entry.enabled = true;
            }
        }
        for tier in OCR_TIERS {
            if let Some(entry) = entries.get_mut(tier) {
                let mut usage = entry.usage();
                match target {
                    OcrTarget::History => usage.history = tier == id,
                    OcrTarget::Screenshot => usage.screenshot = tier == id,
                }
                entry.ocr_usage = Some(usage);
            }
        }
        self.save(entries)
    }

    /// 先刷新同目录临时文件，再原子替换 installed.json。
    fn save(&self, installed: InstalledExtensions) -> anyhow::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&serde_json::to_vec_pretty(&installed)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.dir.join("installed.json"))?;
        *self.installed.write().unwrap_or_else(|p| p.into_inner()) = installed;
        Ok(())
    }

    /// 先在目标卷暂存，确保 TEMP 与数据目录位于不同磁盘时也能完成替换。
    fn install(&self, id: &str, version: &str, protocol: u32, staged: &Path) -> anyhow::Result<()> {
        known(id)?;
        validate_version(version)?;
        if !staged.is_file() {
            anyhow::bail!("staged extension is not a file");
        }
        let dir = self.dir.join(id).join(version);
        fs::create_dir_all(&dir)?;
        let exe = dir.join(executable_name(id)?);
        // 同目录临时副本可避免同版本重装时留下不完整文件。
        let tmp = tempfile::NamedTempFile::new_in(&dir)?;
        fs::copy(staged, tmp.path())?;
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755))?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist(&exe)?;
        fs::create_dir_all(self.dir.join(id).join("state"))?;
        let mut installed = self.list();
        let enabled = installed.get(id).is_none_or(|entry| entry.enabled);
        // 更新不能改变选中状态；首次下载只在截图没有系统引擎可用时提供默认档。
        let ocr_usage = is_ocr_tier(id).then(|| {
            installed.get(id).map_or_else(
                || OcrUsage {
                    history: false,
                    screenshot: !OcrTarget::Screenshot.allows_system()
                        && !installed.keys().any(|other| is_ocr_tier(other)),
                },
                InstalledExtension::usage,
            )
        });
        let previous = installed.insert(
            id.to_owned(),
            InstalledExtension {
                version: version.to_owned(),
                protocol,
                enabled,
                ocr_usage,
            },
        );
        self.save(installed)?;
        fs::remove_file(staged)?;
        if let Some(previous) = previous.filter(|previous| previous.version != version) {
            let old = self.dir.join(id).join(previous.version);
            if old.exists() {
                fs::remove_dir_all(old)?;
            }
        }
        Ok(())
    }

    fn uninstall(&self, id: &str) -> anyhow::Result<()> {
        known(id)?;
        let mut installed = self.list();
        installed.remove(id);
        self.save(installed)?;
        let dir = self.dir.join(id);
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    fn set_enabled(&self, id: &str, enabled: bool) -> anyhow::Result<()> {
        known(id)?;
        let mut installed = self.list();
        let entry = installed
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("extension is not installed: {id}"))?;
        entry.enabled = enabled;
        self.save(installed)
    }
}

impl Core {
    pub fn installed_extensions(&self) -> InstalledExtensions {
        self.0.extensions.list()
    }

    /// 仅当扩展已安装、已启用、协议兼容且可执行文件存在时返回路径。
    pub fn resolve_extension(&self, id: &str) -> Option<PathBuf> {
        self.0.extensions.resolve(id)
    }

    /// 本地模型文件和协议都可用时才允许离线切换。
    pub fn ocr_model_ready(&self, id: &str, entry: &InstalledExtension) -> bool {
        is_ocr_tier(id) && self.0.extensions.installed_file(id, entry).is_some()
    }

    pub fn ocr_enabled(&self) -> bool {
        self.resolve_extension("ocr").is_some()
    }

    /// 等待当前截图读完，再收回旧引擎和识别缓存。
    pub async fn select_ocr_model(&self, target: OcrTarget, id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let _operation = core.0.extensions.operations.lock().await;
            let _probe = core.0.ocr.probe_lock.lock().await;
            let _pause = core.0.ocr.suspend().await;
            core.0.extensions.select_ocr(target, &id)?;
            core.0.ocr.clear_support();
            core.0.events.emit(CoreEvent::ExtensionsChanged);
            crate::screenshot::context_changed(&core.0);
            Ok(())
        })
        .await
    }

    /// 调用方必须先验证暂存二进制；替换文件前会停止 OCR。
    /// 成功后会移除 staged_path；识别文本和扩展自有状态会保留。
    pub async fn install_extension(
        &self,
        id: &str,
        version: &str,
        protocol: u32,
        staged_path: &Path,
    ) -> Result<()> {
        known(id)?;
        validate_version(version)?;
        let core = self.clone();
        let (id, version, staged_path) =
            (id.to_owned(), version.to_owned(), staged_path.to_owned());
        self.hop(async move {
            let _operation = core.0.extensions.operations.lock().await;
            let _probe = if is_ocr(&id) {
                Some(core.0.ocr.probe_lock.lock().await)
            } else {
                None
            };
            let pause = if is_ocr(&id) {
                Some(core.0.ocr.suspend().await)
            } else {
                None
            };
            if id == "wetype" {
                core.0.wetype.stop().await;
            }
            if id == "screenshot" {
                core.0.screenshot.stop().await;
            }
            let _translate = if id == "translate" {
                Some(core.0.translate.stop().await)
            } else {
                None
            };
            let result = core
                .0
                .extensions
                .install(&id, &version, protocol, &staged_path);
            if is_ocr(&id) {
                core.0.ocr.clear_support();
            }
            drop(pause);
            core.0.events.emit(CoreEvent::ExtensionsChanged);
            crate::screenshot::context_changed(&core.0);
            if is_ocr(&id) {
                core.0.ocr.nudge();
            }
            if id == "wetype" {
                core.0.wetype.apply(&core.0).await;
            }
            if id == "screenshot" {
                core.0.screenshot.apply(&core.0).await;
            }
            result.map_err(Into::into)
        })
        .await
    }

    /// 先停止子进程，再删除所有版本目录和扩展自有状态，但不删除数据库中的识别文本。
    pub async fn uninstall_extension(&self, id: &str) -> Result<()> {
        known(id)?;
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let _operation = core.0.extensions.operations.lock().await;
            let _probe = if is_ocr(&id) {
                Some(core.0.ocr.probe_lock.lock().await)
            } else {
                None
            };
            let pause = if is_ocr(&id) {
                Some(core.0.ocr.suspend().await)
            } else {
                None
            };
            if id == "wetype" {
                core.0.wetype.stop().await;
            }
            if id == "screenshot" {
                core.0.screenshot.stop().await;
            }
            let _translate = if id == "translate" {
                Some(core.0.translate.stop().await)
            } else {
                None
            };
            let result = core.0.extensions.uninstall(&id);
            if id == "wetype" && result.is_ok() {
                core.0.wetype.uninstalled();
                core.0.events.emit(CoreEvent::WeTypeChanged);
            }
            if is_ocr(&id) {
                core.0.ocr.clear_support();
            }
            drop(pause);
            core.0.events.emit(CoreEvent::ExtensionsChanged);
            crate::screenshot::context_changed(&core.0);
            if is_ocr(&id) {
                core.0.ocr.nudge();
            }
            if id == "wetype" {
                core.0.wetype.apply(&core.0).await;
            }
            if id == "screenshot" {
                core.0.screenshot.apply(&core.0).await;
            }
            result.map_err(Into::into)
        })
        .await
    }

    /// 立即生效；禁用会停止任务，启用会唤醒持久化的 OCR 队列。
    pub async fn set_extension_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        known(id)?;
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let _operation = core.0.extensions.operations.lock().await;
            let _probe = if is_ocr(&id) {
                Some(core.0.ocr.probe_lock.lock().await)
            } else {
                None
            };
            let pause = if is_ocr(&id) {
                Some(core.0.ocr.suspend().await)
            } else {
                None
            };
            if id == "wetype" {
                core.0.wetype.stop().await;
            }
            if id == "screenshot" {
                core.0.screenshot.stop().await;
            }
            let _translate = if id == "translate" {
                Some(core.0.translate.stop().await)
            } else {
                None
            };
            let result = core.0.extensions.set_enabled(&id, enabled);
            if is_ocr(&id) {
                core.0.ocr.clear_support();
            }
            drop(pause);
            core.0.events.emit(CoreEvent::ExtensionsChanged);
            crate::screenshot::context_changed(&core.0);
            if is_ocr(&id) {
                core.0.ocr.nudge();
            }
            if id == "wetype" {
                core.0.wetype.apply(&core.0).await;
            }
            if id == "screenshot" {
                core.0.screenshot.apply(&core.0).await;
            }
            result.map_err(Into::into)
        })
        .await
    }

    /// 仅调试构建可用的本地无签名安装；不下载文件，也不会改动旁边的开发版二进制。
    #[cfg(debug_assertions)]
    pub async fn install_extension_from_dev(
        &self,
        id: &str,
        version: &str,
        protocol: u32,
    ) -> Result<()> {
        known(id)?;
        validate_version(version)?;
        let exe = std::env::current_exe().map_err(anyhow::Error::from)?;
        let sibling = exe
            .parent()
            .ok_or_else(|| anyhow::anyhow!("application executable has no parent"))?
            .join(executable_name(id)?);
        let staged = tempfile::NamedTempFile::new().map_err(anyhow::Error::from)?;
        fs::copy(sibling, staged.path()).map_err(anyhow::Error::from)?;
        self.install_extension(id, version, protocol, staged.path())
            .await
    }
}
