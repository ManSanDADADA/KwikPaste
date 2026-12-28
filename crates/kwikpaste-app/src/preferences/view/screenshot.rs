//! 截图设置：存入历史、工具栏布局、快捷键、翻译设置摘要和需要的扩展。

use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div,
};
use kwikpaste_core::settings::ScreenshotToolbarLayout;
use kwikpaste_ui::{
    Button, KpStyled as _,
    theme::{self, TextSize, space},
};
use kwikpaste_updater::extensions::ExtensionStatus;

use super::{
    Preferences, choices, extensions, extensions::Action, ocr_engine::busy,
    ocr_engine::screenshot_needs_system, section_block, setting_row, text, translate,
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
        if kwikpaste_core::extensions::PP_OCR {
            recognition.push(self.render_ocr_engines(
                kwikpaste_core::extensions::OcrTarget::Screenshot,
                &statuses,
                cx,
            ));
        }
        if !kwikpaste_core::extensions::PP_OCR || screenshot_needs_system(&statuses) {
            recognition.push(self.required_extension(
                "ocr",
                &statuses,
                key("recognition"),
                [
                    key("recognitionSystem"),
                    key("recognitionDisabled"),
                    key("recognitionMissing"),
                ],
                cx,
            ));
        }

        let translation = self.required_extension(
            "translate",
            &statuses,
            key("translate"),
            [
                translate::summary(&self.settings),
                key("translateDisabled"),
                key("translateMissing"),
            ],
            cx,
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

    /// 截图依赖的另一个扩展：装了就能打开它的页面，没装就在这里安装。
    /// `descriptions` 依次是已启用、已停用、未安装时的说明。
    fn required_extension(
        &self,
        id: &'static str,
        statuses: &[ExtensionStatus],
        title: SharedString,
        [ready, disabled, missing]: [SharedString; 3],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = statuses.iter().find(|status| status.id == id);
        let (description, control) =
            if let Some(installed) = status.and_then(|status| status.installed.as_ref()) {
                let open = Button::new(format!("screenshot-{id}-open"), key("extensionOpen"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_extension_page(id.to_owned(), window, cx);
                    }));
                (if installed.enabled { ready } else { disabled }, open)
            } else if !self.settings.general.offline_mode
                && status.is_some_and(|status| status.catalog.is_some() && !busy(status))
            {
                let install = Button::new(
                    format!("screenshot-install-{id}"),
                    i18n::t("preferences:extensions.install"),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_extension_action(id.to_owned(), Action::Install, window, cx);
                }));
                (missing, install)
            } else {
                let view = Button::new(
                    format!("screenshot-view-{id}"),
                    text::tab_title(schema::TabId::Extensions),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.navigate_to(schema::TabId::Extensions, None, window, cx);
                }));
                (missing, view)
            };
        setting_row(
            id == "ocr" && !kwikpaste_core::extensions::PP_OCR,
            title,
            description,
            Some(control.into_any_element()),
            theme::semantic(cx),
        )
    }
}
