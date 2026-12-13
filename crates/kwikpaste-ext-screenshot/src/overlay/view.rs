//! 一块屏的覆盖窗口：定格的截图、遮罩、选区、手柄、尺寸标签、放大镜、提示条和工具条。
//!
//! 截图按 1 像素对 1 物理像素铺满窗口；会话里的坐标都是这块屏的截图像素，
//! 显示时除以 `k`（像素 / 逻辑像素）。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Hsla,
    ImageSource, InteractiveElement as _, IntoElement, KeyDownEvent, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _,
    Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    Window, canvas, div, img, point, prelude::FluentBuilder as _, px, size,
};
use kwikpaste_ui::theme::{self, TextSize, radius, space};
use kwikpaste_ui::{Button, IconName, KpStyled as _, TooltipExt as _};

use super::session::{Action, Mode, Session, Status};
use crate::geometry::{self, Handle, Point, Rect};
use crate::keys::{Key, arrow_step};
use crate::strings::strings;

/// 手柄的边长（逻辑像素）；判定半径大一些，好抓。
const HANDLE_SIZE: f32 = 7.;
const HANDLE_HIT: f32 = 8.;
/// 放大镜：光标周围 15×15 像素，每像素 8 倍。
const MAGNIFIER_CELLS: i32 = 15;
const MAGNIFIER_ZOOM: f32 = 8.;
/// 工具条、标签离选区的距离。
const GAP: f32 = 8.;

pub struct OverlayView {
    session: Entity<Session>,
    monitor: usize,
    focus: FocusHandle,
    /// 工具条上一帧量出来的大小；量出来之前不显示。
    toolbar: Rc<Cell<Option<gpui::Size<Pixels>>>>,
}

impl OverlayView {
    pub fn new(
        session: Entity<Session>,
        monitor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            monitor,
            focus,
            toolbar: Rc::default(),
        }
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let session = self.session.read(cx);
        let Some(screen) = session.monitors.get(self.monitor) else {
            return div().into_any_element();
        };
        let k = screen.width as f32 / f32::from(viewport.width).max(1.);
        let image = screen.image.clone();
        let selection = session
            .selection
            .filter(|selection| selection.monitor == self.monitor)
            .map(|selection| selection.rect);
        let hovered = session
            .hovered()
            .filter(|hovered| hovered.monitor == self.monitor)
            .map(|hovered| hovered.rect);
        let cursor = session
            .cursor
            .filter(|cursor| cursor.monitor == self.monitor)
            .map(|cursor| cursor.at);
        let cursor_style = cursor_style(session, selection, cursor, k);
        let hint_here = session
            .cursor
            .map_or(self.monitor == 0, |cursor| cursor.monitor == self.monitor);
        let magnifier = session
            .magnifier()
            .filter(|cursor| cursor.monitor == self.monitor)
            .map(|cursor| magnifier(screen, cursor.at, k, viewport, cx));
        let label = selection.or(hovered).map(|rect| {
            let text = match &session.status {
                Status::Empty => format!("{} × {}", rect.width(), rect.height()).into(),
                Status::Failed(message) => message.clone(),
            };
            label(text, logical(rect, k), cx)
        });
        let toolbar = selection
            .filter(|_| session.drag.is_none())
            .map(|rect| self.toolbar(session, logical(rect, k), viewport, cx));
        let handles = selection.map(|rect| handles(rect, k, cx));

        let monitor = self.monitor;
        let to_pixels = move |position: gpui::Point<Pixels>| Point {
            x: (f32::from(position.x) * k).floor() as i32,
            y: (f32::from(position.y) * k).floor() as i32,
        };
        let session_entity = self.session.clone();
        let listeners = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let session = session_entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let at = to_pixels(event.position);
                        session.update(cx, |session, cx| session.moved(monitor, at, cx));
                    }
                });
                let session = session_entity.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        let at = to_pixels(event.position);
                        session.update(cx, |session, cx| session.released(at, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let radius_px = (HANDLE_HIT * k).round() as i32;
        div()
            .id("overlay")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(cursor_style)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if let Some(key) = key(event) {
                    cx.stop_propagation();
                    this.session.update(cx, |session, cx| session.key(key, cx));
                }
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                let key = Key::Shift(event.modifiers.shift);
                this.session.update(cx, |session, cx| session.key(key, cx));
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let at = to_pixels(event.position);
                    this.session.update(cx, |session, cx| {
                        session.press(monitor, at, radius_px, cx);
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.session
                        .update(cx, |session, cx| session.right_click(cx));
                }),
            )
            .child(
                img(ImageSource::Render(image))
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .children(mask(
                selection.or(hovered).map(|rect| logical(rect, k)),
                viewport,
                cx,
            ))
            .children(
                selection
                    .or(hovered)
                    .map(|rect| outline(logical(rect, k), cx)),
            )
            .children(handles.into_iter().flatten())
            .children(label)
            .children(hint_here.then(|| hint_bar(cx)))
            .children(magnifier)
            .children(toolbar)
            .child(listeners)
            .into_any_element()
    }
}

