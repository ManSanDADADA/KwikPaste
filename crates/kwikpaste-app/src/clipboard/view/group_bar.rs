//! 头部下方的分组栏（1.x `Group.tsx`）：范围（全部 / 收藏）、分类（文本 / 图片 / 文件 / 链接）和自定义分组。
//!
//! - 「全部」之后的收藏和分类按偏好 `clipboard.window.groupBar` 显示和排序，相邻的范围与分类之间加分隔线；
//! - 范围始终有一个选中；分类、自定义分组再点一次取消，点「全部」也一起取消；
//! - 隐藏的分组不出现在栏上；放不下的自定义分组收进“更多”菜单；
//! - 自定义分组右键可以编辑、隐藏、删除；新增、编辑、管理分组的弹框由主窗口打开（`group_dialogs`）；
//! - 双栏布局拆成两条：左栏只有分类，右栏是「收藏」加自定义分组的页签（始终有一个选中）。

use std::sync::Arc;

use gpui::{
    AnyElement, Context, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use kwikpaste_core::settings::GroupBarEntry;
use kwikpaste_ui::{
    Glyph, IconButtonLook as Look, IconName, KpStyled as _, MenuEntry, MenuItem, MenuTrigger,
    context_menu, group_icon_path, icon_button, motion, separator,
    theme::{self, space},
};

use crate::{
    clipboard::{
        model::filter::{Category, ListFilter, Range, bar_categories, entry_category},
        source::Group,
    },
    i18n::t,
    platform::window_drag::WindowDragArea as _,
};

/// 按钮、栏内留白及分隔线（含左右边距）的设计宽度，按 16 px 的 rem 基准换算。
const BUTTON: f32 = 24.;
const PADDING: f32 = 12.;
const SEPARATOR: f32 = 1. + 2. * 4.;
const MIN_GAP: f32 = 3.;
const MAX_GAP: f32 = 5.;

/// 分组栏放哪些按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarMode {
    /// 单栏：范围、分类、自定义分组。
    Full,
    /// 双栏的左栏：只有分类。
    Categories,
    /// 双栏的右栏：收藏和自定义分组。
    Side,
}

/// 分组栏发给主窗口的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupBarEvent {
    SelectRange(Range),
    ToggleCategory(Category),
    ToggleGroup(Arc<str>),
    EditGroup(Group),
    HideGroup(Group),
    DeleteGroup(Group),
    NewGroup,
    ManageGroups,
}

pub struct GroupBar {
    mode: BarMode,
    entries: Vec<GroupBarEntry>,
    groups: Vec<Group>,
    range: Range,
    category: Option<Category>,
    group_id: Option<Arc<str>>,
    hints: bool,
    width: f32,
    show_label: bool,
}

impl EventEmitter<GroupBarEvent> for GroupBar {}

/// 两端保留相同内边距。先按最小间距计算能完整放下多少个自定义分组，再把余量分给
/// 按钮间距和末端拖动区。新增与更多共享一个槽位，切换时保持靠右对齐。
fn bar_layout(width: f32, buttons: usize, separators: usize, groups: usize) -> (usize, f32) {
    let fixed = PADDING * 2. + (buttons + 1) as f32 * BUTTON + separators as f32 * SEPARATOR;
    let gaps = (buttons + separators + 1) as f32;
    let room = (width - fixed - gaps * MIN_GAP).max(0.);
    let inline = groups.min((room / (BUTTON + MIN_GAP)).floor() as usize);
    let gap = (width - fixed - inline as f32 * BUTTON) / (gaps + inline as f32);

    (inline, gap.clamp(MIN_GAP, MAX_GAP))
}

