//! 快捷动作按类型覆盖，沿用通用排序。预览可用性与主面板共享。
use super::*;
use clipboard::model::actions::is_available;
use kwikpaste_core::settings::{ActionKind, ActionOverride, Display};

const KINDS: [(&str, ActionKind); 5] = [
    ("text", ActionKind::Text),
    ("url", ActionKind::Link),
    ("email", ActionKind::Email),
    ("image", ActionKind::Image),
    ("files", ActionKind::Files),
];

struct ActionEditor {
    content: Content,
    display: Display,
    kind: Option<ActionKind>,
    list: gpui::Entity<ChecklistDialog<ItemAction>>,
}

/// 只显示能用于当前类型的动作。全局仍给出所有按钮，普通文本样本仅展示其中可用的部分。
fn checklist(content: &Content, kind: Option<ActionKind>) -> ChecklistDialog<ItemAction> {
    let customized = content
        .action_overrides
        .iter()
        .find(|item| Some(item.kind) == kind);
    let order = customized.map_or(&content.item_action_order, |item| &item.order);
    let mut order = normalized_order(order, &Content::default().item_action_order);
    let enabled = customized.map_or(&content.item_actions, |item| &item.enabled);
    if let Some(kind) = kind {
        let sample = appearance_preview::action_item(kind);
        order.retain(|action| is_available(*action, &sample));
    }
    ChecklistDialog::new(order, enabled.clone())
}

impl ActionEditor {
    /// 切换类型之前收好当前页。没有修改的继承项不生成独立配置。
    fn draft(&self, cx: &App) -> Content {
        let mut content = self.content.clone();
        let list = self.list.read(cx);
        if list.edited {
            if let Some(kind) = self.kind {
                content.action_overrides.retain(|o| o.kind != kind);
                content.action_overrides.push(ActionOverride {
                    kind,
                    order: list.order.clone(),
                    enabled: list.selected(),
                });
            } else {
                content.item_action_order = list.order.clone();
                content.item_actions = list.selected();
            }
        }
        content
    }

    fn select(&mut self, kind: Option<ActionKind>, inherit: bool, cx: &mut Context<Self>) {
        self.content = self.draft(cx);
        if inherit {
            self.content
                .action_overrides
                .retain(|o| Some(o.kind) != kind);
        }
        self.kind = kind;
        let next = checklist(&self.content, kind);
        self.list.update(cx, |list, cx| {
            *list = next;
            cx.notify();
        });
        cx.notify();
    }
}

impl Render for ActionEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scope = self.kind;
        let current = KINDS
            .iter()
            .find(|(_, kind)| Some(*kind) == scope)
            .map_or("all", |(id, _)| *id);
        let mut options = vec![("all".into(), label("common"))];
        options.extend(KINDS.map(|(id, _)| (id.into(), i18n::t(&format!("clipboard:types.{id}")))));
        let owner = cx.entity().downgrade();
        let selector = choices::segmented(
            "action-scope",
            label("sample"),
            options,
            Some(current),
            false,
            Rc::new(move |value, _, cx| {
                let kind = KINDS
                    .iter()
                    .find(|(id, _)| *id == value)
                    .map(|(_, kind)| *kind);
                owner
                    .update(cx, |editor, cx| editor.select(kind, false, cx))
                    .ok();
            }),
            cx,
        );
        let custom = scope.is_some()
            && (self.list.read(cx).edited
                || self
                    .content
                    .action_overrides
                    .iter()
                    .any(|o| Some(o.kind) == scope));
        let enabled = self.list.read(cx).selected();
        let height = window.viewport_size().height / window.rem_size() * 16.;
        let preview = if height < 530. { 96. } else { 124. };
        let available = (height - preview - 236.).clamp(112., 336.);
        let mut display = self.display;
        display.image_max_height =
            display
                .image_max_height
                .min(if height < 530. { 38 } else { 64 });
        display.text_max_lines = display.text_max_lines.min(2);
        let sample = appearance_preview::action_example(
            scope.unwrap_or(ActionKind::Text),
            display,
            &enabled,
            window,
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap(space(2.))
            .child(selector)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .justify_center()
                    .h(rems(preview / 16.))
                    .child(sample),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(space(2.))
                    .kp_text(TextSize::Xs)
                    .text_color(theme::semantic(cx).text.secondary)
                    .child(div().flex_1().min_w_0().child(label(if scope.is_some() {
                        "actionHint"
                    } else {
                        "allActions"
                    })))
                    .when(custom, |bar| {
                        bar.child(
                            Button::new("inherit-actions", label("inherit"))
                                .link()
                                .xsmall()
                                .on_click(cx.listener(move |editor, _, _, cx| {
                                    editor.select(scope, true, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h(rems(available / 16.))
                    .child(self.list.clone()),
            )
    }
}

impl Preferences {
    pub(in crate::preferences::view) fn open_action_visibility(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.settings.clipboard.content.clone();
        let display = self.settings.clipboard.display;
        let editor = cx.new(|cx| {
            let list = cx.new(|_| checklist(&content, None));
            cx.observe(&list, |_, _, cx| cx.notify()).detach();
            ActionEditor {
                content,
                display,
                kind: None,
                list,
            }
        });
        self.design_dialog(
            i18n::t("preferences:schema.settings.actions.visible.title"),
            editor,
            |editor, this, cx| {
                this.design.action_kind = editor.kind;
                this.card_sample = appearance_preview::CardSample::Actions;
                let draft = editor.draft(cx);
                Some(json!({"clipboard":{"content":{
                    "itemActionOrder":draft.item_action_order,"itemActions":draft.item_actions,
                    "actionOverrides":draft.action_overrides,
                }}}))
            },
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_only_offer_actions_their_sample_can_use() {
        let all = Content::default();
        for (_, kind) in KINDS {
            let list = checklist(&all, Some(kind));
            assert_eq!(
                list.order.contains(&ItemAction::PastePath),
                kind == ActionKind::Files
            );
            assert_eq!(
                list.order.contains(&ItemAction::OpenLink),
                kind == ActionKind::Link
            );
            assert_eq!(
                list.order.contains(&ItemAction::SendEmail),
                kind == ActionKind::Email
            );
        }
    }
}