impl OverlayView {
    /// 三段切换加当前模式的按钮，按 [`geometry::toolbar_origin`] 摆放。
    fn toolbar(
        &self,
        session: &Session,
        selection: Bounds<Pixels>,
        viewport: gpui::Size<Pixels>,
        cx: &App,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let strings = strings(cx);
        let measured = self.toolbar.get();
        let origin = measured.map_or(point(px(0.), px(0.)), |toolbar| {
            geometry::toolbar_origin(selection, toolbar, viewport, px(GAP))
        });
        let thumb = match theme::appearance(cx) {
            theme::Appearance::Light => tokens.surface.panel,
            theme::Appearance::Dark => tokens.fill.default,
        };

        let segments = Mode::ALL.into_iter().map(|mode| {
            let selected = session.mode == mode;
            let unavailable = mode.unavailable(cx);
            let label = match mode {
                Mode::Image => strings.mode_image,
                Mode::Text => strings.mode_text,
                Mode::Translate => strings.mode_translate,
            };
            let session = self.session.clone();
            div()
                .id(("mode", mode as usize))
                .flex()
                .items_center()
                .h(space(5.))
                .px(space(2.))
                .rounded(radius::XS)
                .kp_text(TextSize::Xs)
                .map(|segment| match (selected, unavailable) {
                    (true, _) => segment
                        .bg(thumb)
                        .shadow(tokens.shadow.card.to_vec())
                        .text_color(tokens.text.primary),
                    (false, Some(_)) => segment.text_color(tokens.text.disabled),
                    (false, None) => segment
                        .cursor_pointer()
                        .text_color(tokens.text.secondary)
                        .hover(|style| style.text_color(tokens.text.primary)),
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| session.set_mode(mode, cx));
                })
                .when_some(unavailable, |segment, reason| segment.kp_tooltip(reason))
                .child(label)
        });
        let actions = session
            .mode
            .actions()
            .iter()
            .enumerate()
            .map(|(index, &action)| {
                let (icon, label) = match action {
                    Action::CopyImage => (IconName::Copy, strings.copy_image),
                    Action::Pin => (IconName::PushPin, strings.pin),
                    Action::Save => (IconName::Download, strings.save),
                    Action::Close => (IconName::Close, strings.close),
                    Action::CopyText => (IconName::Copy, strings.copy_all_text),
                    Action::CopyTranslation => (IconName::Copy, strings.copy_translation),
                    Action::CopyTranslatedImage => {
                        (IconName::GroupImage, strings.copy_translated_image)
                    }
                };
                // 第一个是 `Enter` 对应的主操作，带文字；其余是图标按钮。
                let button = if index == 0 {
                    Button::new(("action", index), label)
                        .primary()
                        .with_icon(icon)
                } else {
                    Button::icon(("action", index), icon, label)
                };
                let session = self.session.clone();
                button
                    .small()
                    .disabled(!session.read(cx).enabled(action))
                    .on_click(move |_, _, cx| {
                        session.update(cx, |session, cx| session.run(action, cx));
                    })
            });

        let toolbar = self.toolbar.clone();
        div()
            .absolute()
            .left(origin.x)
            .top(origin.y)
            .when(measured.is_none(), |toolbar| toolbar.invisible())
            .on_children_prepainted(move |bounds, window, _| {
                let size = bounds.first().map(|bounds| bounds.size);
                // 绘制中 `refresh` 不生效，下一帧再按量出的大小摆放。
                if size.is_some() && toolbar.get() != size {
                    toolbar.set(size);
                    window.request_animation_frame();
                }
            })
            .child(
                div()
                    .id("toolbar")
                    .flex()
                    .items_center()
                    .gap(space(1.))
                    .p(space(1.))
                    .rounded(radius::MD)
                    .bg(tokens.surface.overlay)
                    .shadow(tokens.shadow.float())
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .gap(space(0.5))
                            .p(space(0.5))
                            .rounded(radius::SM)
                            .bg(tokens.fill.subtle)
                            .children(segments),
                    )
                    .child(kwikpaste_ui::separator(cx))
                    .children(actions),
            )
            .into_any_element()
    }
}