/// 内置按钮的图标和文案，偏好设置里的分组栏管理也用。
pub(crate) fn entry_glyph(entry: GroupBarEntry) -> (IconName, SharedString) {
    let (icon, key) = match entry {
        GroupBarEntry::Favorite => (IconName::GroupFavorite, "favorite"),
        GroupBarEntry::Text => (IconName::GroupText, "text"),
        GroupBarEntry::Image => (IconName::GroupImage, "image"),
        GroupBarEntry::Files => (IconName::GroupFiles, "files"),
        GroupBarEntry::Link => (IconName::Link, "link"),
    };
    (icon, t(&format!("clipboard:groups.{key}")))
}

impl GroupBar {
    /// `entries` 是偏好里显示的内置按钮；右栏页签不用它。
    pub fn new(mode: BarMode, entries: Vec<GroupBarEntry>) -> Self {
        Self {
            mode,
            entries,
            groups: Vec::new(),
            range: Range::All,
            category: None,
            group_id: None,
            hints: false,
            width: 0.,
            show_label: false,
        }
    }

    pub fn entries(&self) -> &[GroupBarEntry] {
        &self.entries
    }

    /// 两栏随分隔线分别计算图标容量，避免仍用窗口宽度的一半。
    pub fn set_width(&mut self, width: f32, show_label: bool, cx: &mut Context<Self>) {
        if self.width != width || self.show_label != show_label {
            self.width = width;
            self.show_label = show_label;
            cx.notify();
        }
    }

    fn current_label(&self) -> Option<SharedString> {
        if !self.show_label {
            return None;
        }
        if let Some(id) = &self.group_id {
            return self
                .groups
                .iter()
                .find(|entry| entry.id == *id && !entry.is_hidden)
                .map(|entry| SharedString::from(entry.name.to_string()));
        }
        if let Some(category) = self.category {
            return self
                .entries
                .iter()
                .find(|entry| entry_category(**entry) == Some(category))
                .map(|entry| entry_glyph(*entry).1);
        }
        Some(t(if self.range == Range::Favorite {
            "clipboard:groups.favorite"
        } else {
            "clipboard:groups.all"
        }))
    }

