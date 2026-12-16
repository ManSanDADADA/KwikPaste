//! 截图那一页的设置：三个快捷键、存入历史开关、翻译设置摘要和需要的扩展。

use gpui::{AnyElement, Context, IntoElement as _, SharedString};
use kwikpaste_ui::{Button, theme};

use super::{
    Preferences, extensions, extensions::Action, ocr_engine::busy, section_block, setting_row,
    text, translate,
};
use crate::{i18n, preferences::schema};

fn key(name: &str) -> SharedString {
    i18n::t(&format!("preferences:extensions.screenshot.{name}"))
}

impl Preferences {
    /// 截图保存方式紧接启用开关。
    pub(super) fn screenshot_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let store_history = self.settings.extensions.screenshot.store_history;
        setting_row(
            false,
            key("storeHistory"),
            key("storeHistoryDescription"),
            Some(self.render_lan_switch(
                "extensions.screenshot.storeHistory",
                store_history,
                key("storeHistory"),
                cx,
            )),
            tokens,
        )
    }

    /// 先列出启动截图的快捷键，识别模型与翻译依赖单独成组。
    pub(super) fn render_screenshot(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tokens = theme::semantic(cx);
        let mut rows = Vec::new();
        for id in [
            "shortcuts.screenshot",
            "shortcuts.screenshotOcr",
            "shortcuts.screenshotTranslate",
        ] {
            let setting = schema::tabs(false)
                .iter()
                .flat_map(|tab| &tab.sections)
                .flat_map(|section| &section.settings)
                .find(|setting| setting.id == id);
            if let Some(setting) = setting {
                let entry = self.render_shortcut_entry(setting, rows.is_empty(), cx);
                rows.push(self.target_row(id, entry, cx));
            }
        }
        let mut blocks = Vec::new();
        if !rows.is_empty() {
            blocks.push(section_block(
                Some(text::tab_title(schema::TabId::Shortcuts)),
                None,
                rows,
                tokens,
            ));
        }
        let statuses = extensions::statuses(cx);
        let mut recognition = Vec::new();
        // TODO(macOS/Windows ARM64): 提供对应的 PP-OCR 构建后开放模型下载。
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            recognition.push(self.render_ocr_engines(
                true,
                kwikpaste_core::extensions::OcrTarget::Screenshot,
                &statuses,
                cx,
            ));
        } else {
            recognition.push(setting_row(
                true,
                i18n::t("preferences:ocrEngine.screenshotTitle"),
                key("modelUnsupported"),
                None,
                tokens,
            ));
        }

        let translate = statuses.iter().find(|s| s.id == "translate");
        let (description, control) =
            if let Some(installed) = translate.and_then(|s| s.installed.as_ref()) {
                let description = if installed.enabled {
                    translate::summary(&self.settings)
                } else {
                    key("translateDisabled")
                };
                let open = Button::new("screenshot-translate-open", key("translateOpen")).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.open_extension_page("translate".to_owned(), window, cx);
                    }),
                );
                (description, open)
            } else if !self.settings.general.offline_mode
                && translate.is_some_and(|status| status.catalog.is_some() && !busy(status))
            {
                let install = Button::new(
                    "screenshot-install-translate",
                    i18n::t("preferences:extensions.install"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_extension_action("translate".to_owned(), Action::Install, window, cx);
                }));
                (key("translateMissing"), install)
            } else {
                let view = Button::new(
                    "screenshot-view-extensions",
                    text::tab_title(schema::TabId::Extensions),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.navigate_to(schema::TabId::Extensions, None, window, cx);
                }));
                (key("translateMissing"), view)
            };
        let translation = setting_row(
            false,
            key("translate"),
            description,
            Some(control.into_any_element()),
            tokens,
        );
        recognition.push(self.target_row("extensions.screenshot.translate", translation, cx));
        blocks.push(section_block(
            Some(key("recognitionGroup")),
            None,
            recognition,
            tokens,
        ));
        blocks
    }
}
