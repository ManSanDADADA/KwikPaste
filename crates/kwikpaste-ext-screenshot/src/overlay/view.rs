//! 一块屏的覆盖窗口：定格的截图、文字层或译文、遮罩、选区、手柄、状态条、放大镜、提示条和工具条。
//!
//! 截图按 1 像素对 1 物理像素铺满窗口；会话里的坐标都是这块屏的截图像素，
//! 显示时除以 `k`（像素 / 逻辑像素）。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, CursorStyle, DispatchPhase, Entity, FocusHandle,
    Font, FontWeight, Hsla, ImageSource, InteractiveElement as _, IntoElement, KeyDownEvent,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement as _, PathBuilder, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, TextRun, Window, canvas, div, img, point,
    prelude::FluentBuilder as _, px, size,
};
use kwikpaste_ui::theme::{self, TextSize, fonts, radius, space};
use kwikpaste_ui::{
    Button, Icon, IconName, KpStyled as _, MenuItem, MenuTrigger, TooltipExt as _, wrap_rows,
};

use super::session::{Action, Drag, Mode, Session, Stage, Status};
use crate::capture::Monitor;
use crate::geometry::{self, Handle, Point, Rect};
use crate::keys::{Key, arrow_step};
use crate::layout::{self, Colors};
use crate::paragraphs::Paragraph;
use crate::strings::{LANGUAGES, language_name, strings};
use crate::text_layer;

/// 手柄的边长（逻辑像素）；判定半径大一些，好抓。
const HANDLE_SIZE: f32 = 7.;
const HANDLE_HIT: f32 = 8.;
/// 放大镜：光标周围 15×15 像素，每像素 8 倍。
const MAGNIFIER_CELLS: i32 = 15;
const MAGNIFIER_ZOOM: f32 = 8.;
/// 工具条、标签、原文卡片离选区或段落的距离。
const GAP: f32 = 8.;
/// 量字符位置用的字号，只用比例。
const MEASURE_FONT_SIZE: f32 = 16.;
const CARD_WIDTH: f32 = 280.;

/// 盖在一段原文上的译文（逻辑像素）。
struct Patch {
    bounds: Bounds<Pixels>,
    colors: Colors,
    font_size: f32,
    /// 按框宽折好、用换行连起来的译文。
    text: SharedString,
}

pub struct OverlayView {
    session: Entity<Session>,
    monitor: usize,
    focus: FocusHandle,
    /// 工具条上一帧量出来的大小；量出来之前不显示。
    toolbar: Rc<Cell<Option<gpui::Size<Pixels>>>>,
    /// 原文卡片上一帧的位置和大小：定位用，光标在它上面时悬停的段落不变。
    card: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 排好的译文，按翻译的 id 缓存。
    patches: Option<(u64, Vec<Patch>)>,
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
            card: Rc::default(),
            patches: None,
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
        // 导出译图的那一帧只画截图、译文和遮罩。
        let chrome = !session.exporting;
        let settled = selection.filter(|_| session.drag.is_none());

        let text_marks = selection
            .and(session.text_layer())
            .map(|layer| text_marks(layer, session.text_selection, k, cx));
        let translation = settled
            .filter(|_| session.mode == Mode::Translate && !session.shift)
            .and(session.recognition.done().zip(session.translation.done()));
        let patches = match translation {
            Some((recognition, translation)) => {
                if self.patches.as_ref().map(|(id, _)| *id) != Some(translation.id)
                    && let Some(rect) = selection
                {
                    let started = Instant::now();
                    let patches = lay_out(
                        &recognition.paragraphs,
                        &translation.texts,
                        screen,
                        rect,
                        k,
                        cx,
                    );
                    log::info!(
                        "laid out {} paragraphs in {} ms",
                        patches.len(),
                        started.elapsed().as_millis()
                    );
                    self.patches = Some((translation.id, patches));
                }
                self.patches.as_ref().map(|(_, patches)| patches)
            }
            None => None,
        };
        let hovered_patch = session
            .hovered_paragraph
            .filter(|_| chrome)
            .and_then(|index| Some((index, patches?.get(index)?)));
        let card = hovered_patch.and_then(|(index, patch)| {
            let paragraph = session.recognition.done()?.paragraphs.get(index)?;
            Some(self.card(index, paragraph, patch.bounds, viewport, cx))
        });
        if card.is_none() {
            self.card.set(None);
        }
        let patches = patches.map(|patches| patches.iter().map(patch_element).collect::<Vec<_>>());
        let patch_outline = hovered_patch.map(|(_, patch)| {
            outline(
                patch.bounds.dilate(px(2.)),
                px(2.),
                theme::semantic(cx).accent.solid,
            )
        });

