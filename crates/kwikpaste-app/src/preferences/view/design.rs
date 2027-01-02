//! 外观页的控件、撤销和按页签重置。所有修改沿用设置页的保存与错误反馈。
use super::*;
use gpui::AnyElement;
use kwikpaste_core::settings::{CustomListLayout, ListDensity, ListLayout};
use kwikpaste_ui::{MenuEntry, MenuItem};
use serde_json::Value;

mod actions;
mod groups;
mod snippets;

pub(super) fn label(key: &str) -> SharedString {
    i18n::t(&format!("preferences:design.{key}"))
}

fn setting_title(id: &str) -> SharedString {
    i18n::t(&format!(
        "preferences:schema.settings.appearance.{id}.title"
    ))
}

#[derive(Default)]
pub(super) struct DesignState {
    pub(super) preview_hidden: bool,
    pub(super) action_kind: Option<kwikpaste_core::settings::ActionKind>,
    pub(super) return_offset: Option<gpui::Point<gpui::Pixels>>,
    undo: Value,
}

/// 仅保留这次真正编辑的键，避免撤销时覆盖其它页面或另一台设备刚同步的选择。
fn original_fields(base: &Value, changed: &Value) -> Option<Value> {
    if let (Some(source), Some(keys)) = (base.as_object(), changed.as_object()) {
        let values: serde_json::Map<_, _> = keys
            .iter()
            .filter_map(|(key, next)| {
                let previous = original_fields(source.get(key)?, next)?;
                Some((key.clone(), previous))
            })
            .collect();
        return (!values.is_empty()).then_some(Value::Object(values));
    }
    (base != changed).then(|| base.clone())
}

impl DesignState {
    /// 只记住当前页签中实际修改的字段，连续调整同一项始终保留第一次修改前的值。
    pub(super) fn remember(&mut self, settings: &Value, section: usize, patch: &Value) {
        let previous = section_values(settings, section, Some(patch));
        if previous.as_object().is_none_or(|map| map.is_empty()) {
            return;
        }
        self.undo = if self.undo.is_object() {
            values::merge(previous, std::mem::take(&mut self.undo))
        } else {
            previous
        };
    }
}

/// 撤销和恢复默认值共用页签的字段范围，弹窗管理的子项也随所在页签重置。
fn section_values(snapshot: &Value, id: usize, changes: Option<&Value>) -> Value {
    let Some(section) = schema::tabs(false)
        .iter()
        .find(|tab| tab.id == TabId::Appearance)
        .and_then(|tab| tab.sections.get(id))
    else {
        return json!({});
    };
    let extra: &[&str] = match section.id {
        "layout" => &["clipboard.display.customLayout"],
        "cards" => &[
            "clipboard.content.itemActionOrder",
            "clipboard.content.actionOverrides",
            "clipboard.snippets",
            "clipboard.display.snippetRows",
            "clipboard.display.snippetDotsOnly",
        ],
        _ => &[],
    };
    section
        .settings
        .iter()
        .filter_map(|row| row.path)
        .chain(extra.iter().copied())
        .filter_map(|path| {
            let current = values::get(snapshot, path)?;
            let value = match changes {
                Some(patch) => original_fields(current, values::get(patch, path)?)?,
                None => current.clone(),
            };
            Some(values::patch(path, value))
        })
        .fold(json!({}), values::merge)
}

