//! 截图工具栏：三种布局只负责组合按钮，动作、可用性和快捷键始终来自同一个会话。
mod style;

use super::super::session::ToolbarMenu;
use super::*;
use crate::annotate::tools::Tool;
use gpui::{Role, Size, Toggled};
use kwikpaste_ext_protocol::ScreenshotToolbarLayout as Layout;
use theme::{Appearance, SemanticTokens};

#[derive(Clone, Copy)]
enum Item {
    Tool(Tool),
    History { redo: bool },
    Action(Action),
    Menu(ToolbarMenu),
    Style,
}

#[derive(Clone, Copy, PartialEq)]
enum Face {
    Icon,
    Label,
    Tile,
    Entry,
}

pub(super) struct Toolbar<'a> {
    overlay: &'a OverlayView,
    session: &'a Session,
    cx: &'a App,
    tokens: &'static SemanticTokens,
    layout: Layout,
    narrow: bool,
    show_main_labels: bool,
}

impl<'a> Toolbar<'a> {
    pub(super) fn new(
        overlay: &'a OverlayView,
        session: &'a Session,
        width: Pixels,
        cx: &'a App,
    ) -> Self {
        let context = crate::host::context(cx);
        let available = f32::from(width) / theme::text_scale(cx);
        let english = context.locale == "en-US";
        let layout = fit(
            context.toolbar_layout.unwrap_or_default(),
            available,
            english,
        );
        let tokens = if layout == Layout::Capsule {
            theme::semantic_for(Appearance::Dark)
        } else {
            theme::semantic(cx)
        };
        Self {
            overlay,
            session,
            cx,
            tokens,
            layout,
            narrow: available < if english { 720. } else { 510. },
            show_main_labels: available >= if english { 500. } else { 440. },
        }
    }

    /// 先画出内容并测量，下一帧再以选区右侧为锚点。双层布局的两排共享同一个外框。
    pub(super) fn bar(&self, bounds: Option<Bounds<Pixels>>) -> AnyElement {
        let mut rows = Vec::new();
        let mut groups = Vec::new();
        let shot = self.session.view == View::Shot;
        let capsule = self.layout == Layout::Capsule;
        if shot && capsule {
            groups.push(vec![
                self.button(Item::Menu(ToolbarMenu::Tools), self.label(true, true)),
            ]);
        } else if shot {
            groups.push(
                Tool::ALL
                    .into_iter()
                    .map(|tool| self.button(Item::Tool(tool), Face::Icon))
                    .collect(),
            );
            groups.push(self.history(Face::Icon));
            if self.layout == Layout::Stacked {
                // 固定样式入口的位置，换工具时其它按钮不移动。
                groups.push(vec![self.button(Item::Style, Face::Label)]);
                rows.push(self.row(std::mem::take(&mut groups)));
                rows.push(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(self.tokens.border.default)
                        .into_any_element(),
                );
            }
        }
        for (index, actions) in self.session.view.actions().iter().enumerate() {
            let mut buttons = Vec::new();
            if self.session.view == View::Translate && index == 1 {
                buttons.push(self.overlay.language(self.session, self.tokens, self.cx));
            }
            if shot && capsule && actions.contains(&Action::Close) {
                groups.push(vec![self.button(Item::Menu(ToolbarMenu::More), Face::Icon)]);
            }
            for &action in *actions {
                if capsule && action == Action::LongShot {
                    continue;
                }
                let label = match action {
                    Action::Close => false,
                    Action::Pin => {
                        self.session.view == View::Text || (shot && self.layout == Layout::Stacked)
                    }
                    Action::LongShot | Action::Save => self.layout == Layout::Stacked,
                    _ => true,
                };
                buttons.push(self.button(
                    Item::Action(action),
                    self.label(label, action == Action::Copy),
                ));
            }
            groups.push(buttons);
        }
        rows.push(self.row(groups));
        let bar = self
            .surface("toolbar")
            .gap(space(1.))
            .p(space(1.25))
            .when(capsule, |bar| bar.rounded_full())
            .children(rows);
        measured(
            bar.into_any_element(),
            bounds.map(|b| b.origin),
            &self.overlay.toolbar,
        )
    }