        let hint_here = session
            .cursor
            .map_or(self.monitor == 0, |cursor| cursor.monitor == self.monitor);
        let hints = match (settled, session.mode) {
            (Some(_), Mode::Text) => strings(cx).text_hints,
            (Some(_), Mode::Translate) => strings(cx).translate_hints,
            _ => strings(cx).hints,
        };
        let magnifier = session
            .magnifier()
            .filter(|cursor| cursor.monitor == self.monitor)
            .map(|cursor| magnifier(screen, cursor.at, k, viewport, cx));
        let chip = selection
            .or(hovered)
            .map(|rect| self.chip(session, rect, logical(rect, k), cx));
        let toolbar = settled.map(|rect| self.toolbar(session, logical(rect, k), viewport, cx));
        let handles = selection.map(|rect| handles(rect, k, cx));

        let monitor = self.monitor;
        let to_pixels = move |position: gpui::Point<Pixels>| Point {
            x: (f32::from(position.x) * k).floor() as i32,
            y: (f32::from(position.y) * k).floor() as i32,
        };
        let session_entity = self.session.clone();
        let card_bounds = self.card.clone();
        let listeners = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let session = session_entity.clone();
                let card = card_bounds.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let at = to_pixels(event.position);
                        let over_card = card
                            .get()
                            .is_some_and(|card| card.dilate(px(GAP)).contains(&event.position));
                        session.update(cx, |session, cx| {
                            session.moved(monitor, at, over_card, cx);
                        });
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
        let hole = selection.or(hovered).map(|rect| logical(rect, k));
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
                    let clicks = event.click_count;
                    this.session.update(cx, |session, cx| {
                        session.press(monitor, at, clicks, radius_px, cx);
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
            .children(text_marks)
            .children(patches.into_iter().flatten())
            .children(mask(hole, viewport, cx))
            .when(chrome, |overlay| {
                overlay
                    .children(
                        hole.map(|rect| outline(rect, px(1.), theme::semantic(cx).accent.solid)),
                    )
                    .children(patch_outline)
                    .children(handles.into_iter().flatten())
                    .children(chip)
                    .children(hint_here.then(|| hint_bar(hints, cx)))
                    .children(magnifier)
                    .children(toolbar)
                    .children(card)
            })
            .child(listeners)
            .into_any_element()
    }
}

impl OverlayView {
    /// 三段切换、译文模式的目标语言，加上当前模式的按钮，按 [`geometry::toolbar_origin`] 摆放。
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
        let language = (session.mode == Mode::Translate).then(|| self.language(session, cx));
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
                    .shadow(tight_shadow(cx))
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
                    .children(language)
                    .child(kwikpaste_ui::separator(cx))
                    .children(actions),
            )
            .into_any_element()
    }

    /// 目标语言下拉：显示这次实际译成的语言（回复前是手动选的或首选语言），有原文语种时带上它。
    fn language(&self, session: &Session, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let translation = session.translation.done();
        let target = translation
            .map(|translation| translation.target.clone())
            .or_else(|| session.target.clone())
            .unwrap_or_else(|| crate::host::context(cx).first_language.clone());
        let label = match translation.and_then(|translation| translation.source.as_deref()) {
            Some(source) => format!("{} → {}", language_name(source), language_name(&target)),
            None => language_name(&target).to_owned(),
        };
        let session = self.session.clone();
        MenuTrigger::new("target")
            .flex()
            .items_center()
            .gap(space(1.))
            .h(space(6.))
            .px(space(2.))
            .rounded(radius::SM)
            .bg(tokens.fill.subtle)
            .hover(|style| style.bg(tokens.fill.hover))
            .kp_text(TextSize::Xs)
            .text_color(tokens.text.primary)
            .child(label)
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(space(3.))
                    .color(tokens.text.muted),
            )
            .dropdown(move |_, _| {
                LANGUAGES
                    .iter()
                    .map(|&(code, name)| {
                        let session = session.clone();
                        MenuItem::new(name, move |_, cx| {
                            session.update(cx, |session, cx| session.set_target(code, cx));
                        })
                        .checked(target == code)
                        .into()
                    })
                    .collect()
            })
    }

    /// 选区左上角外侧的状态条：框选时是尺寸，文字、译文模式是识别、翻译的进度和结果，
    /// 失败时带「重试」。上方放不下时放进选区内。
    fn chip(&self, session: &Session, rect: Rect, bounds: Bounds<Pixels>, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let strings = strings(cx);
        let size = || -> (SharedString, Option<Hsla>, bool) {
            (
                format!("{} × {}", rect.width(), rect.height()).into(),
                None,
                false,
            )
        };
        let done = tokens.status.success.solid;
        let failed = tokens.status.danger.solid;
        let (text, dot, retry) = match &session.status {
            Status::Failed(message) => (message.clone(), Some(failed), false),
            Status::Empty
                if session.selection.is_none()
                    || session.drag.is_some()
                    || session.mode == Mode::Image =>
            {
                size()
            }
            Status::Empty => match &session.recognition {
                Stage::Idle | Stage::Running => (strings.recognizing.into(), None, false),
                Stage::Failed(message) => (message.clone(), Some(failed), true),
                Stage::Done(recognition) if recognition.paragraphs.is_empty() => {
                    (strings.no_text.into(), None, false)
                }
                Stage::Done(recognition) if session.mode == Mode::Text => (
                    (strings.recognized)(
                        recognition.lines.len(),
                        strings.engine(&recognition.engine),
                        recognition.elapsed.as_millis(),
                    )
                    .into(),
                    Some(done),
                    false,
                ),
                Stage::Done(_) => match &session.translation {
                    Stage::Idle | Stage::Running => (strings.translating.into(), None, false),
                    Stage::Failed(message) => (message.clone(), Some(failed), true),
                    Stage::Done(translation) => (
                        (strings.translated)(
                            translation.texts.len(),
                            strings.provider(&translation.provider),
                            translation.elapsed.as_millis(),
                        )
                        .into(),
                        Some(done),
                        false,
                    ),
                },
            },
        };

        let height = px(22.);
        let top = if bounds.top() >= height + px(GAP / 2.) {
            bounds.top() - height - px(GAP / 2.)
        } else {
            bounds.top() + px(GAP / 2.)
        };
        let session = self.session.clone();
        div()
            .absolute()
            .left(bounds.left())
            .top(top)
            .h(height)
            .flex()
            .items_center()
            .gap(space(1.5))
            .px(space(2.))
            .rounded(radius::XS)
            .bg(tokens.surface.overlay)
            .shadow(tight_shadow(cx))
            .kp_text(TextSize::Xs)
            .text_color(tokens.text.primary)
            .whitespace_nowrap()
            .children(dot.map(|color| div().flex_none().size(px(6.)).rounded_full().bg(color)))
            .child(text)
            .when(retry, |chip| {
                chip.child(
                    div()
                        .id("retry")
                        .cursor_pointer()
                        .text_color(tokens.accent.text)
                        .hover(|style| style.text_color(tokens.accent.text_hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            session.update(cx, |session, cx| session.retry(cx));
                        })
                        .child(strings.retry),
                )
            })
            .into_any_element()
    }

    /// 悬停一段时旁边的原文卡片，带「复制原文」「复制本段译文」。放在段落右边，放不下放左边。
    fn card(
        &self,
        index: usize,
        paragraph: &Paragraph,
        patch: Bounds<Pixels>,
        viewport: gpui::Size<Pixels>,
        cx: &App,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let strings = strings(cx);
        let measured = self.card.get().map(|card| card.size);
        let size = measured.unwrap_or(size(px(CARD_WIDTH), px(0.)));
        let gap = px(GAP);
        let left = if patch.right() + gap + size.width <= viewport.width {
            patch.right() + gap
        } else {
            (patch.left() - gap - size.width).max(px(0.))
        };
        let top = patch.top().min(viewport.height - size.height).max(px(0.));

        let copy = |id: &'static str, label: &'static str, original: bool| {
            let session = self.session.clone();
            Button::new(id, label).small().on_click(move |_, _, cx| {
                session.update(cx, |session, cx| {
                    session.copy_paragraph(index, original, cx);
                });
            })
        };
        let card = self.card.clone();
        div()
            .absolute()
            .left(left)
            .top(top)
            .when(measured.is_none(), |card| card.invisible())
            .on_children_prepainted(move |bounds, window, _| {
                let laid_out = bounds.first().copied();
                if laid_out.map(|bounds| bounds.size) != card.get().map(|bounds| bounds.size) {
                    window.request_animation_frame();
                }
                card.set(laid_out);
            })
            .child(
                div()
                    .id("card")
                    .w(px(CARD_WIDTH))
                    .flex()
                    .flex_col()
                    .gap(space(1.))
                    .p(space(3.))
                    .rounded(radius::MD)
                    .bg(tokens.surface.overlay)
                    .shadow(tight_shadow(cx))
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.muted)
                            .child(strings.original),
                    )
                    .child(
                        div()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.primary)
                            .line_clamp(8)
                            .text_ellipsis()
                            .child(paragraph.text.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(space(2.))
                            .pt(space(1.))
                            .child(copy("copy-original", strings.copy_original, true))
                            .child(copy("copy-paragraph", strings.copy_paragraph, false)),
                    ),
            )
            .into_any_element()
    }
}

