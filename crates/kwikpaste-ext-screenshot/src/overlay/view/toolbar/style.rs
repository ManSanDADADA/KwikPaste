//! 样式条跟随工具栏配色。变体、颜色和粗细都作用于所选标注或当前工具。
use super::*;
use crate::annotate::tools::Variant;

impl Toolbar<'_> {
    pub(super) fn style_bar(&self) -> Option<AnyElement> {
        let (tool, tools) = self.session.styled()?;
        let style = tools.style(tool);
        let mut groups: Vec<Vec<AnyElement>> = Variant::of(tool)
            .iter()
            .map(|pair| {
                pair.iter()
                    .map(|&variant| self.variant_button(variant, variant.is_on(&tools)))
                    .collect()
            })
            .collect();
        if tool != Tool::Filter {
            groups.push(
                Color::ALL
                    .into_iter()
                    .map(|color| self.swatch(color, color == style.color))
                    .collect(),
            );
        }
        groups.push(
            Level::ALL
                .into_iter()
                .map(|level| self.level_button(level, level == style.level))
                .collect(),
        );
        Some(
            self.surface("style-bar")
                .p(space(1.5))
                .when(self.layout == Layout::Capsule, |bar| bar.rounded_full())
                .child(self.row(groups))
                .into_any_element(),
        )
    }

    fn variant_button(&self, variant: Variant, on: bool) -> AnyElement {
        let strings = strings(self.cx);
        let (icon, name) = match variant {
            Variant::Rect => (IconName::Square, strings.rect),
            Variant::Ellipse => (IconName::Circle, strings.ellipse),
            Variant::Stroke => (IconName::Square, strings.stroke),
            Variant::Fill => (IconName::SquareFill, strings.fill),
            Variant::Arrow => (IconName::ArrowUpRight, strings.arrow),
            Variant::Line => (IconName::Minus, strings.line),
            Variant::Mosaic => (IconName::Mosaic, strings.mosaic),
            Variant::Blur => (IconName::Droplet, strings.blur),
        };
        let entity = self.overlay.session.clone();
        let tokens = self.tokens;
        div()
            .id(("variant", variant as usize))
            .role(Role::Button)
            .aria_label(name)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex_none()
            .size(space(6.5))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SM)
            .cursor_pointer()
            .when(on, |button| button.bg(tokens.accent.subtle))
            .hover(move |style| {
                style.bg(if on {
                    tokens.accent.subtle_hover
                } else {
                    tokens.fill.hover
                })
            })
            .kp_tooltip(name)
            .child(Icon::new(icon).size(space(4.)).color(if on {
                tokens.accent.text
            } else {
                tokens.text.secondary
            }))
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| {
                    session.restyle(Restyle::Variant(variant), cx)
                });
            })
            .into_any_element()
    }

    /// 色块：选中的外面套一圈。
    fn swatch(&self, color: Color, on: bool) -> AnyElement {
        let tokens = self.tokens;
        let entity = self.overlay.session.clone();
        div()
            .id(("color", color as usize))
            .flex_none()
            .size(space(5.5))
            .p(px(2.))
            .rounded_full()
            .border_1()
            .border_color(if on {
                tokens.text.primary
            } else {
                theme::transparent()
            })
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| session.restyle(Restyle::Color(color), cx));
            })
            .child(
                div()
                    .size_full()
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.border.default)
                    .bg(paint::color(color)),
            )
            .into_any_element()
    }

    /// 三档（粗细、字号、大小、强度）：大小不同的圆点。
    fn level_button(&self, level: Level, on: bool) -> AnyElement {
        let tokens = self.tokens;
        let strings = strings(self.cx);
        let (dot, name) = match level {
            Level::Small => (4., strings.small),
            Level::Medium => (7., strings.medium),
            Level::Large => (11., strings.large),
        };
        let entity = self.overlay.session.clone();
        div()
            .id(("level", level as usize))
            .flex_none()
            .size(space(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SM)
            .cursor_pointer()
            .when(on, |button| button.bg(tokens.fill.default))
            .hover(|style| style.bg(tokens.fill.hover))
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| session.restyle(Restyle::Level(level), cx));
            })
            .kp_tooltip(name)
            .child(div().size(px(dot)).rounded_full().bg(if on {
                tokens.text.primary
            } else {
                tokens.text.secondary
            }))
            .into_any_element()
    }
}