/// 截图像素的矩形换成窗口里的逻辑像素。
fn logical(rect: Rect, k: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.left as f32 / k), px(rect.top as f32 / k)),
        size(px(rect.width() as f32 / k), px(rect.height() as f32 / k)),
    )
}

fn key(event: &KeyDownEvent) -> Option<Key> {
    let keystroke = &event.keystroke;
    let step = arrow_step(keystroke.modifiers.shift);
    let secondary = keystroke.modifiers.secondary();
    Some(match keystroke.key.as_str() {
        "escape" => Key::Escape,
        "enter" => Key::Enter,
        "left" => Key::Arrow { dx: -step, dy: 0 },
        "right" => Key::Arrow { dx: step, dy: 0 },
        "up" => Key::Arrow { dx: 0, dy: -step },
        "down" => Key::Arrow { dx: 0, dy: step },
        "c" if secondary => Key::Copy,
        "c" => Key::C,
        "a" if secondary => Key::SelectAll,
        _ => return None,
    })
}

fn cursor_style(
    session: &Session,
    selection: Option<Rect>,
    cursor: Option<Point>,
    k: f32,
) -> CursorStyle {
    use super::session::Drag;

    let handle = match session.drag {
        Some(Drag::Handle { handle, .. }) => Some(handle),
        Some(Drag::Select { .. }) => None,
        None => selection
            .zip(cursor)
            .and_then(|(rect, at)| geometry::handle_at(rect, at, (HANDLE_HIT * k).round() as i32)),
    };
    match handle {
        Some(Handle::TopLeft | Handle::BottomRight) => CursorStyle::ResizeUpLeftDownRight,
        Some(Handle::TopRight | Handle::BottomLeft) => CursorStyle::ResizeUpRightDownLeft,
        Some(Handle::Top | Handle::Bottom) => CursorStyle::ResizeUpDown,
        Some(Handle::Left | Handle::Right) => CursorStyle::ResizeLeftRight,
        None if session.drag.is_none()
            && selection
                .zip(cursor)
                .is_some_and(|(rect, at)| rect.contains(at)) =>
        {
            CursorStyle::Arrow
        }
        None => CursorStyle::Crosshair,
    }
}

/// 选区（或悬停的窗口）外压暗；没有时整屏压暗。
fn mask(hole: Option<Bounds<Pixels>>, viewport: gpui::Size<Pixels>, cx: &App) -> Vec<AnyElement> {
    let color = theme::semantic(cx).surface.mask;
    let quad = |left: Pixels, top: Pixels, width: Pixels, height: Pixels| {
        div()
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .h(height)
            .bg(color)
            .into_any_element()
    };
    let Some(hole) = hole else {
        return vec![quad(px(0.), px(0.), viewport.width, viewport.height)];
    };
    let (left, top) = (hole.left(), hole.top());
    let (right, bottom) = (hole.right(), hole.bottom());
    vec![
        quad(px(0.), px(0.), viewport.width, top),
        quad(px(0.), bottom, viewport.width, viewport.height - bottom),
        quad(px(0.), top, left, hole.size.height),
        quad(right, top, viewport.width - right, hole.size.height),
    ]
}

fn outline(rect: Bounds<Pixels>, cx: &App) -> AnyElement {
    div()
        .absolute()
        .left(rect.left())
        .top(rect.top())
        .w(rect.size.width)
        .h(rect.size.height)
        .border_1()
        .border_color(theme::semantic(cx).accent.solid)
        .into_any_element()
}

fn handles(rect: Rect, k: f32, cx: &App) -> Vec<AnyElement> {
    let tokens = theme::semantic(cx);
    let half = HANDLE_SIZE / 2.;
    Handle::ALL
        .into_iter()
        .map(|handle| {
            let anchor = handle.anchor(rect);
            div()
                .absolute()
                .left(px(anchor.x as f32 / k - half))
                .top(px(anchor.y as f32 / k - half))
                .size(px(HANDLE_SIZE))
                .bg(tokens.white)
                .border_1()
                .border_color(tokens.accent.solid)
                .into_any_element()
        })
        .collect()
}

