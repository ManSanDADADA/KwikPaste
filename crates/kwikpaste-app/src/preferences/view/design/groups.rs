//! 只对正在查看的分组应用可选覆盖。未指定的项目跟随全局，无需复制整套设置。
use super::*;
use kwikpaste_core::settings::GroupView;

struct GroupEditor {
    groups: SelectState,
    current: String,
    drafts: Vec<GroupView>,
}

impl GroupEditor {
    fn current_view(&self) -> GroupView {
        self.drafts
            .iter()
            .find(|v| v.group_id == self.current)
            .cloned()
            .unwrap_or_else(|| GroupView {
                group_id: self.current.clone(),
                ..Default::default()
            })
    }

    fn set(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        let mut view = self.current_view();
        match key {
            "listDensity" => view.density = serde_json::from_value(json!(value)).ok(),
            "textMaxLines" => view.text_max_lines = value.parse().ok(),
            "imageMaxHeight" => view.image_max_height = value.parse().ok(),
            "fileMaxCount" => view.file_max_count = value.parse().ok(),
            "resetGroup" => view = GroupView::default(),
            _ => return,
        }
        self.drafts.retain(|v| v.group_id != self.current);
        if view.density.is_some()
            || view.text_max_lines.is_some()
            || view.image_max_height.is_some()
            || view.file_max_count.is_some()
        {
            self.drafts.push(view);
        }
        cx.notify();
    }

    fn row(
        &self,
        key: &'static str,
        value: Value,
        options: &[&str],
        cx: &Context<Self>,
    ) -> AnyElement {
        let current = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        let title = setting_title(key);
        let mut buttons = vec![("null".into(), label("follow"))];
        buttons.extend(options.iter().map(|value| {
            let name = match key {
                "listDensity" => i18n::t(&format!(
                    "preferences:schema.settings.appearance.listDensity.options.{value}"
                )),
                "imageMaxHeight" => format!("{value} px").into(),
                _ => SharedString::from(value.to_string()),
            };
            (SharedString::from(value.to_string()), name)
        }));
        let owner = cx.entity().downgrade();
        let control = choices::segmented(
            key,
            title.clone(),
            buttons,
            Some(&current),
            false,
            Rc::new(move |value, _, cx| {
                owner
                    .update(cx, |editor, cx| editor.set(key, value, cx))
                    .ok();
            }),
            cx,
        );
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(space(0.5))
            .kp_text(TextSize::Sm)
            .items_start()
            .child(title)
            .child(control)
            .into_any_element()
    }
}

impl Render for GroupEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.current_view();
        let height = window.viewport_size().height / window.rem_size() * 16.;
        div()
            .id("group-layout-fields")
            .flex()
            .flex_col()
            .gap(space(if height < 510. { 1. } else { 3. }))
            .max_h(rems((height - 140.).max(90.) / 16.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .gap(space(2.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Select::new(&self.groups).accessibility_label(label("group"))),
                    )
                    .child(
                        Button::new("group-global", label("resetGroup"))
                            .link()
                            .small()
                            .disabled(!self.drafts.iter().any(|v| v.group_id == self.current))
                            .on_click(cx.listener(|this, _, _, cx| this.set("resetGroup", "", cx))),
                    ),
            )
            .child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(theme::semantic(cx).text.secondary)
                    .child(label("groupViewHint")),
            )
            .child(self.row(
                "listDensity",
                json!(view.density),
                &["comfortable", "standard", "compact"],
                cx,
            ))
            .child(self.row(
                "textMaxLines",
                json!(view.text_max_lines),
                &["1", "2", "3", "4", "5"],
                cx,
            ))
            .child(self.row(
                "imageMaxHeight",
                json!(view.image_max_height),
                &["40", "64", "88", "100"],
                cx,
            ))
            .child(self.row(
                "fileMaxCount",
                json!(view.file_max_count),
                &["1", "2", "3", "4", "5"],
                cx,
            ))
    }
}

impl Preferences {
    pub(in crate::preferences::view) fn open_group_views(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = self.groups.first() else {
            toast::show(Toast::info(label("groupEmpty")), window, cx);
            self.open_group_manager(window, cx);
            return;
        };
        let current = first.id.clone();
        let options = self
            .groups
            .iter()
            .map(|g| SelectOption::new(g.id.clone(), g.name.clone()))
            .collect();
        let groups = SelectState::searchable(options, Some(&current), window, cx);
        let editor = cx.new(|cx| {
            groups
                .on_change(cx, |editor: &mut GroupEditor, value, cx| {
                    if let Some(value) = value {
                        editor.current = value.to_string();
                        cx.notify();
                    }
                })
                .detach();
            GroupEditor {
                groups,
                current,
                drafts: self.settings.clipboard.group_views.clone(),
            }
        });
        self.design_dialog(
            setting_title("groupViews"),
            editor,
            |editor, this, _| {
                let views: Vec<_> = editor
                    .drafts
                    .iter()
                    .filter(|v| this.groups.iter().any(|g| g.id == v.group_id))
                    .collect();
                Some(values::patch("clipboard.groupViews", json!(views)))
            },
            window,
            cx,
        );
    }
}