/// 按界面字体量出一行文字每个字符边界的横坐标（文字层用）。
pub fn measure(text: &str, window: &Window) -> Vec<f32> {
    let run = TextRun {
        len: text.len(),
        font: ui_font(),
        ..TextRun::default()
    };
    let layout = window
        .text_system()
        .layout_line(text, px(MEASURE_FONT_SIZE), &[run], None);
    text.char_indices()
        .map(|(index, _)| layout.x_for_index(index).as_f32())
        .chain(std::iter::once(layout.width.as_f32()))
        .collect()
}

/// 正文字体（常规字重）：译文排版和量宽都用它，和 [`wrap_rows`] 折行用的一致。
fn ui_font() -> Font {
    let mut font = gpui::font(fonts::UI_FAMILY);
    font.fallbacks = Some(fonts::ui_fallbacks());
    font.weight = FontWeight::NORMAL;
    font
}

/// 每段译文：取色、按框宽折行、缩字号（逻辑像素）。`image` 是选区。
fn lay_out(
    paragraphs: &[Paragraph],
    texts: &[String],
    screen: &Monitor,
    image: Rect,
    k: f32,
    cx: &App,
) -> Vec<Patch> {
    paragraphs
        .iter()
        .enumerate()
        .map(|(index, paragraph)| {
            let text = texts.get(index).map_or("", |text| text.trim());
            let area = Rect {
                left: paragraph.area.left.floor() as i32,
                top: paragraph.area.top.floor() as i32,
                right: paragraph.area.right.ceil() as i32,
                bottom: paragraph.area.bottom.ceil() as i32,
            };
            let colors = layout::sample(area, image, |at| screen.rgb(at));
            let bounds = logical(area, k);
            let width = bounds.size.width;
            let fit = layout::fit(
                f32::from(bounds.size.height),
                layout::START_RATIO * paragraph.line_height / k,
                |font_size| wrap_rows(text, width, px(font_size), cx).len(),
            );
            let rows = wrap_rows(text, width, px(fit.font_size), cx);
            let text = rows
                .into_iter()
                .filter_map(|row| text.get(row))
                .collect::<Vec<_>>()
                .join("\n");
            Patch {
                bounds: Bounds::new(bounds.origin, size(width, px(fit.height))),
                colors,
                font_size: fit.font_size,
                text: text.into(),
            }
        })
        .collect()
}

