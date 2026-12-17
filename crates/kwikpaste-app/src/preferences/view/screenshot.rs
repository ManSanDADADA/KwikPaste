//! 截图设置：存入历史、工具栏布局、快捷键、翻译设置摘要和需要的扩展。

use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div,
};
use kwikpaste_core::settings::ScreenshotToolbarLayout;
use kwikpaste_ui::{
    Button, KpStyled as _,
    theme::{self, TextSize, space},
};

use super::{
    Preferences, choices, extensions, extensions::Action, ocr_engine::busy, section_block,
    setting_row, text, translate,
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

    /// 磁贴与截图扩展共享同一设置值；旧扩展仍可预先选择，升级后自动生效。
    fn screenshot_toolbar(&self, supported: bool, cx: &Context<Self>) -> AnyElement {
        const PATH: &str = "extensions.screenshot.toolbarLayout";
        let tokens = theme::semantic(cx);
        let layout = self.settings.extensions.screenshot.toolbar_layout;
        let description = if supported {
            match layout {
                ScreenshotToolbarLayout::Capsule => key("toolbarCapsule"),
                ScreenshotToolbarLayout::Grouped => key("toolbarGrouped"),
                ScreenshotToolbarLayout::Stacked => key("toolbarStacked"),
            }
        } else {
            key("toolbarUpdate")
        };
        let tiles = choices::tiles(
            schema::TilesKind::ScreenshotToolbar,
            PATH,
            key("toolbarTitle"),
            serde_json::json!(layout).as_str(),
            self.choice_handler(Some(PATH), false, cx),
            cx,
        );
        let row = div()
            .flex()
            .flex_col()
            .py(space(3.))
            .gap(space(2.))
            .child(tiles)
            .child(
                div()
                    .kp_text(TextSize::Sm)
                    .text_color(tokens.text.secondary)
                    .child(description),
            )
            .into_any_element();
        let row = self.with_patch_feedback(PATH, PATH, row, cx);
        section_block(
            Some(key("toolbarTitle")),
            None,
            vec![self.target_row(PATH, row, cx)],
            tokens,
        )
    }

    /// 布局与快捷键放在前面，识别模型和翻译依赖单独成组。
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
        let statuses = extensions::statuses(cx);
        let supported = statuses
            .iter()
            .find(|status| status.id == "screenshot")
            .and_then(|status| status.installed.as_ref())
            .is_some_and(|installed| installed.supports_toolbar_layout());
        let mut blocks = vec![self.screenshot_toolbar(supported, cx)];
        if !rows.is_empty() {
            blocks.push(section_block(
                Some(text::tab_title(schema::TabId::Shortcuts)),
                None,
                rows,
                tokens,
            ));
        }
        let mut recognition = Vec::new();
        // TODO(macOS/Windows ARM64): 提供对应的 PP-OCR 构建后开放模型下载。
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            recognition.push(self.render_ocr_engines(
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