impl Preferences {
    /// 编辑期间只操作弹框自身的草稿，保存一次提交，Esc 和取消不写设置。
    pub(super) fn design_dialog<V: Render + 'static>(
        &self,
        title: SharedString,
        editor: gpui::Entity<V>,
        save: impl Fn(&V, &mut Preferences, &App) -> Option<Value> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = editor.clone();
        let answer = form_dialog(
            DialogSpec::new(title)
                .ok_text(i18n::t("common:actions.save"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| content.clone().into_any_element(),
            window,
            cx,
        );
        let owner = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if answer.await.unwrap_or(false) {
                    owner
                        .update(cx, |this, cx| {
                            if let Some(patch) = save(editor.read(cx), this, cx) {
                                this.apply_patch(patch, cx);
                            }
                        })
                        .ok();
                }
            })
            .detach();
    }

    pub(super) fn design_description(
        &self,
        setting: &Setting,
        original: SharedString,
        cx: &App,
    ) -> SharedString {
        let display = self.settings.clipboard.display;
        let count = |key: &str, n: usize| {
            i18n::t_count(&format!("preferences:design.{key}"), n as i64, &[])
        };
        match setting.id {
            "appearance.material" => {
                crate::platform::material::fallback_reason(self.settings.appearance.material, cx)
                    .map(i18n::t)
                    .unwrap_or(original)
            }
            "appearance.groupBar" if display.layout == ListLayout::Split => label("splitBar"),
            "appearance.headerRow" => {
                use kwikpaste_core::settings::TimeFormat;
                let layout = clipboard::model::layout::LayoutSpec::from_settings(&display);
                let mut fields = Vec::new();
                if layout.show_source {
                    fields.push(label("source"));
                }
                if layout.show_type {
                    fields.push(label("kind"));
                }
                match layout.time {
                    TimeFormat::Exact => fields.push(label("exactTime")),
                    TimeFormat::Relative => fields.push(label("relativeTime")),
                    TimeFormat::Hidden => {}
                }
                if fields.is_empty() {
                    return label("marksOnly");
                }
                let row = if layout.header_row {
                    "separate"
                } else {
                    "inline"
                };
                let position = i18n::t(&format!(
                    "preferences:schema.settings.appearance.headerRow.options.{row}"
                ));
                fields.insert(0, position);
                fields
                    .iter()
                    .map(|part| part.as_ref())
                    .collect::<Vec<_>>()
                    .join(" · ")
                    .into()
            }
            "paste.quickSnippetColors" => {
                use kwikpaste_core::settings::SnippetRows;
                let lines = label(match display.snippet_rows {
                    SnippetRows::One => "one",
                    SnippetRows::Two => "two",
                    SnippetRows::Preview => "preview",
                });
                let color = if !display.quick_snippet_colors {
                    "colorOff"
                } else if display.snippet_dots_only {
                    "colorDots"
                } else {
                    "colorFull"
                };
                format!(
                    "{} · {lines} · {}",
                    count(
                        "snippetKinds",
                        self.settings.clipboard.snippets.enabled.len()
                    ),
                    label(color)
                )
                .into()
            }
            "appearance.listDensity" => {
                let layout = clipboard::model::layout::LayoutSpec::from_settings(&display);
                let spacing = i18n::t_args(
                    "preferences:design.spacing",
                    &[
                        ("gap", &layout.item_gap.to_string()),
                        ("padding", &layout.card_padding_y.to_string()),
                    ],
                );
                let estimate = count(
                    "densitySummary",
                    (420. / layout.placeholder_height()).floor() as usize,
                );
                format!("{spacing}\n{estimate}").into()
            }
            "appearance.groupViews" => {
                if self.groups.is_empty() {
                    label("groupEmpty")
                } else {
                    count("groupViewCount", self.settings.clipboard.group_views.len())
                }
            }
            "actions.visible" => {
                let content = &self.settings.clipboard.content;
                if content.action_overrides.is_empty() {
                    count("enabledActions", content.item_actions.len())
                } else {
                    count("overrideActions", content.action_overrides.len())
                }
            }
            _ => original,
        }
    }

    /// 关联项只链接到原来的编辑位置。用同一个返回入口恢复卡片页的示例和滚动位置。
    pub(super) fn related_cards(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = |on: bool| label(if on { "on" } else { "off" });
        let clipboard = &self.settings.clipboard;
        let rules = clipboard
            .custom_rules
            .iter()
            .filter(|rule| rule.enabled)
            .count();
        let mut links = vec![
            ("original", enabled(clipboard.content.show_original_preview)),
            (
                "matchRules",
                i18n::t_args(
                    "preferences:design.ruleCount",
                    &[("count", &rules.to_string())],
                ),
            ),
        ];
        if extensions::installed("translate", cx) {
            links.push((
                "translations",
                enabled(self.settings.extensions.translate.show_on_cards),
            ));
        }
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_x(space(3.))
            .gap_y(space(1.))
            .px(space(5.))
            .py(space(2.))
            .children(links.into_iter().map(|(key, status)| {
                let title = format!("{} · {status}", label(key));
                Button::new(key, title)
                    .link()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let offset = this.scroll.offset();
                        match key {
                            "original" => this.navigate_to(
                                TabId::Window,
                                Some("appearance.showOriginalPreview"),
                                window,
                                cx,
                            ),
                            "matchRules" => {
                                this.navigate_to(TabId::Organize, Some("customRules"), window, cx);
                                this.open_settings_detail("customRules", window, cx);
                            }
                            "translations" => {
                                this.open_extension_page("translate".into(), window, cx)
                            }
                            _ => return,
                        }
                        this.design.return_offset = Some(offset);
                    }))
            }))
            .into_any_element()
    }

    /// 常用图片高度和数值框指向同一字段。保留正在对照的长图或透明图。
    pub(super) fn image_height(
        &self,
        input: NumberInput,
        state: &NumberInputState,
        disabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let current = state.clamped(cx).to_string();
        let owner = cx.entity().downgrade();
        let sizes = [
            ("40", "smallImage"),
            ("64", "mediumImage"),
            ("100", "largeImage"),
        ];
        let options = sizes.map(|(id, name)| (id.into(), label(name))).to_vec();
        let presets = choices::segmented(
            "image-height-presets",
            label("imageQuick"),
            options,
            Some(&current),
            disabled,
            Rc::new(move |value, window, cx| {
                let Ok(height) = value.parse::<u16>() else {
                    return;
                };
                owner
                    .update(cx, |this, cx| {
                        if !this.card_sample.is_image() {
                            this.card_sample = appearance_preview::CardSample::Image;
                        }
                        if let Some(input) = this.number_inputs.get("appearance.imageMaxHeight") {
                            input.set_value(u64::from(height), window, cx);
                        }
                        this.update("clipboard.display.imageMaxHeight", json!(height), cx);
                        cx.notify();
                    })
                    .ok();
            }),
            cx,
        );
        div()
            .flex()
            .flex_wrap()
            .max_w_full()
            .gap(space(2.))
            .items_center()
            .child(presets)
            .child(input)
            .into_any_element()
    }

    /// 用户已经留过自定义值时，点击「自定义」恢复存档，另提供从当前间距开始的入口。
    pub(super) fn density_seed_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let display = self.settings.clipboard.display;
        if display.density == ListDensity::Custom
            || display.custom_layout == CustomListLayout::default()
        {
            return None;
        }
        let preset = display.spacing();
        Some(
            Button::new("tune-density", label("fineTune"))
                .xsmall()
                .link()
                .tooltip(label("restoreCustom"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_patch(
                        json!({"clipboard":{"display":{"density":"custom","customLayout":preset}}}),
                        cx,
                    );
                }))
                .into_any_element(),
        )
    }

    pub(super) fn accent_choices(&self, setting: &Setting, cx: &mut Context<Self>) -> AnyElement {
        let swatches = theme::components(cx).accent_swatches;
        let tokens = theme::semantic(cx);
        let current = json!(self.settings.appearance.accent);
        div()
            .id("appearance-accent")
            .flex()
            .items_center()
            .gap(space(1.5))
            .role(Role::RadioGroup)
            .aria_label(text::setting_title(setting))
            .children(text::options(setting).into_iter().zip(swatches).map(
                |((key, name), color)| {
                    let checked = current.as_str() == Some(key.as_ref());
                    div()
                        .id(format!("accent-{key}"))
                        .role(Role::RadioButton)
                        .tab_index(0)
                        .aria_label(name.clone())
                        .aria_selected(checked)
                        .kp_tooltip(name)
                        .cursor_pointer()
                        .size(space(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(if checked { color } else { theme::transparent() })
                        .hover(|s| s.bg(tokens.fill.hover))
                        .focus_visible(|s| s.border_color(tokens.border.strong))
                        .child(
                            div()
                                .size(space(5.5))
                                .rounded_full()
                                .bg(color)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(checked, |dot| {
                                    dot.child(
                                        Icon::new(IconName::Check)
                                            .size(space(3.5))
                                            .color(tokens.text.on_accent),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update("appearance.accent", json!(key.as_ref()), cx)
                        }))
                },
            ))
            .into_any_element()
    }

    /// 页签右键菜单保留预览开关、撤销与当前页签的重置操作。
    pub(super) fn appearance_tab_menu(&self, entity: WeakEntity<Self>) -> Vec<MenuEntry> {
        let owner = entity.clone();
        let preview = MenuItem::new(
            label(if self.design.preview_hidden {
                "showPreview"
            } else {
                "hidePreview"
            }),
            move |_, cx| {
                owner
                    .update(cx, |this, cx| {
                        this.design.preview_hidden = !this.design.preview_hidden;
                        this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                        cx.notify();
                    })
                    .ok();
            },
        )
        .icon(if self.design.preview_hidden {
            IconName::Eye
        } else {
            IconName::EyeOff
        })
        .into();
        let owner = entity.clone();
        let undo = MenuItem::new(label("undo"), move |_, cx| {
            owner
                .update(cx, |this, cx| {
                    let mut patch = std::mem::take(&mut this.design.undo);
                    // 调整期间可能已经在管理页删除了分组或移除了应用字体。
                    if let Some(Value::Array(views)) = patch.pointer_mut("/clipboard/groupViews") {
                        views.retain(|view| {
                            view["groupId"]
                                .as_str()
                                .is_some_and(|id| this.groups.iter().any(|group| group.id == id))
                        });
                    }
                    if let Some(Value::String(family)) = patch.pointer_mut("/appearance/fontFamily")
                        && family == kwikpaste_updater::misans::FAMILY
                        && !this.misans_installed(cx)
                    {
                        family.clear();
                    }
                    if patch.is_object() {
                        this.apply_patch(patch, cx);
                    }
                    this.design.undo = Value::Null;
                })
                .ok();
        })
        .disabled(!self.design.undo.is_object())
        .icon(IconName::Undo)
        .into();
        let reset = MenuItem::new(label("resetTab"), move |_, cx| {
            entity
                .update(cx, |this, cx| {
                    this.apply_patch(
                        section_values(
                            &values::to_json(&Settings::default()),
                            this.appearance_section,
                            None,
                        ),
                        cx,
                    );
                })
                .ok();
        })
        .into();
        vec![preview, undo, reset]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_only_restores_fields_edited_in_this_session() {
        let mut settings = values::to_json(&Settings::default());
        let mut state = DesignState::default();
        state.remember(
            &settings,
            2,
            &json!({"clipboard":{"display":{"textMaxLines":1}}}),
        );
        settings["clipboard"]["display"]["textMaxLines"] = json!(1);
        state.remember(
            &settings,
            2,
            &json!({"clipboard":{"display":{"textMaxLines":5,"fileMaxCount":4}}}),
        );
        state.remember(&settings, 0, &json!({"appearance":{"presets":[]}}));
        assert_eq!(
            state.undo,
            json!({"clipboard":{"display":{"textMaxLines":3,"fileMaxCount":3}}})
        );
    }

    #[test]
    fn tab_reset_only_includes_the_settings_for_that_tab() {
        let defaults = values::to_json(&Settings::default());
        assert!(
            section_values(&defaults, 0, None)
                .pointer("/clipboard/display/density")
                .is_none()
        );
        assert!(
            section_values(&defaults, 1, None)
                .pointer("/clipboard/display/information")
                .is_none()
        );
        assert!(
            section_values(&defaults, 2, None)
                .pointer("/clipboard/content/actionOverrides")
                .is_some()
        );
        for section in 0..3 {
            let patch = section_values(&defaults, section, None);
            assert!(patch.pointer("/appearance/presets").is_none());
            assert!(patch.pointer("/clipboard/content/autoPaste").is_none());
            assert!(patch.pointer("/clipboard/history").is_none());
            assert!(patch.get("shortcuts").is_none());
        }
    }
}
