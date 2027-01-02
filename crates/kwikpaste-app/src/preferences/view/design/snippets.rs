//! 快捷信息只在一个弹框内调整，提取总开关继续使用旧设置。
use super::*;
use kwikpaste_core::{
    clipboard::SnippetKind,
    settings::{SnippetPreferences, SnippetRows},
};

impl ChecklistItem for SnippetKind {
    fn glyph(self) -> (IconName, SharedString) {
        let (icon, key) = match self {
            Self::Link => (IconName::Link, "link"),
            Self::Email => (IconName::Mail, "email"),
            Self::Phone => (IconName::Smartphone, "phone"),
            Self::Time => (IconName::Clock, "time"),
            Self::Number => (IconName::ClipboardType, "number"),
            Self::Custom => (IconName::TextSelect, "custom"),
        };
        (icon, i18n::t(&format!("preview:snippets.kinds.{key}")))
    }
}

struct SnippetEditor {
    list: gpui::Entity<ChecklistDialog<SnippetKind>>,
    rows: SnippetRows,
    colors: bool,
    dots_only: bool,
    ordered: bool,
}

impl SnippetEditor {
    fn field(
        &self,
        id: &'static str,
        options: &[&str],
        selected: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = label(id);
        let owner = cx.entity().downgrade();
        let control = choices::segmented(
            id,
            title.clone(),
            options
                .iter()
                .map(|key| (SharedString::from(key.to_string()), label(key)))
                .collect(),
            Some(selected),
            false,
            Rc::new(move |value, _, cx| {
                owner
                    .update(cx, |editor, cx| {
                        match id {
                            "snippetRows" => {
                                editor.rows = match value {
                                    "two" => SnippetRows::Two,
                                    "preview" => SnippetRows::Preview,
                                    _ => SnippetRows::One,
                                }
                            }
                            "color" => {
                                editor.colors = value != "colorOff";
                                editor.dots_only = value == "colorDots";
                            }
                            "snippetOrder" => {
                                editor.ordered = value == "priorityOrder";
                                editor.list.update(cx, |list, _| list.moved = false);
                            }
                            _ => return,
                        }
                        cx.notify();
                    })
                    .ok();
            }),
            cx,
        );
        div()
            .flex()
            .flex_wrap()
            .gap(space(2.))
            .items_center()
            .justify_between()
            .kp_text(TextSize::Sm)
            .child(title)
            .child(control)
            .into_any_element()
    }
}

impl Render for SnippetEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = match self.rows {
            SnippetRows::One => "one",
            SnippetRows::Two => "two",
            SnippetRows::Preview => "preview",
        };
        let color = if !self.colors {
            "colorOff"
        } else if self.dots_only {
            "colorDots"
        } else {
            "colorFull"
        };
        let order = if self.ordered || self.list.read(cx).moved {
            "priorityOrder"
        } else {
            "originalOrder"
        };
        div()
            .flex()
            .flex_col()
            .gap(space(3.))
            .child(self.field("snippetRows", &["one", "two", "preview"], rows, cx))
            .child(self.field("color", &["colorOff", "colorDots", "colorFull"], color, cx))
            .child(self.field(
                "snippetOrder",
                &["originalOrder", "priorityOrder"],
                order,
                cx,
            ))
            .child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(theme::semantic(cx).text.secondary)
                    .child(label("snippetsHint")),
            )
            .child(self.list.clone())
    }
}

impl Preferences {
    pub(in crate::preferences::view) fn open_snippet_options(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display = self.settings.clipboard.display;
        let prefs = &self.settings.clipboard.snippets;
        let editor = cx.new(|cx| {
            let order = normalized_order(&prefs.priority, &SnippetPreferences::KINDS);
            let list = cx.new(|_| ChecklistDialog::new(order, prefs.enabled.clone()));
            cx.observe(&list, |_, _, cx| cx.notify()).detach();
            SnippetEditor {
                list,
                rows: display.snippet_rows,
                colors: display.quick_snippet_colors,
                dots_only: display.snippet_dots_only,
                ordered: !prefs.priority.is_empty(),
            }
        });
        self.design_dialog(
            i18n::t("preferences:schema.settings.paste.quickSnippetColors.title"),
            editor,
            |editor, this, cx| {
                this.card_sample = appearance_preview::CardSample::Meeting;
                let list = editor.list.read(cx);
                let order = if editor.ordered || list.moved {
                    list.order.as_slice()
                } else {
                    &[]
                };
                Some(json!({"clipboard": {
                    "snippets": {"enabled": list.selected(), "priority": order},
                    "display": {
                        "quickSnippetColors": editor.colors,
                        "snippetDotsOnly": editor.dots_only,
                        "snippetRows": editor.rows
                    }
                }}))
            },
            window,
            cx,
        );
    }
}