    pub fn set_entries(&mut self, entries: Vec<GroupBarEntry>, cx: &mut Context<Self>) {
        self.entries = entries;
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: BarMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn set_groups(&mut self, groups: Vec<Group>, cx: &mut Context<Self>) {
        self.groups = groups;
        cx.notify();
    }

    /// 分组栏上可见的自定义分组的 id（Tab 循环用）。
    pub fn visible_ids(&self) -> Vec<Arc<str>> {
        self.groups
            .iter()
            .filter(|group| !group.is_hidden)
            .map(|group| group.id.clone())
            .collect()
    }

    pub fn set_filter(&mut self, filter: &ListFilter, cx: &mut Context<Self>) {
        self.range = filter.range;
        self.category = filter.category;
        self.group_id = filter.group_id.clone();
        cx.notify();
    }

    pub fn set_hints(&mut self, hints: bool, cx: &mut Context<Self>) {
        if self.hints != hints {
            self.hints = hints;
            cx.notify();
        }
    }

    fn range_button(
        &self,
        range: Range,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, (icon, label)) = match range {
            Range::All => (
                "group-range-all",
                (IconName::GroupAll, t("clipboard:groups.all")),
            ),
            Range::Favorite => ("group-range-favorite", entry_glyph(GroupBarEntry::Favorite)),
        };
        let (selected, hint) = if self.mode == BarMode::Side {
            (self.group_id.is_none(), None)
        } else {
            // Mod+Q 的角标标在按下去会切到的那个按钮上。
            let hint = self.hints && self.range.toggled() == range;
            (self.range == range, hint.then(|| SharedString::from("Q")))
        };
        // 「全部」只在没有分类、分组生效时才高亮：否则一排里会亮起三个同样的选中块，
        // 读不出当前到底按什么在筛。「收藏」本身就是一个筛选条件，照常高亮。
        let highlighted = selected
            && (self.mode == BarMode::Side
                || range != Range::All
                || (self.category.is_none() && self.group_id.is_none()));

        icon_button(
            cx,
            id,
            Glyph::Icon(icon),
            label,
            hint,
            look(id, highlighted, window, cx),
        )
        .role(Role::Tab)
        .aria_selected(selected)
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(GroupBarEvent::SelectRange(range))))
        .into_any_element()
    }

    fn category_button(
        &self,
        kind: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, entry) = match kind {
            Category::Text => ("group-text", GroupBarEntry::Text),
            Category::Image => ("group-image", GroupBarEntry::Image),
            Category::Files => ("group-files", GroupBarEntry::Files),
            Category::Link => ("group-link", GroupBarEntry::Link),
        };
        let (icon, label) = entry_glyph(entry);

        icon_button(
            cx,
            id,
            Glyph::Icon(icon),
            label,
            None,
            look(id, self.category == Some(kind), window, cx),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(GroupBarEvent::ToggleCategory(kind))))
        .role(Role::Tab)
        .aria_selected(self.category == Some(kind))
        .into_any_element()
    }

    fn custom_button(
        &self,
        group: &Group,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.group_id.as_deref() == Some(&*group.id);
        let id = group.id.clone();
        let entity = cx.entity().downgrade();
        let menu_group = group.clone();
        let button_id = SharedString::from(format!("group-custom-{}", group.id));

        let button = icon_button(
            cx,
            button_id.clone(),
            Glyph::Path(group_icon_path(&group.icon)),
            SharedString::from(group.name.to_string()),
            None,
            look(button_id, selected, window, cx),
        )
        .role(Role::Tab)
        .aria_selected(selected)
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(GroupBarEvent::ToggleGroup(id.clone()));
        }));

        context_menu(button, move |_, _| group_menu(&menu_group, entity.clone()))
    }

    fn more_button(
        &self,
        overflow: Vec<Group>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = overflow
            .iter()
            .any(|group| self.group_id.as_deref() == Some(&*group.id));
        let current = self.group_id.clone();
        let entity = cx.entity().downgrade();
        let hint = self.hints.then(|| SharedString::from("N"));

        MenuTrigger::new("group-more")
            .child(icon_button(
                cx,
                "group-more-button",
                Glyph::Icon(IconName::Ellipsis),
                t("clipboard:groups.more"),
                hint,
                look("group-more-button", selected, window, cx),
            ))
            .dropdown(move |_, _| {
                let mut entries: Vec<MenuEntry> = overflow
                    .iter()
                    .map(|group| {
                        let id = group.id.clone();
                        let entity = entity.clone();
                        MenuItem::new(SharedString::from(group.name.to_string()), move |_, cx| {
                            entity
                                .update(cx, |_, cx| {
                                    cx.emit(GroupBarEvent::ToggleGroup(id.clone()));
                                })
                                .ok();
                        })
                        .icon_path(group_icon_path(&group.icon))
                        .checked(current.as_deref() == Some(&*group.id))
                        .into()
                    })
                    .collect();
                entries.push(MenuEntry::Separator);
                entries.extend(create_entries(entity.clone()));
                entries
            })
    }

    fn create_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity().downgrade();
        let hint = self.hints.then(|| SharedString::from("N"));

        let button = icon_button(
            cx,
            "group-create",
            Glyph::Icon(IconName::Plus),
            t("clipboard:groups.add"),
            hint,
            Look::Chip(0.),
        )
        .on_click(cx.listener(|_, _, _, cx| cx.emit(GroupBarEvent::NewGroup)));

        context_menu(button, move |_, _| {
            let entity = entity.clone();
            vec![
                MenuItem::new(t("clipboard:groups.manage"), move |_, cx| {
                    entity
                        .update(cx, |_, cx| cx.emit(GroupBarEvent::ManageGroups))
                        .ok();
                })
                .into(),
            ]
        })
    }
}