    fn label(&self, show: bool, priority: bool) -> Face {
        if show && (!self.narrow || priority && self.show_main_labels) {
            Face::Label
        } else {
            Face::Icon
        }
    }

    fn surface(&self, id: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_col()
            .items_center()
            .rounded(space(3.))
            .border_1()
            .border_color(self.tokens.border.default)
            .bg(self.tokens.surface.overlay)
            .shadow(tight_shadow(self.cx))
            .cursor(CursorStyle::Arrow)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    /// 每段只在相邻按钮之间留小间距，分隔线两边多留一点空间。
    fn row(&self, groups: Vec<Vec<AnyElement>>) -> AnyElement {
        let mut row = div().flex().items_center().gap(space(0.5));
        for (index, group) in groups.into_iter().enumerate() {
            if index > 0 {
                row = row.child(
                    div()
                        .flex_none()
                        .mx(space(1.))
                        .w(px(1.))
                        .h(space(4.5))
                        .bg(self.tokens.border.default),
                );
            }
            row = row.children(group);
        }
        row.into_any_element()
    }

    fn history(&self, face: Face) -> Vec<AnyElement> {
        [false, true]
            .into_iter()
            .map(|redo| self.button(Item::History { redo }, face))
            .collect()
    }

    /// 胶囊菜单和样式条共用一个浮层位置，不能彼此覆盖。菜单收起后恢复原来的样式条。
    pub(super) fn panel(
        &self,
        selection: Bounds<Pixels>,
        bar: Bounds<Pixels>,
        viewport: Size<Pixels>,
    ) -> Option<(AnyElement, Pixels)> {
        let (content, right) = match self.session.toolbar_menu {
            Some(ToolbarMenu::Tools) => {
                let grid = self
                    .surface("annotation-grid")
                    .gap(space(0.5))
                    .p(space(1.5))
                    .children(Tool::ALL.chunks(3).map(|tools| {
                        div().flex().gap(space(0.5)).children(
                            tools
                                .iter()
                                .map(|&tool| self.button(Item::Tool(tool), Face::Tile)),
                        )
                    }));
                (grid.into_any_element(), false)
            }
            Some(ToolbarMenu::More) => {
                let menu = self
                    .surface("toolbar-more")
                    .gap(space(0.5))
                    .p(space(1.))
                    .children(self.history(Face::Entry))
                    .child(
                        div()
                            .w_full()
                            .h(px(1.))
                            .my(space(0.5))
                            .bg(self.tokens.border.divider),
                    )
                    .child(self.button(Item::Action(Action::LongShot), Face::Entry));
                (menu.into_any_element(), true)
            }
            None if self.session.style_collapsed => return None,
            None => (self.style_bar()?, self.layout == Layout::Stacked),
        };
        let bounds = self
            .overlay
            .panel
            .get()
            .map(|size| Bounds::new(panel_origin(selection, bar, viewport, size, right), size));
        let bottom = bounds.map_or(bar.bottom(), |panel| panel.bottom());
        Some((
            measured(
                content,
                bounds.map(|panel| panel.origin),
                &self.overlay.panel,
            ),
            bottom,
        ))
    }

    /// 三种外观共用同一套图标、提示和禁用逻辑。
    fn details(&self, item: Item) -> ButtonDetails {
        let strings = strings(self.cx);
        let session = self.session;
        let mut selected = false;
        let mut enabled = true;
        let mut primary = false;
        let mut key = None;
        let mut unavailable = None;
        let mut swatch = None;
        let mut label = None;
        let (id, icon, name) = match item {
            Item::Tool(tool) => {
                selected = session.tool == tool;
                let index = tool as usize;
                key = ["V", "1", "2", "3", "4", "5", "6", "7", "8"]
                    .get(index)
                    .copied();
                let (icon, name, short) = tool_details(tool, strings);
                label = Some(short);
                (("tool", index), icon, name)
            }
            Item::History { redo } => {
                let (icon, name) = if redo {
                    key = Some(REDO);
                    enabled = session.annotations.can_redo();
                    (IconName::Redo, strings.redo)
                } else {
                    key = Some(UNDO);
                    enabled = session.annotations.can_undo();
                    (IconName::Undo, strings.undo)
                };
                (("history", usize::from(redo)), icon, name)
            }
            Item::Action(action) => {
                let (icon, name) = match action {
                    Action::Copy => (IconName::Copy, strings.copy),
                    Action::Save => (IconName::Download, strings.save),
                    Action::Pin => {
                        label = Some(strings.pin_short);
                        (IconName::PushPin, strings.pin)
                    }
                    Action::Close => (IconName::Close, strings.close),
                    Action::Recognize => (IconName::ScanText, strings.recognize),
                    Action::Translate => (IconName::Languages, strings.translate),
                    Action::LongShot => (IconName::ScrollText, strings.long_shot),
                    Action::Back => (IconName::ChevronLeft, strings.back),
                    Action::CopyText => (IconName::Copy, strings.copy_all_text),
                    Action::CopyTranslation => (IconName::Copy, strings.copy_translation),
                    Action::CopyTranslatedImage => {
                        (IconName::GroupImage, strings.copy_translated_image)
                    }
                };
                primary = action == session.view.main_action();
                enabled = session.enabled(action, self.cx);
                unavailable = session.unavailable(action, self.cx);
                key = shortcut(session.view, action);
                (("action", action as usize), icon, name)
            }
            Item::Menu(menu) => {
                selected = session.toolbar_menu == Some(menu);
                let (icon, name) = match menu {
                    ToolbarMenu::Tools => {
                        let icon = if session.tool == Tool::Select {
                            IconName::PenLine
                        } else {
                            selected = true;
                            tool_details(session.tool, strings).0
                        };
                        (icon, strings.annotate)
                    }
                    ToolbarMenu::More => (IconName::Ellipsis, strings.more),
                };
                (("menu", menu as usize), icon, name)
            }
            Item::Style => {
                if let Some((tool, tools)) = session.styled() {
                    if tool != Tool::Filter {
                        swatch = Some(paint::color(tools.style(tool).color));
                    }
                    selected = !session.style_collapsed;
                } else {
                    enabled = false;
                }
                (("style", 0), IconName::Palette, strings.style)
            }
        };

        ButtonDetails {
            id,
            icon,
            name,
            label: label.unwrap_or(name),
            enabled,
            selected,
            primary,
            key,
            unavailable,
            swatch,
        }
    }

    /// 短标签只用于排版，提示和辅助功能使用完整名称。
    fn button(&self, item: Item, face: Face) -> AnyElement {
        let tokens = self.tokens;
        let ButtonDetails {
            id,
            icon,
            name,
            label,
            enabled,
            selected,
            primary,
            key,
            unavailable,
            swatch,
        } = self.details(item);
        let tooltip = match (unavailable, key) {
            (Some(reason), _) => SharedString::from(reason),
            (_, Some(key)) => format!("{name}  {key}").into(),
            _ => name.into(),
        };
        let foreground = if !enabled {
            tokens.text.disabled
        } else if primary {
            tokens.text.on_accent
        } else if selected {
            tokens.accent.text
        } else {
            tokens.text.primary
        };
        let hover = if primary {
            tokens.accent.hover
        } else if selected {
            tokens.accent.subtle_hover
        } else if matches!(item, Item::Action(Action::Close)) {
            tokens.status.danger.subtle
        } else {
            tokens.fill.hover
        };
        let entity = self.overlay.session.clone();
        let pill = self.layout == Layout::Capsule && !matches!(face, Face::Entry | Face::Tile);
        let show_text = face != Face::Icon && !matches!(item, Item::Style);
        let arrow =
            matches!(item, Item::Style | Item::Menu(ToolbarMenu::Tools)) && face != Face::Icon;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .when(matches!(item, Item::Tool(_)), |b| {
                b.aria_toggled(if selected {
                    Toggled::True
                } else {
                    Toggled::False
                })
            })
            .map(|b| match item {
                Item::Menu(menu) => b.aria_expanded(self.session.toolbar_menu == Some(menu)),
                Item::Style => b.aria_expanded(selected),
                _ => b,
            })
            .flex_none()
            .flex()
            .items_center()
            .gap(space(1.25))
            .h(space(8.5))
            .rounded(space(2.))
            .when(pill, |b| b.rounded_full())
            .kp_text(if face == Face::Tile {
                TextSize::Xs
            } else {
                TextSize::Sm
            })
            .whitespace_nowrap()
            .text_color(foreground)
            .map(|b| match face {
                Face::Icon => b.w(space(8.5)).justify_center(),
                Face::Label => b.px(space(if primary { 3. } else { 2. })).justify_center(),
                Face::Tile => b.flex_col().justify_center().w(space(21.)).h(space(14.)),
                Face::Entry => b.w(space(54.)).px(space(2.)).gap(space(2.)),
            })
            .when(primary, |b| {
                b.bg(if enabled {
                    tokens.accent.solid
                } else {
                    tokens.fill.default
                })
            })
            .when(selected, |b| b.bg(tokens.accent.subtle))
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .active(move |style| {
                        style.bg(if primary {
                            tokens.accent.active
                        } else {
                            tokens.fill.pressed
                        })
                    })
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |session, cx| item.invoke(face, session, cx));
                    })
            })
            .when(
                !matches!(item, Item::Menu(menu) if self.session.toolbar_menu == Some(menu)),
                |b| b.kp_tooltip(tooltip),
            )
            .child(match swatch {
                Some(color) => div()
                    .size(space(4.))
                    .rounded_full()
                    .bg(color)
                    .border_1()
                    .border_color(tokens.border.default)
                    .into_any_element(),
                None => Icon::new(icon)
                    .size(space(4.5))
                    .color(foreground)
                    .into_any_element(),
            })
            .when(show_text, |b| b.child(label))
            .when(arrow, |b| {
                b.child(
                    Icon::new(IconName::ChevronDown)
                        .size(space(3.))
                        .color(foreground),
                )
            })
            .when(face == Face::Entry, |b| {
                b.child(div().flex_1()).child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(if enabled {
                            tokens.text.muted
                        } else {
                            foreground
                        })
                        .child(key.unwrap_or_default()),
                )
            })
            .into_any_element()
    }
}

