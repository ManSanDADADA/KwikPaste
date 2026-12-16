//! 一块屏的覆盖窗口：定格的截图、标注和文字输入框、文字层或译文、遮罩、选区、手柄、状态条、放大镜、
//! 提示条、工具条和样式条。
//!
//! 截图按 1 像素对 1 物理像素铺满窗口；会话里的坐标都是这块屏的截图像素，
//! 显示时除以 `k`（像素 / 逻辑像素）。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, CursorStyle, DispatchPhase, Entity, FocusHandle,
    Hsla, ImageSource, InteractiveElement as _, IntoElement, KeyDownEvent, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _,
    PathBuilder, Pixels, Render, RenderImage, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, TextRun, Window, canvas, div, img, point,
    prelude::FluentBuilder as _, px, size,
};
use kwikpaste_ui::theme::{self, TextSize, radius, space};
use kwikpaste_ui::{
    Button, Icon, IconName, KpStyled as _, MenuItem, MenuTrigger, TextArea, TooltipExt as _,
};

use super::session::{Action, Drag, Press, Restyle, Session, Stage, Status, View};
use super::typeset::{Patch, lay_out};
use crate::annotate::model::{self, Color, Filter, Grip, Level, Shape};
use crate::annotate::paint::{self, TEXT_LINE_HEIGHT, ui_font};
use crate::annotate::pixels;
use crate::annotate::tools::{Tool, Variant};
use crate::capture::Monitor;
use crate::geometry::{self, Handle, Point, Rect};
use crate::keys::{Key, arrow_step};
use crate::paragraphs::Paragraph;
use crate::strings::{
    LANGUAGES, PIN, RECOGNIZE, REDO, SAVE, TRANSLATE, UNDO, language_name, strings,
};
use crate::text_layer;

/// 选区手柄的边长（逻辑像素）；选中标注的抓点小一号。判定半径见 `session::HANDLE_HIT`。
const HANDLE_SIZE: f32 = 7.;
const GRIP_SIZE: f32 = 5.;
/// 样式条的高度，与工具条的间距。
const STYLE_BAR_HEIGHT: f32 = 36.;
const STYLE_BAR_GAP: f32 = 4.;
/// 放大镜：光标周围 15×15 像素，每像素 8 倍。
const MAGNIFIER_CELLS: i32 = 15;
const MAGNIFIER_ZOOM: f32 = 8.;
/// 工具条、标签、原文卡片离选区或段落的距离。
const GAP: f32 = 8.;
/// 量字符位置用的字号，只用比例。
const MEASURE_FONT_SIZE: f32 = 16.;
const CARD_WIDTH: f32 = 280.;

/// 马赛克、模糊结果图的缓存键：标注 id、区域、马赛克还是模糊、强度。
type FilterKey = (u64, Rect, Filter, Level);

struct CachedLayout {
    key: (u64, usize),
    scale: f32,
    texts: Vec<String>,
    patches: Rc<Vec<Patch>>,
}