/// 截图像素的颜色（取自截图，不是界面配色）。
fn pixel_color([r, g, b]: [u8; 3]) -> Hsla {
    gpui::rgb(u32::from_be_bytes([0, r, g, b])).into()
}

fn patch_element(patch: &Patch) -> AnyElement {
    div()
        .absolute()
        .left(patch.bounds.left())
        .top(patch.bounds.top())
        .w(patch.bounds.size.width)
        .h(patch.bounds.size.height)
        .flex()
        .flex_col()
        .justify_center()
        .overflow_hidden()
        .bg(pixel_color(patch.colors.background))
        .text_color(pixel_color(patch.colors.text))
        .font(ui_font())
        .text_size(px(patch.font_size))
        .line_height(px(patch.font_size * layout::LINE_HEIGHT))
        .whitespace_nowrap()
        .child(patch.text.clone())
        .into_any_element()
}

/// 文字层：每行一层淡底，选中的部分再叠一层。
fn text_marks(
    layer: &text_layer::TextLayer,
    selected: Option<(usize, usize)>,
    k: f32,
    cx: &App,
) -> AnyElement {
    let colors = theme::components(cx).image_text;
    let regions = layer.regions().map(|quad| (quad, colors.region));
    let highlights = selected
        .map(|(anchor, focus)| layer.highlights(&(anchor.min(focus)..anchor.max(focus))))
        .unwrap_or_default()
        .into_iter()
        .map(|quad| (quad, colors.selection));
    let marks: Vec<_> = regions.chain(highlights).collect();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for (quad, color) in &marks {
                let corner =
                    |(x, y): text_layer::Point| bounds.origin + point(px(x / k), px(y / k));
                let mut path = PathBuilder::fill();
                let [first, rest @ ..] = quad;
                path.move_to(corner(*first));
                for next in rest {
                    path.line_to(corner(*next));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, *color);
                }
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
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
        "s" if secondary => Key::Save,
        "f" if secondary => Key::Pin,
        "d" if secondary => Key::Recognize,
        "t" if secondary => Key::Translate,
        "z" if secondary && keystroke.modifiers.shift => Key::Redo,
        "z" if secondary => Key::Undo,
        "y" if secondary => Key::Redo,
        "delete" | "backspace" => Key::Delete,
        "l" if !secondary => Key::LongShot,
        "v" if !secondary => Key::Tool(0),
        "space" => Key::Space,
        digit if !secondary => match digit.parse::<u8>() {
            Ok(n @ 1..=8) => Key::Tool(n),
            _ => return None,
        },
        _ => return None,
    })
}

