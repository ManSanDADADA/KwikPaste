//! 列表里带回调的小部件：卡片的悬停快捷动作与复选框、页脚、多选栏、空态。

use std::sync::Arc;

use kwikpaste_core::settings::PanelAction;

use gpui::{
    AnyElement, Context, ElementId, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, radians,
};
use kwikpaste_ui::{
    Button, Checkbox, Glyph, Icon, IconButtonLook as Look, IconName, KpStyled as _, MenuItem,
    MenuTrigger, TooltipExt as _, icon_button,
    theme::{self, TextSize, radius, semantic::SemanticTokens, space},
};

use super::{ClipboardList, Effects};
use crate::{
    clipboard::model::{
        actions::{QuickAction, is_available, is_copy},
        empty_state::{category_key, empty_text},
        item::ListItem,
        shortcut,
    },
    i18n::{t, t_args, t_count},
    platform::window_drag::WindowDragArea as _,
};

/// 快捷动作的元素 ID、图标和文案键。偏好页和卡片共用，悬停时不再拼文案键。
fn action_meta(action: QuickAction) -> (&'static str, IconName, &'static str) {
    use QuickAction::*;

    match action {
        Paste => (
            "paste",
            IconName::ClipboardPaste,
            "clipboard:quickActions.paste",
        ),
        PastePlain => (
            "paste-plain",
            IconName::ClipboardType,
            "clipboard:quickActions.pastePlain",
        ),
        PastePath => (
            "paste-path",
            IconName::FileSymlink,
            "clipboard:quickActions.pastePath",
        ),
        Copy => ("copy", IconName::Copy, "clipboard:quickActions.copy"),
        CopyPlain => (
            "copy-plain",
            IconName::CopyCheck,
            "clipboard:quickActions.copyPlain",
        ),
        SplitWords => (
            "split-words",
            IconName::TextSelect,
            "clipboard:quickActions.splitWords",
        ),
        OpenLink => (
            "open-link",
            IconName::SquareArrowOutUpRight,
            "clipboard:quickActions.openLink",
        ),
        SendEmail => (
            "send-email",
            IconName::Mail,
            "clipboard:quickActions.sendEmail",
        ),
        Reveal => (
            "reveal",
            IconName::FolderOpen,
            "clipboard:quickActions.reveal",
        ),
        Note => ("note", IconName::NotebookPen, "clipboard:quickActions.note"),
        Star => ("star", IconName::Star, "clipboard:quickActions.star"),
        PinItem => (
            "pin-item",
            IconName::PushPin,
            "clipboard:quickActions.pinItem",
        ),
        Delete => ("delete", IconName::Trash, "clipboard:quickActions.delete"),
    }
}

pub(crate) fn quick_action_glyph(action: QuickAction) -> (IconName, SharedString) {
    let (_, icon, key) = action_meta(action);
    (icon, t(key))
}

/// 一个快捷动作按钮的图标、文案和颜色（1.x `resolveItemActionPresentation`）。
fn presentation(
    tokens: &SemanticTokens,
    action: QuickAction,
    item: &ListItem,
    copied: bool,
    favorite: f32,
) -> (IconName, SharedString, gpui::Hsla) {
    let color = match action {
        QuickAction::Copy | QuickAction::CopyPlain if copied => {
            return (
                IconName::CircleCheck,
                t("clipboard:quickActions.copySuccess"),
                tokens.status.success.solid,
            );
        }
        QuickAction::Star => {
            return (
                IconName::Star,
                t(if item.is_favorite {
                    "clipboard:quickActions.starActive"
                } else {
                    "clipboard:quickActions.star"
                }),
                kwikpaste_ui::motion::mix(
                    tokens.text.secondary,
                    tokens.status.warning.solid,
                    favorite,
                ),
            );
        }
        QuickAction::PinItem if item.is_pinned => {
            return (
                IconName::PushPin,
                t("clipboard:quickActions.pinItemActive"),
                tokens.text.primary,
            );
        }
        QuickAction::Note if item.note.is_some() => tokens.accent.text,
        QuickAction::Delete => tokens.status.danger.text,
        _ => tokens.text.secondary,
    };
    let (icon, label) = quick_action_glyph(action);
    (icon, label, color)
}

/// 只有序号随滚动变化。右栏只放多选入口，左栏另有快捷键和偏好设置。
pub(super) struct FooterTools(pub(super) gpui::WeakEntity<ClipboardList>);