/// 范围、分类和自定义分组可以同时选中，按按钮分别过渡。
fn look(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    window: &mut Window,
    cx: &gpui::App,
) -> Look {
    Look::Chip(motion::toggle(
        id,
        selected,
        theme::motion::COLORS,
        window,
        cx,
    ))
}

/// 自定义分组的右键菜单：编辑、隐藏、删除（1.x `buildGroupActionMenuItems`）。
fn group_menu(group: &Group, entity: gpui::WeakEntity<GroupBar>) -> Vec<MenuEntry> {
    let edit = group.clone();
    let hide = group.clone();
    let delete = group.clone();
    let edit_entity = entity.clone();
    let hide_entity = entity.clone();

    vec![
        MenuItem::new(t("clipboard:groups.edit"), move |_, cx| {
            edit_entity
                .update(cx, |_, cx| cx.emit(GroupBarEvent::EditGroup(edit.clone())))
                .ok();
        })
        .into(),
        MenuItem::new(t("clipboard:groups.hide"), move |_, cx| {
            hide_entity
                .update(cx, |_, cx| cx.emit(GroupBarEvent::HideGroup(hide.clone())))
                .ok();
        })
        .into(),
        MenuEntry::Separator,
        MenuItem::new(t("clipboard:groups.delete"), move |_, cx| {
            entity
                .update(cx, |_, cx| {
                    cx.emit(GroupBarEvent::DeleteGroup(delete.clone()))
                })
                .ok();
        })
        .danger()
        .into(),
    ]
}

fn create_entries(entity: gpui::WeakEntity<GroupBar>) -> Vec<MenuEntry> {
    let manage = entity.clone();

    vec![
        MenuItem::new(t("clipboard:groups.add"), move |_, cx| {
            entity
                .update(cx, |_, cx| cx.emit(GroupBarEvent::NewGroup))
                .ok();
        })
        .into(),
        MenuItem::new(t("clipboard:groups.manage"), move |_, cx| {
            manage
                .update(cx, |_, cx| cx.emit(GroupBarEvent::ManageGroups))
                .ok();
        })
        .into(),
    ]
}

/// 分组栏按本帧的实际按钮位置绘制悬停底色，纵向不扩大命中范围。
fn hover_bar(cx: &gpui::App) -> gpui::Div {
    if cx.reduce_motion() {
        return div();
    }
    motion::indicator(
        "group-hover",
        |options, window, cx| {
            if !window.is_window_hovered()
                || window.last_input_was_keyboard()
                || kwikpaste_ui::menu_open(window)
                || kwikpaste_ui::has_dialog(window, cx)
            {
                return None;
            }
            let button = theme::control_height::SM.to_pixels(window.rem_size());
            let gap = space(MAX_GAP / 8.).to_pixels(window.rem_size());
            let pointer = window.mouse_position();
            options.iter().position(|bounds| {
                bounds.size.width == button
                    && bounds.size.height == button
                    && bounds.top() <= pointer.y
                    && pointer.y < bounds.bottom()
                    && bounds.left() - gap <= pointer.x
                    && pointer.x < bounds.right() + gap
            })
        },
        |bounds, window, cx| {
            let radius = theme::radius::LG.to_pixels(window.rem_size());
            let color = theme::components(cx).icon_button.hover;
            window.paint_quad(gpui::fill(bounds, color).corner_radii(radius));
        },
    )
}