fn cursor_style(
    session: &Session,
    selection: Option<Rect>,
    cursor: Option<Point>,
    k: f32,
) -> CursorStyle {
    let handle = match session.drag {
        Some(Drag::Handle { handle, .. }) => Some(handle),
        Some(Drag::Select { .. }) => None,
        None => selection
            .zip(cursor)
            .and_then(|(rect, at)| geometry::handle_at(rect, at, (HANDLE_HIT * k).round() as i32)),
    };
    let on_text = |at: Point| {
        session.text_layer().is_some_and(|layer| {
            layer
                .line_at((at.x as f32 + 0.5, at.y as f32 + 0.5))
                .is_some()
        })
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
            if cursor.is_some_and(on_text) {
                CursorStyle::IBeam
            } else {
                CursorStyle::Arrow
            }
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

/// 贴着选区的工具条、标签和原文卡片只留描边和最近一层投影：菜单那种长投影会落进选区，
/// 把截图压出一片灰。
fn tight_shadow(cx: &App) -> Vec<BoxShadow> {
    theme::semantic(cx)
        .shadow
        .float()
        .into_iter()
        .take(2)
        .collect()
}

fn outline(rect: Bounds<Pixels>, width: Pixels, color: Hsla) -> AnyElement {
    div()
        .absolute()
        .left(rect.left())
        .top(rect.top())
        .w(rect.size.width)
        .h(rect.size.height)
        .border(width)
        .border_color(color)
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

fn hint_bar(hints: &'static [crate::strings::Hint], cx: &App) -> AnyElement {
    let tokens = theme::semantic(cx);
    let hints = hints.iter().enumerate().map(|(index, (key, text))| {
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
    screen: &Monitor,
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
    let pixel = |x: i32, y: i32| -> Hsla {
        screen
            .rgb(Point {
                x: at.x + x,
                y: at.y + y,
            })
            .map_or(gpui::black(), pixel_color)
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