impl gpui::Render for FooterTools {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = div().flex().flex_none().items_center().gap(space(1.));
        let Some(owner) = self.0.upgrade() else {
            return row;
        };
        let list = owner.read(cx);
        let hint = |action| {
            list.key_hints
                .then(|| shortcut::panel_hint(&list.settings.shortcuts, action))
                .flatten()
                .map(SharedString::from)
        };
        let button = |id: &'static str, icon, key, action| {
            icon_button(cx, id, Glyph::Icon(icon), t(key), hint(action), Look::Text)
        };
        let select = button(
            "footer-select",
            IconName::ListChecks,
            "clipboard:footer.select",
            PanelAction::SelectAll,
        )
        .when(list.model.total() == 0, |button| {
            button
                .opacity(theme::components(cx).quick_action.disabled_opacity)
                .cursor_default()
        })
        .on_click(window.listener_for(&owner, |list, _, _, cx| {
            if list.model.total() != 0 {
                list.enter_selection(cx);
            }
        }));

        row.child(select).when(!list.side, |row| {
            row.child(
                button(
                    "footer-shortcuts",
                    IconName::Keyboard,
                    "clipboard:footer.shortcuts",
                    PanelAction::ShowShortcuts,
                )
                .on_click(window.listener_for(&owner, |_, _, _, cx| {
                    cx.emit(super::ListIntent::ShowShortcuts)
                })),
            )
            .child(
                button(
                    "footer-preferences",
                    IconName::SettingLine,
                    "clipboard:footer.preferences",
                    PanelAction::OpenPreference,
                )
                .on_click(window.listener_for(&owner, |_, _, _, cx| {
                    cx.emit(super::ListIntent::OpenPreferences)
                })),
            )
        })
    }
}

/// 浏览与多选共用同一高度和基线，切换时列表不移动。
fn footer() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .h(space(9.))
        .items_center()
        .justify_between()
        .gap(space(2.))
        .px(space(3.))
}