/// 选区左上角外侧的标签：尺寸，或者失败原因（状态条）。上方放不下时放进选区内。
fn label(text: SharedString, rect: Bounds<Pixels>, cx: &App) -> AnyElement {
    let tokens = theme::semantic(cx);
    let height = px(22.);
    let top = if rect.top() >= height + px(GAP / 2.) {
        rect.top() - height - px(GAP / 2.)
    } else {
        rect.top() + px(GAP / 2.)
    };
    div()
        .absolute()
        .left(rect.left())
        .top(top)
        .h(height)
        .flex()
        .items_center()
        .px(space(2.))
        .rounded(radius::XS)
        .bg(tokens.surface.overlay)
        .shadow(tokens.shadow.float())
        .kp_text(TextSize::Xs)
        .text_color(tokens.text.primary)
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}

fn hint_bar(cx: &App) -> AnyElement {
    let tokens = theme::semantic(cx);
    let hints = strings(cx)
        .hints
        .iter()
        .enumerate()
        .map(|(index, (key, text))| {
            div()
                .flex()
                .gap(space(1.))
                .when(index > 0, |hint| {
                    hint.child(div().text_color(tokens.text.faint).child("·"))
                })
                .when(!key.is_empty(), |hint| {
                    hint.child(div().text_color(tokens.text.primary).child(*key))
                })
                .child(*text)
        });
    div()
        .absolute()
        .bottom(space(6.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .flex()
                .gap(space(1.))
                .px(space(3.))
                .py(space(1.5))
                .rounded_full()
                .bg(tokens.surface.overlay)
                .shadow(tokens.shadow.float())
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .children(hints),
        )
        .into_any_element()
}

/// 光标旁的放大镜：周围 15×15 像素放大 8 倍，下面是坐标、颜色值和 `C` 的提示。
/// 放不下时翻到光标的另一侧。
fn magnifier(
    screen: &crate::capture::Monitor,
    at: Point,
    k: f32,
    viewport: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let tokens = theme::semantic(cx);
    let strings = strings(cx);
    let cell = px(MAGNIFIER_ZOOM);
    let side = cell * MAGNIFIER_CELLS as f32;
    // 高度含三行说明（坐标、颜色值、`C` 的提示）。
    let (width, height) = (side + px(2.), side + px(2.) + px(56.));
    let offset = px(20.);
    let cursor = point(px(at.x as f32 / k), px(at.y as f32 / k));
    let left = if cursor.x + offset + width <= viewport.width {
        cursor.x + offset
    } else {
        cursor.x - offset - width
    };
    let top = if cursor.y + offset + height <= viewport.height {
        cursor.y + offset
    } else {
        cursor.y - offset - height
    };

    let half = MAGNIFIER_CELLS / 2;
    // 格子和色块的颜色是截图里的像素，不是界面配色。
    let pixel = |x: i32, y: i32| -> Hsla {
        screen
            .rgb(Point {
                x: at.x + x,
                y: at.y + y,
            })
            .map_or(gpui::black(), |[r, g, b]| {
                gpui::rgb(u32::from_be_bytes([0, r, g, b])).into()
            })
    };
    let rows = (-half..=half).map(|y| {
        div().flex().children((-half..=half).map(move |x| {
            div()
                .size(cell)
                .bg(pixel(x, y))
                .when(x == 0 && y == 0, |center| {
                    center.border_1().border_color(tokens.white)
                })
        }))
    });
    let color = screen.rgb(at).unwrap_or_default();
    let origin = screen.pixel_origin();
    let [r, g, b] = color;

    div()
        .absolute()
        .left(left)
        .top(top)
        .w(width)
        .flex()
        .flex_col()
        .rounded(radius::SM)
        .overflow_hidden()
        .bg(tokens.surface.overlay)
        .shadow(tokens.shadow.float())
        .child(div().p(px(1.)).flex().flex_col().children(rows))
        .child(
            div()
                .flex()
                .flex_col()
                .px(space(2.))
                .py(space(1.))
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .child(div().text_color(tokens.text.primary).child(format!(
                    "{}, {}",
                    origin.x + at.x,
                    origin.y + at.y
                )))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space(1.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(10.))
                                .rounded(px(2.))
                                .border_1()
                                .border_color(tokens.border.default)
                                .bg(pixel(0, 0)),
                        )
                        .child(format!("#{r:02X}{g:02X}{b:02X}")),
                )
                .child(strings.copy_color),
        )
        .into_any_element()
}