impl CachedLayout {
    /// 预览可能乱序抵达，最终校验也可能撤回预览。只复用同次翻译中首个改动之前的段落。
    fn prefix(&self, id: u64, scale: f32, texts: &[String]) -> &[Patch] {
        if self.key.0 != id || self.scale != scale {
            return &[];
        }
        let keep = self
            .texts
            .iter()
            .zip(texts)
            .take_while(|(a, b)| a == b)
            .count();
        self.patches.get(..keep).unwrap_or_default()
    }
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
    patches: Option<CachedLayout>,
    /// 马赛克、模糊的结果图和它盖住的范围（区域在屏内的部分）。
    filters: Vec<(FilterKey, (Rect, Arc<RenderImage>))>,
    /// 上次看到会话时正在输入文字。
    typing: bool,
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
        cx.observe_in(&session, window, |this, session, window, cx| {
            // 输入结束时输入框连同焦点一起没了：焦点回到覆盖层，macOS 的按键才进得来。
            let typing = session.read(cx).editing.is_some();
            if this.typing && !typing {
                window.focus(&this.focus, cx);
            }
            this.typing = typing;
            cx.notify();
        })
        .detach();
        Self {
            session,
            monitor,
            focus,
            toolbar: Rc::default(),
            card: Rc::default(),
            patches: None,
            filters: Vec::new(),
            typing: false,
        }
    }

    /// 马赛克、模糊的结果图：区域、强度变了才重新生成，不再用的从窗口的图集里删掉。
    fn update_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let screen = session.monitors.get(self.monitor);
        let here = session
            .selection
            .is_some_and(|selection| selection.monitor == self.monitor);
        let wanted = session
            .annotations
            .items()
            .iter()
            .filter(|_| here)
            .filter_map(|annotation| match annotation.shape {
                Shape::Filter { rect, filter } => {
                    Some((annotation.id, rect, filter, annotation.style.level))
                }
                _ => None,
            });
        let mut kept = Vec::new();
        for key in wanted {
            match self.filters.iter().position(|(cached, _)| *cached == key) {
                Some(index) => kept.push(self.filters.swap_remove(index)),
                None => {
                    if let Some(patch) = screen.and_then(|screen| filter_image(screen, key)) {
                        kept.push((key, patch));
                    }
                }
            }
        }
        let stale = std::mem::replace(&mut self.filters, kept);
        for (_, (_, image)) in stale {
            cx.drop_image(image, Some(window));
        }
    }

    /// 量出文字标注的宽高，和记着的不一样就写回（命中和选中框用，不算一步撤销）。
    /// 正在输入的那个不量。
    fn measure_texts(&self, window: &Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if session
            .selection
            .is_none_or(|selection| selection.monitor != self.monitor)
        {
            return;
        }
        let Some(screen) = session.monitors.get(self.monitor) else {
            return;
        };
        let k = scale(screen, window);
        let editing = session.editing.as_ref().map(|edit| edit.id);
        let measured: Vec<(u64, (i32, i32))> = session
            .annotations
            .items()
            .iter()
            .filter(|annotation| Some(annotation.id) != editing)
            .filter_map(|annotation| {
                let Shape::Text { text, extent, .. } = &annotation.shape else {
                    return None;
                };
                let (width, height) = text_size(text, annotation.style.level.font(), window);
                let next = ((width * k).ceil() as i32, (height * k).ceil() as i32);
                (next != *extent).then_some((annotation.id, next))
            })
            .collect();
        if measured.is_empty() {
            return;
        }
        self.session.update(cx, |session, _| {
            for (id, next) in measured {
                session.annotations.update(id, |annotation| {
                    if let Shape::Text { extent, .. } = &mut annotation.shape {
                        *extent = next;
                    }
                });
            }
        });
    }
}

/// 这块屏的截图像素 / 窗口的逻辑像素。
pub(super) fn scale(screen: &Monitor, window: &Window) -> f32 {
    screen.width as f32 / f32::from(window.viewport_size().width).max(1.)
}

/// 文字标注画出来的宽高（逻辑像素）：最宽一行的宽，行数乘行高，同 [`paint::element`] 的排法。
fn text_size(text: &str, font_size: f32, window: &Window) -> (f32, f32) {
    let width = text
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let run = TextRun {
                len: line.len(),
                font: ui_font(),
                ..TextRun::default()
            };
            let layout = window
                .text_system()
                .layout_line(line, px(font_size), &[run], None);
            layout.width.as_f32()
        })
        .fold(0., f32::max);
    let lines = text.split('\n').count();
    (width, lines as f32 * font_size * TEXT_LINE_HEIGHT)
}