struct ButtonDetails {
    id: (&'static str, usize),
    icon: IconName,
    name: &'static str,
    label: &'static str,
    enabled: bool,
    selected: bool,
    primary: bool,
    key: Option<&'static str>,
    unavailable: Option<&'static str>,
    swatch: Option<Hsla>,
}

impl Item {
    /// 从九宫格选工具始终显示样式；单行与双层栏再次点当前工具可收起样式。
    fn invoke(self, face: Face, session: &mut Session, cx: &mut Context<Session>) {
        match self {
            Item::Menu(menu) => session.toggle_menu(menu, cx),
            Item::History { redo } => session.undo(redo, cx),
            Item::Action(action) => session.run(action, cx),
            Item::Tool(tool) => {
                let collapse = session.tool == tool
                    && !session.style_collapsed
                    && tool.draws()
                    && face != Face::Tile;
                session.set_tool(tool, cx);
                session.style_collapsed = collapse;
            }
            Item::Style => {
                session.style_collapsed = !session.style_collapsed;
                cx.notify();
            }
        }
    }
}

fn tool_details(tool: Tool, s: &crate::strings::Strings) -> (IconName, &'static str, &'static str) {
    match tool {
        Tool::Select => (IconName::Pointer, s.tool_select, s.select_short),
        Tool::Shape => (IconName::Square, s.tool_shape, s.shape_short),
        Tool::Line => (IconName::ArrowUpRight, s.tool_line, s.line_short),
        Tool::Pen => (IconName::PenLine, s.tool_pen, s.tool_pen),
        Tool::Highlighter => (
            IconName::Highlighter,
            s.tool_highlighter,
            s.tool_highlighter,
        ),
        Tool::Text => (IconName::Type, s.tool_text, s.tool_text),
        Tool::Number => (IconName::NumberCircle, s.tool_number, s.tool_number),
        Tool::Filter => (IconName::Mosaic, s.tool_filter, s.mosaic),
        Tool::Eraser => (IconName::Eraser, s.tool_eraser, s.tool_eraser),
    }
}

/// 单行放不下时先拆成两排，再将工具收进菜单，不写回用户选择。
fn fit(layout: Layout, width: f32, english: bool) -> Layout {
    let grouped_width = if english { 932. } else { 820. };
    match layout {
        _ if width < 492. => Layout::Capsule,
        Layout::Grouped if width < grouped_width => Layout::Stacked,
        _ => layout,
    }
}

/// 工具栏和浮层都按实际字号与语言测量；绘制过程中刷新无效，需请求下一帧。
fn measured(
    content: AnyElement,
    origin: Option<gpui::Point<Pixels>>,
    cache: &Rc<Cell<Option<Size<Pixels>>>>,
) -> AnyElement {
    let cache = cache.clone();
    div()
        .absolute()
        .when(origin.is_none(), |d| d.invisible())
        .when_some(origin, |d, point| d.left(point.x).top(point.y))
        .on_children_prepainted(move |bounds, window, _| {
            let size = bounds.first().map(|bounds| bounds.size);
            if size.is_some() && cache.get() != size {
                cache.set(size);
                window.request_animation_frame();
            }
        })
        .child(content)
        .into_any_element()
}

/// 浮层优先向选区外侧展开。贴屏边时换边并限位，尤其是比主栏更宽的形状样式条。
fn panel_origin(
    selection: Bounds<Pixels>,
    bar: Bounds<Pixels>,
    viewport: Size<Pixels>,
    panel: Size<Pixels>,
    right: bool,
) -> gpui::Point<Pixels> {
    let x = if right {
        bar.right() - panel.width
    } else {
        bar.left()
    };
    let below = bar.bottom() + px(6.);
    let above = bar.top() - px(6.) - panel.height;
    let y = if (bar.top() >= selection.bottom() && below + panel.height <= viewport.height)
        || above < px(0.)
    {
        below
    } else {
        above
    };
    point(
        x.min(viewport.width - panel.width).max(px(0.)),
        y.min(viewport.height - panel.height).max(px(0.)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_fallback_only_affects_constrained_viewports() {
        assert_eq!(fit(Layout::Grouped, 1200., true), Layout::Grouped);
        assert_eq!(fit(Layout::Grouped, 860., false), Layout::Grouped);
        assert_eq!(fit(Layout::Grouped, 860., true), Layout::Stacked);
        assert_eq!(fit(Layout::Stacked, 450., false), Layout::Capsule);
        assert_eq!(fit(Layout::Capsule, 1920., false), Layout::Capsule);
    }

    #[test]
    fn panel_flips_and_clamps_at_screen_edges() {
        let viewport = size(px(1000.), px(600.));
        let selection = Bounds::new(point(px(700.), px(20.)), size(px(300.), px(400.)));
        let bar = Bounds::new(point(px(660.), px(428.)), size(px(340.), px(46.)));
        let menu = size(px(400.), px(180.));
        assert_eq!(
            panel_origin(selection, bar, viewport, menu, false),
            point(px(600.), px(242.))
        );
        let near_top = Bounds::new(point(px(0.), px(10.)), bar.size);
        assert_eq!(
            panel_origin(selection, near_top, viewport, menu, true),
            point(px(0.), px(62.))
        );
    }
}
