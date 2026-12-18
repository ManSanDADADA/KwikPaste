//! 剪贴板面板共用的图标按钮、快捷键角标与分隔线。

use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    Radians, Rems, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _,
};

use crate::{IconName, KeyHint, TooltipExt as _, motion::mix, theme};

/// 按钮里的图标：内置图标（可旋转）或资源路径（自定义分组图标）。
#[derive(Clone)]
pub enum Glyph {
    Icon(IconName),
    Rotated(IconName, Radians),
    Path(SharedString),
}

impl Glyph {
    /// 未指定颜色时继承按钮的文字色，内置图标和自定义 SVG 同步响应悬停与按下。
    fn icon(&self, size: Rems) -> gpui_component::Icon {
        match self {
            Self::Icon(name) => name.kit_icon(),
            Self::Rotated(name, angle) => name.kit_icon().rotate(*angle),
            Self::Path(path) => gpui_component::Icon::empty().path(path.clone()),
        }
        .size(size)
    }

    pub fn render(&self, size: Rems, color: gpui::Hsla) -> AnyElement {
        self.icon(size).text_color(color).into_any_element()
    }
}

/// 面板图标按钮的外观。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    /// 无底，悬停出填充色、图标加深。
    Text,
    /// 淡主色底、主色图标。参数是从未选中到选中的绘制进度。
    Selected(f32),
    /// 分组栏选中项：中性填充底，进度同上。
    Chip(f32),
}

/// 图标按钮：`hint` 是按住修饰键时显示的角标（`None` 时不显示）。调用方挂点击。
pub fn icon_button(
    cx: &App,
    id: impl Into<ElementId>,
    glyph: Glyph,
    label: SharedString,
    hint: Option<SharedString>,
    look: Look,
) -> Stateful<Div> {
    let semantic = theme::semantic(cx);
    let button = &theme::components(cx).icon_button;
    let (progress, selected_color, fill, hover, pressed) = match look {
        Look::Text => (
            0.,
            button.foreground,
            button.hover,
            button.hover,
            button.pressed,
        ),
        Look::Selected(progress) => (
            progress,
            semantic.accent.text,
            button.selected,
            button.selected_hover,
            button.selected_hover,
        ),
        Look::Chip(progress) => (
            progress,
            button.chip_foreground,
            button.chip_background,
            button.chip_hover,
            button.pressed,
        ),
    };
    let color = mix(button.foreground, selected_color, progress);
    let hover_color = mix(semantic.text.primary, selected_color, progress);
    let hover = mix(button.hover, hover, progress);
    let pressed = mix(button.pressed, pressed, progress);
    let shared_hover = matches!(look, Look::Chip(_)) && !cx.reduce_motion();
    let hinted = hint.is_some();
    let keyshortcuts = hint.clone();

    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .when_some(keyshortcuts, |button, key| button.aria_keyshortcuts(key))
        .relative()
        .flex()
        .flex_none()
        .size(theme::control_height::SM)
        .items_center()
        .justify_center()
        .rounded(theme::radius::LG)
        .text_color(color)
        .cursor_pointer()
        .when(progress > 0., |button| button.bg(fill.opacity(progress)))
        .hover(move |style| {
            let style = style.text_color(hover_color);
            if shared_hover && progress == 0. {
                style
            } else {
                style.bg(hover)
            }
        })
        .active(move |style| style.bg(pressed).text_color(hover_color))
        .child(
            div()
                .flex()
                .when(hinted, |icon| icon.opacity(0.))
                .child(glyph.icon(theme::TextSize::Base.font_size())),
        )
        .when_some(hint, |button, key| {
            button.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(KeyHint::new(key)),
            )
        })
        .kp_tooltip(label)
}

/// 分组栏里分隔范围、分类、自定义分组三段的竖线。
pub fn separator(cx: &App) -> Div {
    div()
        .flex_none()
        .mx(theme::space(1.))
        .h(theme::space(4.))
        .w(gpui::px(1.))
        .bg(theme::semantic(cx).border.divider)
}