/// 区域在屏内的部分打上马赛克或模糊，做成图片。
fn filter_image(
    screen: &Monitor,
    (_, rect, filter, level): FilterKey,
) -> Option<(Rect, Arc<RenderImage>)> {
    let shown = rect.intersect(screen.pixel_bounds())?;
    let bgra = screen.bgra(shown)?;
    let (width, height) = (shown.width() as usize, shown.height() as usize);
    let filtered = match filter {
        Filter::Mosaic => pixels::mosaic(&bgra, width, height, level.mosaic_block()),
        Filter::Blur => pixels::blur(&bgra, width, height, level.blur_radius()),
    };
    let image = image::RgbaImage::from_raw(width as u32, height as u32, filtered)?;
    Some((
        shown,
        Arc::new(RenderImage::new(vec![image::Frame::new(image)])),
    ))
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_filters(window, cx);
        self.measure_texts(window, cx);
        let viewport = window.viewport_size();
        let session = self.session.read(cx);
        let Some(screen) = session.monitors.get(self.monitor) else {
            return div().into_any_element();
        };
        let k = scale(screen, window);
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
        let cursor_style = cursor_style(session, self.monitor, cursor, k);
        // 导出的那一帧只画截图、标注或译文和遮罩。
        let chrome = !session.exporting;
        let settled = selection.filter(|_| !session.adjusting());
        let shot = session.view == View::Shot;
        let annotations = selection
            .filter(|_| shot && !session.annotations.is_empty())
            .map(|rect| self.annotation_layer(session, rect, k));
        let selected_marks = selection
            .filter(|_| shot && session.editing.is_none())
            .map(|_| selected_marks(session, k, cx));
        let text_input = selection.and_then(|_| text_input(session, k, window, cx));

        let text_marks = selection
            .and(session.text_layer())
            .map(|layer| text_marks(layer, session.text_selection, k, cx));
        let translation = settled.filter(|_| session.show_translation()).and(
            session
                .recognition
                .done()
                .zip(session.display_translation()),
        );
        let patches = match translation {
            Some((recognition, (key, texts))) => {
                if self
                    .patches
                    .as_ref()
                    .map(|layout| (layout.key, layout.scale))
                    != Some((key, k))
                    && let Some(rect) = selection
                {
                    let started = Instant::now();
                    let prefix = self
                        .patches
                        .as_ref()
                        .map_or(&[][..], |layout| layout.prefix(key.0, k, texts));
                    let patches = lay_out(
                        &recognition.paragraphs,
                        texts,
                        prefix,
                        screen,
                        rect,
                        &session.masks,
                        (window, cx),
                    );
                    log::info!(
                        "laid out {} paragraphs ({} reused) in {} ms",
                        patches.len(),
                        prefix.len(),
                        started.elapsed().as_millis()
                    );
                    self.patches = Some(CachedLayout {
                        key,
                        scale: k,
                        texts: if key.1 > 0 {
                            texts.to_vec()
                        } else {
                            Vec::new()
                        },
                        patches: Rc::new(patches),
                    });
                }
                self.patches.as_ref().map(|layout| &layout.patches)
            }
            None => None,
        };
        let hovered_patch = session
            .hovered_paragraph
            .filter(|_| chrome)
            .and_then(|index| Some((index, patches?.get(index)?)));
        let card = hovered_patch.and_then(|(index, patch)| {
            let paragraph = session.recognition.done()?.paragraphs.get(index)?;
            let translation = session.translation.done()?.texts.get(index)?;
            Some(self.card(index, paragraph, translation, patch.bounds, viewport, cx))
        });
        if card.is_none() {
            self.card.set(None);
        }
        let hit_patches = patches
            .filter(|_| session.translation.done().is_some())
            .cloned();
        let patches = patches.map(|patches| {
            patches
                .iter()
                .filter_map(Patch::element)
                .collect::<Vec<_>>()
        });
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
        let hints = match (settled, session.view) {
            (Some(_), View::Shot) => strings(cx).shot_hints,
            (Some(_), View::Text) => strings(cx).text_hints,
            (Some(_), View::Translate) => strings(cx).translate_hints,
            (None, _) => strings(cx).hints,
        };
        let magnifier = session
            .magnifier()
            .filter(|cursor| cursor.monitor == self.monitor)
            .map(|cursor| magnifier(screen, cursor.at, k, viewport, cx));
        let chip = selection
            .or(hovered)
            .map(|rect| self.chip(session, rect, logical(rect, k), cx));
        // 平移时收起工具条，等松手再定位；单击或双击时不让它闪烁。
        let settled = settled.filter(|rect| {
            !matches!(session.drag, Some(Drag::MoveSelection { start, .. }) if start.rect != *rect)
        });
        let toolbar_bounds = settled.and_then(|rect| {
            let measured = self.toolbar.get()?;
            let origin = geometry::toolbar_origin(logical(rect, k), measured, viewport, px(GAP));
            Some(Bounds::new(origin, measured))
        });
        let toolbar = settled.map(|_| self.toolbar(session, toolbar_bounds, cx));
        let style_bar = settled
            .zip(toolbar_bounds)
            .filter(|_| shot)
            .and_then(|(rect, toolbar)| {
                let origin = style_bar_origin(logical(rect, k), toolbar, viewport);
                self.style_bar(session, origin, cx)
            });
        let handles = selection.map(|rect| {
            Handle::ALL
                .into_iter()
                .map(|handle| handle_mark(handle.anchor(rect), HANDLE_SIZE, k, cx))
                .collect::<Vec<_>>()
        });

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
                let hit_patches = hit_patches.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let at = to_pixels(event.position);
                        let over_card = card
                            .get()
                            .is_some_and(|card| card.dilate(px(GAP)).contains(&event.position));
                        session.update(cx, |session, cx| {
                            if !over_card {
                                session.hovered_paragraph =
                                    hit_patches.as_ref().and_then(|patches| {
                                        patches.iter().position(|patch| {
                                            patch.bounds.contains(&event.position)
                                        })
                                    });
                            }
                            session.moved(monitor, at, cx);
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

        let hole = selection.or(hovered).map(|rect| logical(rect, k));
        div()
            .id("overlay")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(cursor_style)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let Some(key) = key(event) else {
                    return;
                };
                // 正在输入时按键都归输入框（不当工具快捷键），只有 `Esc` 结束输入。
                if this.session.read(cx).editing.is_some() {
                    if key == Key::Escape {
                        cx.stop_propagation();
                        this.session
                            .update(cx, |session, cx| session.end_typing(cx));
                    }
                    return;
                }
                cx.stop_propagation();
                this.session.update(cx, |session, cx| session.key(key, cx));
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                let key = Key::Shift(event.modifiers.shift);
                this.session.update(cx, |session, cx| session.key(key, cx));
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let at = to_pixels(event.position);
                    let clicks = event.click_count;
                    this.session.update(cx, |session, cx| {
                        session.press(monitor, at, clicks, k, window, cx);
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
            .children(annotations)
            .children(text_input)
            .children(text_marks)
            .children(patches.into_iter().flatten())
            .children(
                session
                    .masks
                    .iter()
                    .filter(|_| !shot && selection.is_some())
                    .map(|rect| {
                        let bounds = logical(*rect, k);
                        div()
                            .absolute()
                            .left(bounds.left())
                            .top(bounds.top())
                            .w(bounds.size.width)
                            .h(bounds.size.height)
                            .bg(paint::color(Color::Black))
                    }),
            )
            .children(mask(hole, viewport, cx))
            .when(chrome, |overlay| {
                overlay
                    .children(
                        hole.map(|rect| outline(rect, px(1.), theme::semantic(cx).accent.solid)),
                    )
                    .children(patch_outline)
                    .children(selected_marks.into_iter().flatten())
                    .children(handles.into_iter().flatten())
                    .children(chip)
                    .children(hint_here.then(|| {
                        if let Some(message) = session.unavailable_at_start {
                            hint_bar(&[("", message)], cx)
                        } else {
                            hint_bar(hints, cx)
                        }
                    }))
                    .children(magnifier)
                    .children(toolbar)
                    .children(style_bar)
                    .children(card)
            })
            .child(listeners)
            .into_any_element()
    }
}

impl OverlayView {
    /// 当前视图的按钮按段排开，段之间画分隔线；截图视图前面是标注工具和撤销、重做两段，
    /// 译文视图的目标语言放在「‹ 截图」那一段后面。`bounds` 是按上一帧量出的大小用
    /// [`geometry::toolbar_origin`] 摆好的位置，量出来之前不显示。
    fn toolbar(&self, session: &Session, bounds: Option<Bounds<Pixels>>, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let origin = bounds.map_or(point(px(0.), px(0.)), |bounds| bounds.origin);

        let mut groups: Vec<Vec<AnyElement>> = session
            .view
            .actions()
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|&action| self.action_button(session, action, cx))
                    .collect()
            })
            .collect();
        if session.view == View::Translate
            && let Some(group) = groups.get_mut(1)
        {
            group.insert(0, self.language(session, cx));
        }
        if session.view == View::Shot {
            groups.splice(
                0..0,
                [
                    Tool::ALL
                        .into_iter()
                        .map(|tool| self.tool_button(session, tool, cx))
                        .collect(),
                    vec![
                        self.history_button(session, false, cx),
                        self.history_button(session, true, cx),
                    ],
                ],
            );
        }
        let children = separated(groups, cx);

        let toolbar = self.toolbar.clone();
        div()
            .absolute()
            .left(origin.x)
            .top(origin.y)
            .when(bounds.is_none(), |toolbar| toolbar.invisible())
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
                    .gap(space(0.5))
                    .p(space(1.))
                    .rounded(radius::MD)
                    .bg(tokens.surface.overlay)
                    .shadow(tight_shadow(cx))
                    .cursor(CursorStyle::Arrow)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(children),
            )
            .into_any_element()
    }

    /// 标注工具按钮，选中的高亮；悬停显示名称和数字键。
    fn tool_button(&self, session: &Session, tool: Tool, cx: &App) -> AnyElement {
        let strings = strings(cx);
        let (icon, name) = match tool {
            Tool::Select => (IconName::Pointer, strings.tool_select),
            Tool::Shape => (IconName::Square, strings.tool_shape),
            Tool::Line => (IconName::ArrowUpRight, strings.tool_line),
            Tool::Pen => (IconName::PenLine, strings.tool_pen),
            Tool::Highlighter => (IconName::Highlighter, strings.tool_highlighter),
            Tool::Text => (IconName::Type, strings.tool_text),
            Tool::Number => (IconName::NumberCircle, strings.tool_number),
            Tool::Filter => (IconName::Mosaic, strings.tool_filter),
            Tool::Eraser => (IconName::Eraser, strings.tool_eraser),
        };
        let index = Tool::ALL
            .iter()
            .position(|other| *other == tool)
            .unwrap_or(0);
        let key = if index == 0 {
            "V".to_owned()
        } else {
            index.to_string()
        };
        let entity = self.session.clone();
        Button::icon(("tool", index), icon, name)
            .tooltip(format!("{name} {key}"))
            .selected(session.tool == tool)
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| session.set_tool(tool, cx));
            })
            .into_any_element()
    }

    /// 撤销（`redo` 为假）或重做，不能用时置灰。
    fn history_button(&self, session: &Session, redo: bool, cx: &App) -> AnyElement {
        let strings = strings(cx);
        let (icon, name, key, enabled) = if redo {
            (
                IconName::Redo,
                strings.redo,
                REDO,
                session.annotations.can_redo(),
            )
        } else {
            (
                IconName::Undo,
                strings.undo,
                UNDO,
                session.annotations.can_undo(),
            )
        };
        let entity = self.session.clone();
        Button::icon(("history", usize::from(redo)), icon, name)
            .tooltip(format!("{name} {key}"))
            .disabled(!enabled)
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| session.undo(redo, cx));
            })
            .into_any_element()
    }

    /// 样式条：变体、颜色（马赛克 / 模糊没有）、三档，作用于选中的标注或当前工具。
    fn style_bar(
        &self,
        session: &Session,
        origin: gpui::Point<Pixels>,
        cx: &App,
    ) -> Option<AnyElement> {
        let (tool, tools) = session.styled()?;
        let tokens = theme::semantic(cx);
        let style = tools.style(tool);
        let mut groups: Vec<Vec<AnyElement>> = Variant::of(tool)
            .iter()
            .map(|pair| {
                pair.iter()
                    .map(|&variant| self.variant_button(variant, variant.is_on(&tools), cx))
                    .collect()
            })
            .collect();
        if tool != Tool::Filter {
            groups.push(
                Color::ALL
                    .into_iter()
                    .map(|color| self.swatch(color, color == style.color, cx))
                    .collect(),
            );
        }
        groups.push(
            Level::ALL
                .into_iter()
                .map(|level| self.level_button(level, level == style.level, cx))
                .collect(),
        );

        Some(
            div()
                .id("style-bar")
                .absolute()
                .left(origin.x)
                .top(origin.y)
                .h(px(STYLE_BAR_HEIGHT))
                .flex()
                .items_center()
                .gap(space(0.5))
                .px(space(1.))
                .rounded(radius::MD)
                .bg(tokens.surface.overlay)
                .shadow(tight_shadow(cx))
                .cursor(CursorStyle::Arrow)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(separated(groups, cx))
                .into_any_element(),
        )
    }

    fn variant_button(&self, variant: Variant, on: bool, cx: &App) -> AnyElement {
        let strings = strings(cx);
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
        let entity = self.session.clone();
        Button::icon(("variant", variant as usize), icon, name)
            .small()
            .selected(on)
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| {
                    session.restyle(Restyle::Variant(variant), cx);
                });
            })
            .into_any_element()
    }

    /// 色块：选中的外面套一圈。
    fn swatch(&self, color: Color, on: bool, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let entity = self.session.clone();
        div()
            .id(("color", color as usize))
            .flex_none()
            .size(px(22.))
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
    fn level_button(&self, level: Level, on: bool, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let strings = strings(cx);
        let (dot, name) = match level {
            Level::Small => (4., strings.small),
            Level::Medium => (7., strings.medium),
            Level::Large => (11., strings.large),
        };
        let entity = self.session.clone();
        div()
            .id(("level", level as usize))
            .flex_none()
            .size(px(24.))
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

    /// 标注层：放在选区位置、裁掉选区外的部分，标注按先后叠放。正在输入的文字由输入框显示。
    fn annotation_layer(&self, session: &Session, rect: Rect, k: f32) -> AnyElement {
        let bounds = logical(rect, k);
        let origin = Point {
            x: rect.left,
            y: rect.top,
        };
        let editing = session.editing.as_ref().map(|edit| edit.id);
        div()
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .overflow_hidden()
            .children(
                session
                    .annotations
                    .items()
                    .iter()
                    .filter(|annotation| Some(annotation.id) != editing)
                    .map(|annotation| {
                        let patch = self
                            .filters
                            .iter()
                            .find(|((id, ..), _)| *id == annotation.id)
                            .map(|(_, patch)| patch.clone());
                        paint::element(annotation, origin, k, patch)
                    }),
            )
            .into_any_element()
    }

    /// 工具条上的一个按钮：主按钮带图标和文字，「‹ 截图」是文字按钮，其余是图标按钮。
    /// 悬停显示名称和快捷键，不能用时显示原因。
    fn action_button(&self, session: &Session, action: Action, cx: &App) -> AnyElement {
        let strings = strings(cx);
        let view = session.view;
        let (icon, name) = match action {
            Action::Copy => (IconName::Copy, strings.copy),
            Action::Save => (IconName::Download, strings.save),
            Action::Pin => (IconName::PushPin, strings.pin),
            Action::Close => (IconName::Close, strings.close),
            Action::Recognize => (IconName::ScanText, strings.recognize),
            Action::Translate => (IconName::Languages, strings.translate),
            Action::LongShot => (IconName::ScrollText, strings.long_shot),
            Action::Back => (IconName::ChevronLeft, strings.back),
            Action::CopyText => (IconName::Copy, strings.copy_all_text),
            Action::CopyTranslation => (IconName::Copy, strings.copy_translation),
            Action::CopyTranslatedImage => (IconName::GroupImage, strings.copy_translated_image),
        };
        let id = ("action", action as usize);
        let button = if action == view.main_action() {
            Button::new(id, name).primary().with_icon(icon)
        } else if action == Action::Back {
            Button::new(id, name).ghost().with_icon(icon)
        } else {
            Button::icon(id, icon, name)
        };
        let tooltip = session
            .unavailable(action, cx)
            .map(SharedString::from)
            .or_else(|| shortcut(view, action).map(|key| format!("{name} {key}").into()));
        let button = match tooltip {
            Some(tooltip) => button.tooltip(tooltip),
            None => button,
        };
        let entity = self.session.clone();
        button
            .disabled(!session.enabled(action, cx))
            .on_click(move |_, _, cx| {
                entity.update(cx, |session, cx| session.run(action, cx));
            })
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
            .h(space(7.))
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

    /// 选区左上角外侧的状态条：框选时和截图视图里是尺寸，文字、译文视图是识别、翻译的进度和结果，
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
                    || session.view == View::Shot =>
            {
                size()
            }
            Status::Empty => match &session.recognition {
                Stage::Idle | Stage::Running => (strings.recognizing.into(), None, false),
                Stage::Failed(message) => (message.clone(), Some(failed), true),
                Stage::Done(recognition) if recognition.paragraphs.is_empty() => {
                    (strings.no_text.into(), None, false)
                }
                Stage::Done(recognition) if session.view == View::Text => (
                    (strings.recognized)(
                        recognition.lines.len(),
                        strings.engine(&recognition.engine),
                        recognition.elapsed.as_millis(),
                    )
                    .into(),
                    Some(done),
                    false,
                ),
                Stage::Done(recognition) => match &session.translation {
                    Stage::Running if session.translated_count() > 0 => (
                        (strings.progress)(
                            session.translated_count(),
                            recognition.paragraphs.len(),
                        )
                        .into(),
                        None,
                        false,
                    ),
                    Stage::Idle | Stage::Running => (strings.translating.into(), None, false),
                    Stage::Failed(message) => (message.clone(), Some(failed), true),
                    Stage::Done(translation) if translation.changed == 0 => {
                        (strings.unchanged.into(), Some(done), false)
                    }
                    Stage::Done(translation)
                        if self.patches.as_ref().is_some_and(|layout| {
                            layout.key == (translation.id, 0)
                                && layout.patches.iter().any(|item| item.overflow)
                        }) =>
                    {
                        (strings.overflow.into(), Some(done), false)
                    }
                    Stage::Done(translation) => (
                        (strings.translated)(
                            translation.changed,
                            translation.texts.len() - translation.changed,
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
        translation: &str,
        patch: Bounds<Pixels>,
        viewport: gpui::Size<Pixels>,
        cx: &App,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let strings = strings(cx);
        let measured = self.card.get().map(|card| card.size);
        let size = measured.unwrap_or(size(px(CARD_WIDTH), px(0.)));
        let gap = px(GAP);
        let (left, top) = if patch.right() + gap + size.width <= viewport.width {
            (patch.right() + gap, patch.top())
        } else if patch.left() >= size.width + gap {
            (patch.left() - size.width - gap, patch.top())
        } else if patch.bottom() + gap + size.height <= viewport.height {
            (patch.left(), patch.bottom() + gap)
        } else {
            (patch.left(), patch.top() - size.height - gap)
        };
        let left = left.min(viewport.width - size.width).max(px(0.));
        let top = top.min(viewport.height - size.height).max(px(0.));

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
                    .w(px(CARD_WIDTH).min(viewport.width))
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
                            .id(("paragraph-body", index))
                            .max_h(viewport.height * 0.5)
                            .overflow_y_scroll()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.primary)
                            .child(
                                div()
                                    .kp_text(TextSize::Xs)
                                    .text_color(tokens.text.muted)
                                    .child(strings.original),
                            )
                            .child(div().child(paragraph.text.clone()))
                            .when(
                                !translation.is_empty() && translation != paragraph.text,
                                |body| {
                                    body.child(
                                        div()
                                            .pt(space(2.))
                                            .kp_text(TextSize::Xs)
                                            .text_color(tokens.text.muted)
                                            .child(strings.translation),
                                    )
                                    .child(div().child(translation.to_owned()))
                                },
                            ),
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
pub(super) fn logical(rect: Rect, k: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(px(rect.left as f32 / k), px(rect.top as f32 / k)),
        size(px(rect.width() as f32 / k), px(rect.height() as f32 / k)),
    )
}

/// 悬停提示里的快捷键：只写在这个视图里有效的（见 `Session::key`）。
fn shortcut(view: View, action: Action) -> Option<&'static str> {
    if action == view.main_action() {
        return Some("Enter");
    }
    match (view, action) {
        (_, Action::Close) => Some("Esc"),
        (View::Shot, Action::Save) => Some(SAVE),
        (View::Shot, Action::Pin) => Some(PIN),
        (View::Shot, Action::Recognize) => Some(RECOGNIZE),
        (View::Shot, Action::Translate) => Some(TRANSLATE),
        (View::Shot, Action::LongShot) => Some("L"),
        _ => None,
    }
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

/// 拖动中按拖的东西定；没在拖时按在光标处按下会做什么定（见 [`Session::route`]）。
fn cursor_style(session: &Session, monitor: usize, cursor: Option<Point>, k: f32) -> CursorStyle {
    match &session.drag {
        Some(
            Drag::Handle { handle, .. }
            | Drag::Grip {
                grip: Grip::Handle(handle),
                ..
            },
        ) => return resize_cursor(*handle),
        Some(Drag::Move { .. } | Drag::MoveSelection { .. }) => return move_cursor(true),
        Some(_) => return CursorStyle::Crosshair,
        None => {}
    }
    let Some(at) = cursor else {
        return CursorStyle::Crosshair;
    };
    match session.route(monitor, at, k) {
        Press::Handle(handle) | Press::Grip(_, Grip::Handle(handle)) => resize_cursor(handle),
        Press::Move(_) | Press::MoveSelection => move_cursor(false),
        Press::SelectText => {
            let on_text = session.text_layer().is_some_and(|layer| {
                layer
                    .line_at((at.x as f32 + 0.5, at.y as f32 + 0.5))
                    .is_some()
            });
            if on_text {
                CursorStyle::IBeam
            } else {
                CursorStyle::Arrow
            }
        }
        Press::Ignore => CursorStyle::Arrow,
        Press::Grip(..) | Press::Erase | Press::Draw | Press::Reselect => CursorStyle::Crosshair,
    }
}

/// Windows 的 GPUI 把 OpenHand 和 ClosedHand 都显示成箭头，改用可见的手形提示。
fn move_cursor(dragging: bool) -> CursorStyle {
    if cfg!(target_os = "windows") {
        CursorStyle::PointingHand
    } else if dragging {
        CursorStyle::ClosedHand
    } else {
        CursorStyle::OpenHand
    }
}

fn resize_cursor(handle: Handle) -> CursorStyle {
    match handle {
        Handle::TopLeft | Handle::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        Handle::TopRight | Handle::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        Handle::Top | Handle::Bottom => CursorStyle::ResizeUpDown,
        Handle::Left | Handle::Right => CursorStyle::ResizeLeftRight,
    }
}

/// 几段按钮，段之间画分隔线。
fn separated(groups: Vec<Vec<AnyElement>>, cx: &App) -> impl Iterator<Item = AnyElement> + '_ {
    groups
        .into_iter()
        .enumerate()
        .flat_map(move |(index, group)| {
            (index > 0)
                .then(|| kwikpaste_ui::separator(cx).into_any_element())
                .into_iter()
                .chain(group)
        })
}

/// 样式条左上角：左边与工具条对齐；工具条在选区下方时放在工具条下方，否则放在工具条上方；
/// 这一边放不下就换另一边。
fn style_bar_origin(
    selection: Bounds<Pixels>,
    toolbar: Bounds<Pixels>,
    viewport: gpui::Size<Pixels>,
) -> gpui::Point<Pixels> {
    let height = px(STYLE_BAR_HEIGHT);
    let below = toolbar.bottom() + px(STYLE_BAR_GAP);
    let above = toolbar.top() - px(STYLE_BAR_GAP) - height;
    let fits_below = below + height <= viewport.height;
    let y = if (toolbar.top() >= selection.bottom() && fits_below) || above < px(0.) {
        below
    } else {
        above
    };
    point(toolbar.left(), y)
}

/// 选中的标注：外框画 1 像素强调色框，矩形类、线的抓点比选区手柄小一号。
fn selected_marks(session: &Session, k: f32, cx: &App) -> Vec<AnyElement> {
    let Some(annotation) = session
        .annotations
        .selected
        .and_then(|id| session.annotations.get(id))
    else {
        return Vec::new();
    };
    let frame = model::bounds(&annotation.shape, annotation.style, k);
    std::iter::once(outline(
        logical(frame, k),
        px(1.),
        theme::semantic(cx).accent.solid,
    ))
    .chain(
        session
            .annotations
            .grips()
            .into_iter()
            .map(|(_, at)| handle_mark(at, GRIP_SIZE, k, cx)),
    )
    .collect()
}

/// 正在输入的文字：输入框放在文字的位置，字体、字号、颜色和画出来的一样，宽度随内容。
fn text_input(session: &Session, k: f32, window: &Window, cx: &App) -> Option<AnyElement> {
    let edit = session.editing.as_ref()?;
    let annotation = session.annotations.get(edit.id)?;
    let Shape::Text { at, .. } = &annotation.shape else {
        return None;
    };
    let font_size = annotation.style.level.font();
    let (width, _) = text_size(&edit.input.value(cx), font_size, window);
    let inset = TextArea::BARE_INSET;
    Some(
        div()
            .absolute()
            .left(px(at.x as f32 / k) - inset)
            .top(px(at.y as f32 / k))
            // 多留一个字宽给光标和输入框的右边距，不然输入框会横向滚动。
            .w(px(width + font_size) + inset * 2.)
            .font(ui_font())
            .text_color(paint::color(annotation.style.color))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(TextArea::new(&edit.input).bare(px(font_size), px(font_size * TEXT_LINE_HEIGHT)))
            .into_any_element(),
    )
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

/// 手柄、抓点：白底强调色边的小方块，中心在 `at`（像素），边长 `side`（逻辑像素）。
fn handle_mark(at: Point, side: f32, k: f32, cx: &App) -> AnyElement {
    let tokens = theme::semantic(cx);
    div()
        .absolute()
        .left(px(at.x as f32 / k - side / 2.))
        .top(px(at.y as f32 / k - side / 2.))
        .size(px(side))
        .bg(tokens.white)
        .border_1()
        .border_color(tokens.accent.solid)
        .into_any_element()
}

fn hint_bar(hints: &[crate::strings::Hint], cx: &App) -> AnyElement {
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
            .map_or(gpui::black(), super::typeset::color)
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