impl ClipboardList {
    /// 卡片悬停时显示的一排快捷动作（20 px 图标按钮）。按下与点击都不再冒泡给卡片，
    /// 免得触发选中、单击粘贴或双击粘贴。
    pub(super) fn quick_actions(
        &self,
        item: &Arc<ListItem>,
        mut actions: Vec<QuickAction>,
        can_delete: bool,
        effects: Effects,
        available: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let disabled_opacity = theme::components(cx).quick_action.disabled_opacity;
        let limit = crate::clipboard::model::actions::action_limit(available, actions.len());
        let extra = actions.split_off(limit);
        let buttons = actions.into_iter().enumerate().map(|(index, action)| {
            // 受删除保护：删除按钮留在原位置灰，提示里说明原因。
            let protected = action == QuickAction::Delete && !can_delete;
            let copied = is_copy(action)
                && self
                    .copied
                    .as_ref()
                    .is_some_and(|(id, copied)| *id == item.id && *copied == action);
            let (icon, label, color) = presentation(tokens, action, item, copied, effects.favorite);
            let hover_color = if color == tokens.text.secondary {
                tokens.text.primary
            } else {
                color
            };
            let hover = if action == QuickAction::Delete {
                tokens.status.danger.subtle
            } else {
                tokens.fill.default
            };
            let scale = effects.action_scale(index)
                * if action == QuickAction::Star {
                    effects.star_scale
                } else {
                    1.
                };
            let button = div()
                .flex()
                .flex_none()
                .size(space((20.) / 4.))
                .items_center()
                .justify_center()
                .rounded(radius::SM)
                .text_color(color)
                .child(
                    Icon::new(icon)
                        .size(TextSize::Sm.font_size())
                        .when(scale != 1., |icon| icon.scale(scale))
                        .when(action == QuickAction::PinItem, |icon| {
                            icon.rotate(radians(-std::f32::consts::FRAC_PI_4))
                        }),
                );
            // 移出即撤销命中、读屏角色和提示，淡出的残影不能拦截下一次点击。
            if self.hovered.as_ref() != Some(&item.id) {
                return button
                    .when(protected, |button| button.opacity(disabled_opacity))
                    .into_any_element();
            }
            let item = item.clone();
            button
                .id(ElementId::Name(action_meta(action).0.into()))
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .map(|button| {
                    if protected {
                        button.cursor_default().opacity(disabled_opacity)
                    } else {
                        button
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover).text_color(hover_color))
                            .active(move |style| style.bg(tokens.fill.pressed))
                    }
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |list, _, window, cx| {
                    cx.stop_propagation();
                    if !protected {
                        list.run_quick_action(item.clone(), action, window, cx);
                    }
                }))
                .kp_tooltip(if protected {
                    t("clipboard:selection.protected")
                } else {
                    label
                })
                .into_any_element()
        });

        div()
            .flex()
            .items_center()
            .gap(space((2.) / 4.))
            .children(buttons)
            .when(!extra.is_empty(), |row| {
                let list = cx.entity().downgrade();
                let source = item.clone();
                let owner = source.id.clone();
                let button = div()
                    .id("more-actions-button")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(space(5.))
                    .rounded(radius::SM)
                    .text_color(tokens.text.secondary)
                    .cursor_pointer()
                    .hover(|style| style.bg(tokens.fill.default))
                    .role(gpui::Role::Button)
                    .aria_label(t("clipboard:moreActions"))
                    .child(Icon::new(IconName::Ellipsis).size(TextSize::Sm.font_size()));
                row.child(
                    MenuTrigger::new("more-actions")
                        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                        .child(button)
                        .dropdown_with_open_change(
                            move |_, _| {
                                extra
                                    .iter()
                                    .map(|&action| {
                                        let (icon, label, _) = presentation(
                                            tokens,
                                            action,
                                            &source,
                                            false,
                                            effects.favorite,
                                        );
                                        let list = list.clone();
                                        let id = source.id.clone();
                                        let entry = MenuItem::new(label, move |window, cx| {
                                            list.update(cx, |list, cx| {
                                                list.run_overflow_action(&id, action, window, cx);
                                            })
                                            .ok();
                                        })
                                        .icon(icon);
                                        if action == QuickAction::Delete {
                                            entry.disabled(!can_delete).danger().into()
                                        } else {
                                            entry.into()
                                        }
                                    })
                                    .collect()
                            },
                            cx.listener(move |list, open: &bool, _, cx| {
                                if *open {
                                    list.overflow_owner = Some(owner.clone());
                                } else if list.overflow_owner.as_ref() == Some(&owner) {
                                    list.overflow_owner = None;
                                }
                                cx.notify();
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    /// 菜单打开期间可能有同步或分组变更。执行前按当前记录检查动作和删除保护。
    fn run_overflow_action(
        &mut self,
        id: &str,
        action: QuickAction,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.model.find(id) else {
            return;
        };
        if self.selecting()
            || !is_available(action, item)
            || (action == QuickAction::Delete && !self.can_delete(item.is_favorite, item.is_pinned))
        {
            return;
        }
        self.run_quick_action(item.clone(), action, window, cx);
    }

    /// 多选时卡片上的复选框；受删除保护的记录不可选（1.x `disabled={!canDelete}`）。
    pub(super) fn checkbox(&self, item: &ListItem, can_delete: bool) -> AnyElement {
        Checkbox::new(ElementId::Name(format!("check-{}", item.id).into()))
            .checked(self.selection.is_checked(&item.id))
            .disabled(!can_delete)
            .accessibility_label(t("clipboard:footer.select"))
            .into_any_element()
    }

    /// 空列表：按筛选条件给出 16 种提示之一。
    pub(super) fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let filter = self.filter();
        let text = empty_text(filter);
        let category = text.category.map(|kind| t(category_key(kind)));
        let group = filter.group_id.as_ref().map(|id| {
            self.groups
                .iter()
                .find(|group| group.id == *id)
                .map(|group| SharedString::from(group.name.to_string()))
                .unwrap_or_else(|| t("clipboard:empty.groupFallback"))
        });
        let mut args: Vec<(&str, &str)> = Vec::new();
        if text.searching {
            args.push(("keyword", &filter.keyword));
        }
        if let Some(category) = &category {
            args.push(("category", category));
        }
        if let Some(group) = &group {
            args.push(("group", group));
        }

        // 图标放在浅灰圆底里；整组略高于正中（底部留白），视觉上才显得居中。
        let icon = if text.searching {
            IconName::Search
        } else if text.filtered {
            IconName::ListFilter
        } else if filter.favorites() {
            IconName::Star
        } else if group.is_some() {
            IconName::Folder
        } else {
            IconName::Inbox
        };

        // 右栏的分组是它的页签，不算筛选。
        let clearable = filter.searching()
            || !filter.search.is_empty()
            || filter.category.is_some()
            || (filter.group_id.is_some() && !self.side);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(space((12.) / 4.))
            .px(space((24.) / 4.))
            .pb(space((40.) / 4.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size(space((48.) / 4.))
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(tokens.fill.subtle)
                    .child(
                        Icon::new(icon)
                            .size(space((24.) / 4.))
                            .color(tokens.text.muted),
                    ),
            )
            .child(
                div()
                    .max_w(space((280.) / 4.))
                    .kp_text(TextSize::Sm)
                    .text_color(tokens.text.muted)
                    .text_center()
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(t_args(text.key, &args)),
            )
            .when(clearable, |column| {
                column.child(
                    Button::new("empty-clear-filters", t("clipboard:empty.clearFilters"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(super::ListIntent::ClearFilters);
                        })),
                )
            })
            .into_any_element()
    }

    /// 页脚：左侧当前项序号与总条数，右侧多选入口、快捷键列表和偏好设置（1.x `Footer.tsx`）；
    /// 多选时换成多选栏。
    pub(super) fn render_footer(&mut self, progress: f32, cx: &mut Context<Self>) -> AnyElement {
        if self.selection.active() {
            return self.render_selection_bar(cx);
        }

        let tokens = theme::semantic(cx);
        let total = i64::try_from(self.model.total()).unwrap_or(i64::MAX);
        if self.model.loaded_initial() || self.footer_status.is_empty() {
            self.footer_status = if total == 0 {
                t_count("clipboard:footer.total", total, &[])
            } else {
                let index = (self.controller.active_index(&self.model) + 1).to_string();
                t_count("clipboard:footer.position", total, &[("index", &index)])
            };
        }
        // 空态、按键提示及进场动画需要当帧更新。平时只缓存固定尺寸的按钮，页码仍随列表更新。
        let tools = self.footer_tools.clone();
        let tools = if total == 0 || self.key_hints || progress < 1. {
            tools.into_any_element()
        } else {
            let size = theme::control_height::SM;
            let width = if self.side {
                size
            } else {
                size * 3. + space(2.)
            };
            tools
                .cached(
                    gpui::StyleRefinement::default()
                        .flex_none()
                        .w(width)
                        .h(size),
                )
                .into_any_element()
        };

        footer()
            .when(progress < 1., |row| {
                row.opacity(theme::components(cx).entrance.footer.at(progress))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .window_drag_area()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.muted)
                    .child(div().min_w_0().truncate().child(self.footer_status.clone())),
            )
            .child(tools)
            .into_any_element()
    }

    /// 多选栏（1.x `SelectionBar.tsx`）：左侧已选条数或操作提示，右侧全选、粘贴、删除、取消。
    fn render_selection_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let count = self.selection.count();
        let busy = self.selection.busy();
        let exit_label = shortcut::panel_display(
            &self.settings.shortcuts,
            PanelAction::ClosePreviewFilterWindow,
        )
        .map_or_else(
            || t("clipboard:selection.exit"),
            |key| t_args("clipboard:selection.exitWithKey", &[("key", &key)]),
        );
        let status = if count > 0 {
            t_count(
                "clipboard:selection.selected",
                i64::try_from(count).unwrap_or(i64::MAX),
                &[],
            )
        } else {
            t("clipboard:selection.hint")
        };
        let toggle_label = if self.selection.all_checked() {
            t("clipboard:selection.clear")
        } else {
            t("clipboard:selection.selectAll")
        };

        footer()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .child(status),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space(1.))
                    .child(
                        Button::new("selection-toggle-all", toggle_label)
                            .small()
                            .ghost()
                            .disabled(busy)
                            .when_some(
                                shortcut::panel_display(
                                    &self.settings.shortcuts,
                                    PanelAction::SelectAll,
                                ),
                                |button, hint| button.tooltip(hint),
                            )
                            .on_click(cx.listener(|list, _, window, cx| {
                                list.toggle_all(window, cx);
                            })),
                    )
                    .child(
                        Button::new("selection-paste", t("clipboard:selection.paste"))
                            .small()
                            .primary()
                            .disabled(busy || count == 0)
                            .on_click(cx.listener(|list, _, _, cx| list.paste_checked(cx))),
                    )
                    .child(
                        Button::new("selection-delete", t("clipboard:selection.delete"))
                            .small()
                            .danger_outline()
                            .disabled(busy || count == 0)
                            .when_some(
                                shortcut::panel_display(
                                    &self.settings.shortcuts,
                                    PanelAction::DeleteSelected,
                                ),
                                |button, hint| button.tooltip(hint),
                            )
                            .on_click(cx.listener(|list, _, window, cx| {
                                list.delete_checked(window, cx);
                            })),
                    )
                    .child(
                        Button::icon("selection-exit", IconName::Close, exit_label)
                            .small()
                            .on_click(cx.listener(|list, _, _, cx| list.exit_selection(cx))),
                    ),
            )
            .into_any_element()
    }
}
