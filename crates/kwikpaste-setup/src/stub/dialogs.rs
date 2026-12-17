//! 外壳的系统对话框：出错提示（MessageBox）和卸载确认（TaskDialog + 验证勾选框）。

use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TDF_ALLOW_DIALOG_CANCELLATION,
    TDF_USE_HICON_MAIN, TaskDialogIndirect,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HICON, LoadIconW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
};
use windows::core::{BOOL, HSTRING, PCWSTR};

use super::strings::Text;

const UNINSTALL: i32 = 100;
const CANCEL: i32 = 101;

pub fn error(title: &str, body: &str) {
    // SAFETY: 两个字符串在调用期间有效，无父窗口。
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(body),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 卸载确认：返回 `Some(是否删除数据)`，取消返回 `None`。
pub fn confirm_uninstall(text: &Text) -> Option<bool> {
    let title = wide(text.uninstall_title());
    let question = wide(text.uninstall_question());
    let body = wide(text.uninstall_body());
    let delete_data = wide(text.delete_data());
    let uninstall = wide(text.uninstall_button());
    let cancel = wide(text.cancel_button());
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: UNINSTALL,
            pszButtonText: PCWSTR(uninstall.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: CANCEL,
            pszButtonText: PCWSTR(cancel.as_ptr()),
        },
    ];
    // 外壳的图标组是 ID 1（build.rs）。
    // SAFETY: 本模块句柄；取不到图标时用默认值。
    let icon = unsafe {
        GetModuleHandleW(None)
            .ok()
            .and_then(|module| {
                LoadIconW(
                    Some(module.into()),
                    PCWSTR(std::ptr::with_exposed_provenance::<u16>(1)),
                )
                .ok()
            })
            .unwrap_or(HICON::default())
    };
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: HWND::default(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_USE_HICON_MAIN,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(question.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 { hMainIcon: icon },
        pszContent: PCWSTR(body.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: CANCEL,
        pszVerificationText: PCWSTR(delete_data.as_ptr()),
        ..Default::default()
    };
    let mut pressed = 0;
    let mut checked = BOOL(0);
    // SAFETY: config 里的字符串和按钮数组在调用期间有效。
    if let Err(error) =
        unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut checked)) }
    {
        log::warn!("TaskDialogIndirect failed: {error}");
        return None;
    }
    (pressed == UNINSTALL).then_some(checked.as_bool())
}
