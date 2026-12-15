//! 截图那一页的设置：三个快捷键、存入历史开关、翻译设置摘要和需要的扩展。

use gpui::{AnyElement, Context, IntoElement as _, SharedString};
use kwikpaste_ui::{Button, theme};

use super::{Preferences, extensions, extensions::Action, setting_row, translate};
use crate::{i18n, preferences::schema};

fn key(name: &str) -> SharedString {
    i18n::t(&format!("preferences:extensions.screenshot.{name}"))
}

impl Preferences {
    /// 启用中的截图扩展的设置行，是它那一页的第二块。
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
                rows.push(self.render_shortcut_entry(setting, rows.is_empty(), cx));
            }
        }
        // TODO(macOS/Windows ARM64): 提供对应的 PP-OCR 构建后开放模型下载。
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            rows.push(self.render_ocr_engines(
                false,
                kwikpaste_core::extensions::OcrTarget::Screenshot,
                &extensions::statuses(cx),
                cx,
            ));
        } else {
            rows.push(setting_row(
                false,
                i18n::t("preferences:ocrEngine.screenshotTitle"),
                key("modelUnsupported"),
                None,
                tokens,
            ));
        }
        let store_history = self.settings.extensions.screenshot.store_history;
        rows.push(setting_row(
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
        ));
        let translate_open = extensions::installed("translate", cx).then(|| {
            Button::new("screenshot-translate-open", key("translateOpen"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_extension_page("translate".to_owned(), window, cx);
                }))
                .into_any_element()
        });
        rows.push(setting_row(
            false,
            key("translate"),
            if translate_open.is_some() {
                translate::summary(&self.settings)
            } else {
                key("translateMissing")
            },
            translate_open,
            tokens,
        ));

        rows.push(setting_row(
            false,
            key("needed"),
            key("neededDescription"),
            None,
            tokens,
        ));
        if !extensions::installed("translate", cx) {
            let id = "translate";
            let control = {
                let entity = cx.entity().downgrade();
                Button::new(
                    format!("screenshot-install-{id}"),
                    i18n::t("preferences:extensions.install"),
                )
                .on_click(move |_, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.run_extension_action(id.to_owned(), Action::Install, window, cx);
                        });
                    }
                })
                .into_any_element()
            };
            rows.push(setting_row(
                false,
                extensions::name(id),
                SharedString::default(),
                Some(control),
                tokens,
            ));
        }
        rows
    }
}
