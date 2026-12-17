//! 外壳对话框的文案。外壳没有主程序的 i18n，按系统界面语言二选一。

pub struct Text {
    zh: bool,
}

impl Text {
    pub fn new(zh: bool) -> Self {
        Self { zh }
    }

    fn pick(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.zh { zh } else { en }
    }

    pub fn setup_title(&self) -> &'static str {
        self.pick("快贴安装", "KwikPaste Setup")
    }

    pub fn uninstall_title(&self) -> &'static str {
        self.pick("卸载快贴", "Uninstall KwikPaste")
    }

    pub fn old_windows(&self) -> &'static str {
        self.pick(
            "快贴 2 需要 Windows 10 1803 或更高版本，当前系统可以继续使用快贴 1.4。",
            "KwikPaste 2 requires Windows 10 version 1803 or later. You can keep using KwikPaste 1.4.",
        )
    }

    pub fn corrupt(&self) -> &'static str {
        self.pick(
            "安装包已损坏，请重新下载。",
            "The installer is damaged. Download it again.",
        )
    }

    pub fn still_running(&self) -> &'static str {
        self.pick(
            "快贴还在运行，从托盘退出后再试。",
            "KwikPaste is still running. Quit it from the tray and try again.",
        )
    }

    pub fn setup_failed(&self, reason: &str) -> String {
        if self.zh {
            format!("快贴没有装好：{reason}")
        } else {
            format!("KwikPaste couldn't be installed: {reason}")
        }
    }

    pub fn uninstall_question(&self) -> &'static str {
        self.pick("卸载快贴？", "Uninstall KwikPaste?")
    }

    pub fn uninstall_body(&self) -> &'static str {
        self.pick(
            "将删除快贴程序和快捷方式。",
            "This removes the KwikPaste app and its shortcuts.",
        )
    }

    pub fn delete_data(&self) -> &'static str {
        self.pick("同时删除历史记录和设置", "Also delete history and settings")
    }

    pub fn uninstall_button(&self) -> &'static str {
        self.pick("卸载", "Uninstall")
    }

    pub fn cancel_button(&self) -> &'static str {
        self.pick("取消", "Cancel")
    }

    pub fn uninstall_failed(&self, reason: &str) -> String {
        if self.zh {
            format!("卸载没有完成：{reason}")
        } else {
            format!("Uninstall didn't finish: {reason}")
        }
    }
}