impl Render for GroupBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = if self.width > 0. {
            self.width
        } else {
            window.viewport_size().width.as_f32() / window.rem_size().as_f32() * 16.
        };
        let label = self.current_label();
        let reserved = label.as_deref().map_or(0., |text| {
            (super::header::chip_text_width(text, window).as_f32() * 16.
                / window.rem_size().as_f32()
                + 6.)
                .min(78.)
        });
        let bar = hover_bar(cx)
            .id(match self.mode {
                BarMode::Side => "clipboard-side-group-bar",
                _ => "clipboard-group-bar",
            })
            .role(Role::TabList)
            .aria_label(t("clipboard:accessibility.groupBar"))
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(space(MAX_GAP / 4.))
            .overflow_hidden()
            .px(space(PADDING / 4.))
            .pb(space(1.5));
        let drag_area = div()
            .flex_1()
            .min_w_0()
            .h(space(7.))
            .flex()
            .items_center()
            .when_some(label, |area, text| {
                area.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .kp_text(theme::TextSize::Xs)
                        .text_color(theme::semantic(cx).text.secondary)
                        .child(text),
                )
            })
            .window_drag_area();
        if self.mode == BarMode::Categories {
            let categories: Vec<AnyElement> = bar_categories(&self.entries)
                .into_iter()
                .map(|kind| self.category_button(kind, window, cx))
                .collect();
            return bar.children(categories).child(drag_area);
        }

        let side = self.mode == BarMode::Side;
        let mut leading =
            vec![self.range_button(if side { Range::Favorite } else { Range::All }, window, cx)];
        let mut separators = 0;
        if !side {
            let mut previous_range = true;
            for entry in &self.entries {
                let category = entry_category(*entry);
                if category.is_some() == previous_range {
                    leading.push(separator(cx).into_any_element());
                    separators += 1;
                }
                previous_range = category.is_none();
                leading.push(match category {
                    Some(kind) => self.category_button(kind, window, cx),
                    None => self.range_button(Range::Favorite, window, cx),
                });
            }
        }

        let mut visible: Vec<Group> = self
            .groups
            .iter()
            .filter(|group| !group.is_hidden)
            .cloned()
            .collect();
        let (inline, gap) = bar_layout(
            width - reserved,
            leading.len() - separators,
            separators + 1,
            visible.len(),
        );
        if self.show_label
            && inline > 0
            && let Some(index) = visible
                .iter()
                .position(|group| self.group_id.as_ref() == Some(&group.id))
            && index >= inline
        {
            visible.swap(inline - 1, index);
        }
        let overflow: Vec<Group> = visible.iter().skip(inline).cloned().collect();

        let customs: Vec<AnyElement> = visible
            .iter()
            .take(inline)
            .map(|group| self.custom_button(group, window, cx))
            .collect();
        let action = if overflow.is_empty() {
            self.create_button(cx)
        } else {
            self.more_button(overflow, window, cx)
        };

        bar.gap(space(gap / 4.))
            .children(leading)
            .when(!customs.is_empty(), |bar| {
                bar.child(separator(cx)).children(customs)
            })
            .child(drag_area)
            .child(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 360 px 宽的面板放 5 个自定义分组（1.x 同宽时的实测）；内置按钮都隐藏后放 10 个。
    #[test]
    fn the_default_panel_fits_five_custom_groups() {
        // 全部、收藏 | 文本、图片、文件 |
        assert_eq!(bar_layout(360., 5, 2, 20).0, 5);
        assert_eq!(bar_layout(200., 5, 2, 20).0, 0);
        assert_eq!(bar_layout(500., 5, 2, 20).0, 10);

        // 只剩「全部」，与右栏页签（收藏 |）的起点相同。
        assert_eq!(bar_layout(360., 1, 1, 20).0, 10);
    }

    #[test]
    fn group_actions_fit_at_minimum_width_and_when_space_is_tight() {
        // 含链接的完整内置栏。末尾按钮不能被裁切，余量足够时必须展开下一个分组。
        for width in 280..=600 {
            let width = width as f32;
            let (inline, gap) = bar_layout(width, 6, 2, 30);
            let used = PADDING * 2.
                + (7 + inline) as f32 * BUTTON
                + 2. * SEPARATOR
                + (9 + inline) as f32 * gap;
            assert!(used <= width + 0.001);
            assert!(width - used < BUTTON + MIN_GAP);
        }
        assert_eq!(bar_layout(360., 6, 2, 2), (2, MAX_GAP));
    }
}
