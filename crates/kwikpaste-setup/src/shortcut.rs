//! 快捷方式（带 AppUserModelID，与 NSIS 模板的 `SetLnkAppUserModelId` 相同）和已知文件夹。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop,
    IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify,
    SHGetKnownFolderPath, ShellLink,
};
use windows::core::{GUID, HSTRING, Interface as _};

use crate::registry::Scope;

/// 本线程的 COM 初始化；已经以别的模式初始化过（`RPC_E_CHANGED_MODE`）时照样能用。
struct Com(bool);

impl Com {
    fn init() -> Self {
        // SAFETY: 与下面的 CoUninitialize 成对。
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(result.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 只在本线程 CoInitializeEx 成功时调用。
            unsafe { CoUninitialize() };
        }
    }
}

/// 建（或覆盖）快捷方式。
pub fn create(lnk: &Path, target: &Path, app_id: &str) -> anyhow::Result<()> {
    let _com = Com::init();
    if let Some(parent) = lnk.parent() {
        fs::create_dir_all(parent).with_context(|| format!("failed to create {parent:?}"))?;
    }
    // SAFETY: COM 接口调用，参数都是在调用期间有效的字符串。
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        let store: IPropertyStore = link.cast()?;
        store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(app_id))?;
        store.Commit()?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true)?;
    }
    Ok(())
}

/// 快捷方式指向的程序；读不出来返回 `None`。
pub fn target(lnk: &Path) -> Option<PathBuf> {
    if !lnk.is_file() {
        return None;
    }
    let _com = Com::init();
    // SAFETY: COM 接口调用，缓冲区大小如实传入。
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
        let mut buffer = [0u16; 1024];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0).ok()?;
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
    }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: 返回的字符串由 CoTaskMemFree 释放。
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(PathBuf::from)
    }
}

/// 开始菜单「程序」文件夹：仅我是当前用户的，所有用户是公共的（NSIS 的 `SetShellVarContext`）。
pub fn start_menu(scope: Scope) -> Option<PathBuf> {
    known_folder(match scope {
        Scope::CurrentUser => &FOLDERID_Programs,
        Scope::AllUsers => &FOLDERID_CommonPrograms,
    })
}

pub fn desktop(scope: Scope) -> Option<PathBuf> {
    known_folder(match scope {
        Scope::CurrentUser => &FOLDERID_Desktop,
        Scope::AllUsers => &FOLDERID_PublicDesktop,
    })
}

/// 文件关联改了，通知资源管理器刷新图标和打开方式。
pub fn notify_association_changed() {
    // SAFETY: 不带参数的全局通知。
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}
