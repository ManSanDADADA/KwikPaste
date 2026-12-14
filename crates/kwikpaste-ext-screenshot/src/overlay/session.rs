//! 覆盖层会话：所有屏的截图、窗口列表、选区、拖动、视图、识别和翻译结果、状态条。
//! 各屏的窗口都观察它。
//!
//! 选区只在一块屏里（起点所在的屏），坐标是这块屏的截图像素。识别、翻译结果属于当前选区，
//! 选区一变就作废，按当前视图重新来。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, Context, SharedString};
use image::{RgbImage, RgbaImage, buffer::ConvertBuffer as _, imageops};
use kwikpaste_ext_protocol::{
    ScreenshotContent, ScreenshotContext, ScreenshotEvent, ScreenshotMode, ScreenshotReply,
    TextLine, TranslateAvailability,
};

use super::view;
use crate::capture::{self, Capture, Monitor};
use crate::geometry::{self, Handle, Point, Rect};
use crate::host;
use crate::keys::Key;
use crate::paragraphs::{self, Area, Paragraph};
use crate::scroll;
use crate::strings::strings;
use crate::text_layer::{self, TextLayer};

/// 选区定下来之后等这么久再识别：连按方向键微调时只识别最后一次。
const SETTLE: Duration = Duration::from_millis(150);

/// 选区定下后的视图：截图视图，或识字、翻译之后的文字视图、译文视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Shot,
    Text,
    Translate,
}

impl From<ScreenshotMode> for View {
    fn from(mode: ScreenshotMode) -> Self {
        match mode {
            ScreenshotMode::Capture => View::Shot,
            ScreenshotMode::Ocr => View::Text,
            ScreenshotMode::Translate => View::Translate,
        }
    }
}

impl View {
    /// 工具条上这个视图的按钮，按段分开（段之间画分隔线），顺序即显示顺序；最后一个是主按钮。
    pub fn actions(self) -> &'static [&'static [Action]] {
        match self {
            View::Shot => &[
                &[
                    Action::LongShot,
                    Action::Pin,
                    Action::Recognize,
                    Action::Translate,
                    Action::Save,
                ],
                &[Action::Close, Action::Copy],
            ],
            View::Text => &[
                &[Action::Back],
                &[Action::Translate, Action::Pin],
                &[Action::Close, Action::CopyText],
            ],
            View::Translate => &[
                &[Action::Back],
                &[Action::CopyTranslatedImage, Action::Pin],
                &[Action::Close, Action::CopyTranslation],
            ],
        }
    }

    /// `Enter` 执行的主操作。
    pub fn main_action(self) -> Action {
        match self {
            View::Shot => Action::Copy,
            View::Text => Action::CopyText,
            View::Translate => Action::CopyTranslation,
        }
    }

    /// 这个视图现在不能用的原因（悬停提示）；能用时为 `None`。
    fn unavailable(self, cx: &App) -> Option<&'static str> {
        let context = host::context(cx);
        let strings = strings(cx);
        match self {
            View::Shot => None,
            _ if !context.ocr => Some(strings.needs_ocr),
            View::Text => None,
            View::Translate => match context.translate {
                TranslateAvailability::Ready => None,
                TranslateAvailability::NotInstalled => Some(strings.needs_translate),
                TranslateAvailability::Offline => Some(strings.offline),
            },
        }
    }
}

/// 工具条按钮。识字、翻译、返回只换视图，长截图换成长截图窗口，其余执行后关闭覆盖层。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Save,
    Pin,
    Close,
    Recognize,
    Translate,
    LongShot,
    Back,
    CopyText,
    CopyTranslation,
    CopyTranslatedImage,
}

/// 工具条操作失败的原因，显示在状态条上。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Empty,
    Failed(SharedString),
}

/// 识别或翻译的进度。
#[derive(Debug, Default)]
pub enum Stage<T> {
    #[default]
    Idle,
    Running,
    Done(T),
    Failed(SharedString),
}

impl<T> Stage<T> {
    pub fn done(&self) -> Option<&T> {
        match self {
            Stage::Done(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Recognition {
    /// 主程序给的行，坐标相对选区图片（归一化），存入历史时原样带上。
    pub lines: Vec<TextLine>,
    pub engine: String,
    pub elapsed: Duration,
    pub layer: TextLayer,
    pub paragraphs: Vec<Paragraph>,
}

#[derive(Debug)]
pub struct Translation {
    /// 每次翻译不同，译文排版按它缓存。
    pub id: u64,
    /// 与段落一一对应。
    pub texts: Vec<String>,
    pub source: Option<String>,
    pub target: String,
    pub provider: String,
    pub elapsed: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub monitor: usize,
    pub rect: Rect,
}

/// 光标所在的屏和截图像素坐标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub monitor: usize,
    pub at: Point,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
    /// 左键按下：移动不到 4 像素松开是单击（选中窗口），否则是拖动框选。
    Select { monitor: usize, from: Point },
    /// 拖手柄改大小。
    Handle {
        handle: Handle,
        from: Point,
        start: Rect,
    },
}

pub struct Session {
    pub monitors: Vec<Monitor>,
    /// 截屏那一刻的顶层窗口（屏幕坐标），按 Z 序从上到下。
    windows: Vec<Rect>,
    pub view: View,
    pub selection: Option<Selection>,
    /// 最近一次非空的选区：存入历史用（“有过选区”）。
    last: Option<Selection>,
    pub drag: Option<Drag>,
    pub cursor: Option<Cursor>,
    /// Shift 按着（译文视图按住看原图）。
    pub shift: bool,
    pub status: Status,
    pub recognition: Stage<Recognition>,
    pub translation: Stage<Translation>,
    /// 文字视图的选区：锚点和焦点（整段文字里的字符序号）。
    pub text_selection: Option<(usize, usize)>,
    /// 正在拖选文字。
    selecting: bool,
    /// 译文视图下光标所在的段落。
    pub hovered_paragraph: Option<usize>,
    /// 下拉里手动选的目标语言；`None` 时按翻译设置的方向。只影响这一次截图。
    pub target: Option<String>,
    /// 导出译图的那一帧：不画悬停框、选区边框、手柄、工具条这些。
    pub exporting: bool,
    /// 选区每变一次加一：旧选区的识别、翻译回复到了也不用。
    generation: u64,
    /// 每发一次翻译加一：换目标语言后旧的回复不用。
    translations: u64,
    handles: Vec<(usize, AnyWindowHandle)>,
    closed: bool,
    /// 自测：结果只写日志，不交给主程序。
    pub selftest: bool,
}

impl Session {
    /// 想要的视图不能用（没装识别、翻译）时退回截图视图。
    pub fn new(capture: Capture, view: View, context: &ScreenshotContext, selftest: bool) -> Self {
        let view = match view {
            View::Text if !context.ocr => View::Shot,
            View::Translate
                if !context.ocr || context.translate != TranslateAvailability::Ready =>
            {
                View::Shot
            }
            view => view,
        };
        Self {
            monitors: capture.monitors,
            windows: capture.windows,
            view,
            selection: None,
            last: None,
            drag: None,
            cursor: None,
            shift: false,
            status: Status::Empty,
            recognition: Stage::Idle,
            translation: Stage::Idle,
            text_selection: None,
            selecting: false,
            hovered_paragraph: None,
            target: None,
            exporting: false,
            generation: 0,
            translations: 0,
            handles: Vec::new(),
            closed: false,
            selftest,
        }
    }

    pub fn add_window(&mut self, monitor: usize, handle: AnyWindowHandle) {
        self.handles.push((monitor, handle));
    }

    fn window(&self, monitor: usize) -> Option<AnyWindowHandle> {
        self.handles
            .iter()
            .find(|(index, _)| *index == monitor)
            .map(|(_, handle)| *handle)
    }

    fn bounds(&self, monitor: usize) -> Rect {
        self.monitors
            .get(monitor)
            .map(Monitor::pixel_bounds)
            .unwrap_or_default()
    }

    /// 选区唯一的入口：选区变了就作废识别和翻译结果。
    pub fn select(&mut self, selection: Option<Selection>) {
        let selection = selection.filter(|selection| !selection.rect.is_empty());
        if selection.is_some() {
            self.last = selection;
        }
        if selection != self.selection {
            self.generation += 1;
            self.recognition = Stage::Idle;
            self.translation = Stage::Idle;
            self.text_selection = None;
            self.selecting = false;
            self.hovered_paragraph = None;
        }
        self.selection = selection;
        self.status = Status::Empty;
    }

    /// 还没有选区时光标下的窗口（与当前屏相交）：高亮它，单击就选中它。
    pub fn hovered(&self) -> Option<Selection> {
        if self.selection.is_some() || matches!(self.drag, Some(Drag::Handle { .. })) {
            return None;
        }
        let cursor = self.cursor?;
        let rect = self.window_under(cursor.monitor, cursor.at)?;
        Some(Selection {
            monitor: cursor.monitor,
            rect,
        })
    }

    /// 光标下最上层的窗口；没有窗口时是整块屏。
    fn window_under(&self, monitor: usize, at: Point) -> Option<Rect> {
        let screen = self.monitors.get(monitor)?;
        capture::window_at(&self.windows, screen, at).or(Some(screen.pixel_bounds()))
    }

    /// 放大镜：框选过程中（还没有选区或正在拖动）显示在光标旁。
    pub fn magnifier(&self) -> Option<Cursor> {
        (self.selection.is_none() || self.drag.is_some())
            .then_some(self.cursor)
            .flatten()
    }

    /// 文字视图的识别结果（有选区、识别完成时）。
    pub fn text_layer(&self) -> Option<&TextLayer> {
        (self.view == View::Text)
            .then(|| self.recognition.done())
            .flatten()
            .map(|recognition| &recognition.layer)
    }

    /// 左键按下；`clicks` 是连击次数（截图视图双击复制，文字视图双击选一行）。
    pub fn press(
        &mut self,
        monitor: usize,
        at: Point,
        clicks: usize,
        handle_radius: i32,
        cx: &mut Context<Self>,
    ) {
        self.cursor = Some(Cursor { monitor, at });
        if let Some(selection) = self
            .selection
            .filter(|selection| selection.monitor == monitor)
        {
            if let Some(handle) = geometry::handle_at(selection.rect, at, handle_radius) {
                self.drag = Some(Drag::Handle {
                    handle,
                    from: at,
                    start: selection.rect,
                });
                cx.notify();
                return;
            }
            if selection.rect.contains(at) {
                match self.view {
                    View::Shot if clicks >= 2 => self.run(Action::Copy, cx),
                    View::Shot | View::Translate => {}
                    View::Text => self.press_text(at, clicks, cx),
                }
                return;
            }
        }
        if self.selection.is_some() && !self.can_reselect() {
            return;
        }
        self.drag = Some(Drag::Select { monitor, from: at });
        self.select(None);
        cx.notify();
    }

    /// 选区外按下、右键时能不能丢掉选区重新框选。
    fn can_reselect(&self) -> bool {
        true
    }

    /// 文字层：单击定插入点开始拖选，双击选一行，按在文字外取消选择。
    fn press_text(&mut self, at: Point, clicks: usize, cx: &mut Context<Self>) {
        let Some(layer) = self.text_layer() else {
            return;
        };
        let point = pixel_center(at);
        let line = (clicks >= 2)
            .then(|| layer.line_at(point))
            .flatten()
            .map(|line| layer.line_range(line));
        let caret = layer.caret_at(point);
        (self.text_selection, self.selecting) = match (line, caret) {
            (Some(line), _) => (Some((line.start, line.end)), false),
            (None, Some(caret)) => (Some((caret, caret)), true),
            (None, None) => (None, false),
        };
        cx.notify();
    }

    /// 光标移动。拖动中窗口捕获了鼠标，光标可能已在别的屏上，坐标仍按起点屏算，选区夹在屏内。
    /// `over_card` 是光标在原文卡片上（悬停的段落保持不变）。
    pub fn moved(&mut self, monitor: usize, at: Point, over_card: bool, cx: &mut Context<Self>) {
        self.cursor = Some(Cursor { monitor, at });
        match self.drag {
            // 拖出过 4 像素后就一直是框选，哪怕又拖回起点附近。
            Some(Drag::Select { monitor, from })
                if self.selection.is_some() || !geometry::is_click(from, at) =>
            {
                let rect = geometry::span(from, at, self.bounds(monitor));
                self.select(Some(Selection { monitor, rect }));
            }
            Some(Drag::Handle {
                handle,
                from,
                start,
            }) => {
                if let Some(selection) = self.selection {
                    let rect = geometry::drag_handle(
                        start,
                        handle,
                        at.x - from.x,
                        at.y - from.y,
                        self.bounds(selection.monitor),
                    );
                    self.select(Some(Selection { rect, ..selection }));
                }
            }
            _ => {}
        }
        if self.selecting
            && let Some(caret) = self
                .text_layer()
                .and_then(|layer| layer.nearest_caret(pixel_center(at)))
            && let Some((_, focus)) = self.text_selection.as_mut()
        {
            *focus = caret;
        }
        if !over_card {
            self.hovered_paragraph = self.paragraph_at(monitor, at);
        }
        cx.notify();
    }

    /// 译文视图下 `at` 所在的段落。
    fn paragraph_at(&self, monitor: usize, at: Point) -> Option<usize> {
        if self.view != View::Translate
            || self.drag.is_some()
            || self.selection?.monitor != monitor
            || self.translation.done().is_none()
        {
            return None;
        }
        self.recognition
            .done()?
            .paragraphs
            .iter()
            .position(|paragraph| paragraph.area.contains(pixel_center(at)))
    }

    pub fn released(&mut self, at: Point, cx: &mut Context<Self>) {
        self.selecting = false;
        let Some(drag) = self.drag.take() else {
            return;
        };
        if let Drag::Select { monitor, from } = drag {
            let rect = if self.selection.is_none() && geometry::is_click(from, at) {
                self.window_under(monitor, from)
            } else {
                Some(geometry::span(from, at, self.bounds(monitor)))
            };
            self.select(rect.map(|rect| Selection { monitor, rect }));
        }
        self.schedule(cx);
        cx.notify();
    }

    /// 右键：有选区时取消选区回到框选，没有时退出。
    pub fn right_click(&mut self, cx: &mut Context<Self>) {
        if self.selection.is_none() && self.drag.is_none() {
            self.close(cx);
            return;
        }
        if !self.can_reselect() {
            return;
        }
        self.drag = None;
        self.select(None);
        cx.notify();
    }

    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) {
        let shot = self.view == View::Shot;
        match key {
            Key::Escape => self.close(cx),
            Key::Enter => self.run(self.view.main_action(), cx),
            Key::Arrow { dx, dy } => {
                if let (Some(selection), None) = (self.selection, self.drag) {
                    let rect =
                        geometry::nudge(selection.rect, dx, dy, self.bounds(selection.monitor));
                    self.select(Some(Selection { rect, ..selection }));
                    self.schedule(cx);
                    cx.notify();
                }
            }
            Key::Shift(down) => {
                if self.shift != down {
                    self.shift = down;
                    cx.notify();
                }
            }
            Key::C => self.copy_color(cx),
            Key::SelectAll => {
                if let Some(all) = self.text_layer().map(TextLayer::all) {
                    self.text_selection = Some((all.start, all.end));
                    cx.notify();
                }
            }
            Key::Copy if shot => self.run(Action::Copy, cx),
            // 文字视图复制所选文字，译文视图复制译文；覆盖层都不关。
            Key::Copy => {
                let text = match self.view {
                    View::Text => self.selected_text(),
                    View::Translate => self.translated_text(),
                    View::Shot => None,
                };
                if let Some(text) = text {
                    copy_text(text, cx);
                }
            }
            Key::Save if shot => self.run(Action::Save, cx),
            Key::Pin if shot => self.run(Action::Pin, cx),
            Key::Recognize if shot => self.run(Action::Recognize, cx),
            Key::Translate if shot => self.run(Action::Translate, cx),
            Key::LongShot if shot => self.run(Action::LongShot, cx),
            Key::Save
            | Key::Pin
            | Key::Recognize
            | Key::Translate
            | Key::LongShot
            | Key::Undo
            | Key::Redo
            | Key::Delete
            | Key::Tool(_)
            | Key::Space => {}
        }
    }

    /// 换视图：识字、翻译、返回截图。识别、翻译结果留着，切回来不用重做。
    fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            self.hovered_paragraph = None;
            self.run_jobs(cx);
            cx.notify();
        }
    }

    /// 换目标语言：只重新翻译这一次截图。
    pub fn set_target(&mut self, target: &str, cx: &mut Context<Self>) {
        self.target = Some(target.to_owned());
        self.translation = Stage::Idle;
        self.hovered_paragraph = None;
        self.run_jobs(cx);
        cx.notify();
    }

    /// 状态条上的「重试」：失败的那一步重来。
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if matches!(self.recognition, Stage::Failed(_)) {
            self.recognition = Stage::Idle;
        }
        if matches!(self.translation, Stage::Failed(_)) {
            self.translation = Stage::Idle;
        }
        self.run_jobs(cx);
        cx.notify();
    }

    /// 稍等一下再按当前视图识别、翻译（选区定下来之后调用）。
    fn schedule(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |session, cx| {
                if session.generation == generation {
                    session.run_jobs(cx);
                }
            });
        })
        .detach();
    }

    /// 按当前视图补上还没做的识别、翻译；截图视图不识别。
    pub fn run_jobs(&mut self, cx: &mut Context<Self>) {
        if self.closed || self.drag.is_some() || self.view == View::Shot {
            return;
        }
        let Some(selection) = self.selection else {
            return;
        };
        match &self.recognition {
            Stage::Idle => self.recognize(selection, cx),
            Stage::Done(recognition)
                if self.view == View::Translate
                    && matches!(self.translation, Stage::Idle)
                    && !recognition.paragraphs.is_empty() =>
            {
                self.translate(cx);
            }
            _ => {}
        }
    }

    /// 把选区裁成 PNG 交给主程序识别。
    fn recognize(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let Some(image) = self
            .monitors
            .get(selection.monitor)
            .and_then(|monitor| monitor.crop(selection.rect))
        else {
            self.recognition = Stage::Failed(strings(cx).capture_failed.into());
            return;
        };
        self.recognition = Stage::Running;
        let generation = self.generation;
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            let encoded = cx
                .background_executor()
                .spawn(async move { capture::encode_png(&image) })
                .await;
            let reply = match encoded {
                Ok(png) => {
                    cx.update(|cx| {
                        host::request_png(
                            [&png],
                            |job_id, [path]| ScreenshotEvent::Recognize { job_id, path },
                            cx,
                        )
                    })
                    .await
                }
                Err(err) => ScreenshotReply::Failed {
                    message: err.to_string(),
                },
            };
            let _ = this.update(cx, |session, cx| {
                if session.generation == generation {
                    session.recognized(reply, started.elapsed(), cx);
                }
            });
        })
        .detach();
    }

    /// 识别结果到了（或自测伪造的结果）：排出文字层、并好段落，译文视图接着翻译。
    pub fn recognized(
        &mut self,
        reply: ScreenshotReply,
        elapsed: Duration,
        cx: &mut Context<Self>,
    ) {
        let (lines, engine) = match reply {
            ScreenshotReply::Recognized { lines, engine } => (lines, engine),
            ScreenshotReply::Failed { message } => {
                log::warn!("recognition failed: {message}");
                self.recognition = Stage::Failed(message.into());
                cx.notify();
                return;
            }
            other => {
                log::error!("unexpected reply to Recognize: {other:?}");
                return;
            }
        };
        let Some(selection) = self.selection else {
            return;
        };
        let rect = selection.rect;
        let placed: Vec<_> = lines
            .iter()
            .map(|line| {
                let quad = line.quad.map(|[x, y]| {
                    (
                        rect.left as f32 + x * rect.width() as f32,
                        rect.top as f32 + y * rect.height() as f32,
                    )
                });
                (line.text.clone(), quad)
            })
            .collect();
        let merged = Instant::now();
        let paragraphs = paragraphs::merge(
            &placed,
            Area {
                left: rect.left as f32,
                top: rect.top as f32,
                right: rect.right as f32,
                bottom: rect.bottom as f32,
            },
        );
        log::info!(
            "recognized {} lines ({engine}) in {} ms; {} paragraphs merged in {} µs",
            lines.len(),
            elapsed.as_millis(),
            paragraphs.len(),
            merged.elapsed().as_micros()
        );
        let layer = self.lay_out_text(placed, selection.monitor, cx);
        self.recognition = Stage::Done(Recognition {
            lines,
            engine,
            elapsed,
            layer,
            paragraphs,
        });
        self.run_jobs(cx);
        cx.notify();
    }

    /// 按界面字体量出每行字符的位置（借选区所在屏的窗口量）。
    fn lay_out_text(
        &self,
        lines: Vec<(String, [text_layer::Point; 4])>,
        monitor: usize,
        cx: &mut App,
    ) -> TextLayer {
        let measured = self.window(monitor).and_then(|handle| {
            handle
                .update(cx, |_, window, _| {
                    TextLayer::new(lines.clone(), |text| view::measure(text, window))
                })
                .ok()
        });
        measured.unwrap_or_else(|| TextLayer::new(lines, |_| Vec::new()))
    }

    /// 段落交给主程序翻译；目标语言为空时主程序按翻译设置的方向。
    fn translate(&mut self, cx: &mut Context<Self>) {
        let Some(recognition) = self.recognition.done() else {
            return;
        };
        let paragraphs: Vec<String> = recognition
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.text.clone())
            .collect();
        let target = self.target.clone();
        self.translation = Stage::Running;
        self.translations += 1;
        let (generation, id) = (self.generation, self.translations);
        let started = Instant::now();
        let reply = host::request(
            Vec::new(),
            |job_id| ScreenshotEvent::Translate {
                job_id,
                paragraphs,
                target,
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let reply = reply.await;
            let _ = this.update(cx, |session, cx| {
                if session.generation == generation && session.translations == id {
                    session.translated(reply, started.elapsed(), cx);
                }
            });
        })
        .detach();
    }

    /// 翻译结果到了（或自测伪造的结果）。
    pub fn translated(
        &mut self,
        reply: ScreenshotReply,
        elapsed: Duration,
        cx: &mut Context<Self>,
    ) {
        self.translation = match reply {
            ScreenshotReply::Translated {
                texts,
                source,
                target,
                provider,
            } => {
                log::info!(
                    "translated {} paragraphs ({provider}) in {} ms",
                    texts.len(),
                    elapsed.as_millis()
                );
                self.translations += 1;
                Stage::Done(Translation {
                    id: self.translations,
                    texts,
                    source,
                    target,
                    provider,
                    elapsed,
                })
            }
            ScreenshotReply::Failed { message } => {
                log::warn!("translation failed: {message}");
                Stage::Failed(message.into())
            }
            other => {
                log::error!("unexpected reply to Translate: {other:?}");
                return;
            }
        };
        cx.notify();
    }

    /// 文字视图里选中的文字。
    fn selected_text(&self) -> Option<String> {
        let (anchor, focus) = self.text_selection?;
        let text = self
            .text_layer()?
            .slice(anchor.min(focus)..anchor.max(focus));
        (!text.is_empty()).then_some(text)
    }

    /// 全部识别文字，各行用换行连起来。
    fn all_text(&self) -> Option<String> {
        let layer = &self.recognition.done()?.layer;
        (!layer.is_empty()).then(|| layer.text().to_owned())
    }

    /// 全部译文，段落之间空一行。
    pub fn translated_text(&self) -> Option<String> {
        Some(self.translation.done()?.texts.join("\n\n"))
    }

    /// 原文卡片上的按钮：复制这一段的原文或译文，覆盖层不关。
    pub fn copy_paragraph(&self, index: usize, original: bool, cx: &mut App) {
        let text = if original {
            self.recognition
                .done()
                .and_then(|recognition| recognition.paragraphs.get(index))
                .map(|paragraph| paragraph.text.clone())
        } else {
            self.translation
                .done()
                .and_then(|translation| translation.texts.get(index).cloned())
        };
        if let Some(text) = text {
            copy_text(text, cx);
        }
    }

    /// 按钮不能用的原因（悬停提示）：识字、翻译要的扩展不可用。没有原因时为 `None`。
    pub fn unavailable(&self, action: Action, cx: &App) -> Option<&'static str> {
        match action {
            Action::Recognize => View::Text.unavailable(cx),
            Action::Translate => View::Translate.unavailable(cx),
            _ => None,
        }
    }

    /// 按钮现在能不能点。
    pub fn enabled(&self, action: Action, cx: &App) -> bool {
        if self.unavailable(action, cx).is_some() {
            return false;
        }
        let selected = self.selection.is_some();
        let translated = selected && self.translation.done().is_some();
        match action {
            Action::Close | Action::Back => true,
            Action::Copy
            | Action::Save
            | Action::Recognize
            | Action::Translate
            | Action::LongShot => selected,
            Action::Pin if self.view == View::Translate => translated,
            Action::Pin => selected,
            Action::CopyText => selected && self.all_text().is_some(),
            Action::CopyTranslation | Action::CopyTranslatedImage => translated,
        }
    }

    pub fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.enabled(action, cx) {
            return;
        }
        match action {
            Action::Close => self.close(cx),
            Action::Recognize => self.set_view(View::Text, cx),
            Action::Translate => self.set_view(View::Translate, cx),
            Action::Back => self.set_view(View::Shot, cx),
            Action::LongShot => self.long_shot(cx),
            Action::CopyTranslatedImage => self.export(action, cx),
            Action::Pin if self.view == View::Translate => self.export(action, cx),
            Action::Copy
            | Action::Save
            | Action::Pin
            | Action::CopyText
            | Action::CopyTranslation => self.finish(Some(action), None, cx),
        }
    }

    /// 长截图：关掉覆盖层，屏幕解除定格，再按选区打开长截图窗口。
    fn long_shot(&mut self, cx: &mut Context<Self>) {
        let Some(area) = self.selection.and_then(|selection| {
            let monitor = self.monitors.get(selection.monitor)?;
            Some(scroll::Area::new(monitor, selection.rect))
        }) else {
            return;
        };
        self.close_windows(cx);
        // 覆盖窗口在 defer 里关，长截图排在它后面。
        cx.defer(move |cx| scroll::start(area, cx));
    }

    /// `C`：把放大镜下的颜色值（`#RRGGBB`）复制出去，然后退出。
    fn copy_color(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.magnifier() else {
            return;
        };
        let Some([r, g, b]) = self
            .monitors
            .get(cursor.monitor)
            .and_then(|monitor| monitor.rgb(cursor.at))
        else {
            return;
        };
        self.close(cx);
        copy_text(format!("#{r:02X}{g:02X}{b:02X}"), cx);
    }

    /// 关闭覆盖层（`Esc`、右键、关闭按钮）。
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.finish(None, None, cx);
    }

    /// 复制译图、贴译图：先把这一帧画成导出状态，下一帧从窗口取图，按选区裁下来再继续。
    fn export(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some(handle) = self.window(selection.monitor) else {
            return;
        };
        if self.exporting {
            return;
        }
        self.exporting = true;
        cx.notify();
        let session = cx.weak_entity();
        let started = Instant::now();
        // 这时可能正在这个窗口的事件回调里，窗口借不出来。
        cx.defer(move |cx| {
            let scheduled = handle.update(cx, |_, window, _| {
                // 帧回调在画之前调用：第一个回调这一帧画的是导出状态，第二个回调时它已画好。
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |window, cx| {
                        let image = window.render_to_image();
                        log::info!(
                            "the translated image was rendered in {} ms",
                            started.elapsed().as_millis()
                        );
                        let _ = session.update(cx, |session, cx| {
                            session.exported(action, selection, image, cx);
                        });
                    });
                });
            });
            if let Err(err) = scheduled {
                log::error!("the overlay window is gone: {err:#}");
            }
        });
    }

    fn exported(
        &mut self,
        action: Action,
        selection: Selection,
        image: anyhow::Result<RgbaImage>,
        cx: &mut Context<Self>,
    ) {
        self.exporting = false;
        let width = self
            .monitors
            .get(selection.monitor)
            .map_or(0, |monitor| monitor.width);
        let translated = image
            .inspect_err(|err| log::error!("the translated image could not be rendered: {err:#}"))
            .ok()
            .and_then(|image| crop_rendered(&image, selection.rect, width));
        match translated {
            Some(translated) => self.finish(Some(action), Some(translated), cx),
            None => {
                self.status = Status::Failed(strings(cx).export_failed.into());
                cx.notify();
            }
        }
    }

    /// 关闭覆盖层；`action` 是关闭前要做的操作，`translated` 是导出的译图。打开了存入历史且有过
    /// 选区时同时发 `Store`，带上已识别的行。先取出要交出去的内容（截图随覆盖层一起释放），
    /// 编码和交给主程序在关闭之后进行。
    fn finish(
        &mut self,
        action: Option<Action>,
        translated: Option<RgbImage>,
        cx: &mut Context<Self>,
    ) {
        if self.closed {
            return;
        }
        let store = !self.selftest && host::context(cx).store_history;
        let text = match action {
            Some(Action::CopyText) => self.all_text(),
            Some(Action::CopyTranslation) => self.translated_text(),
            _ => None,
        };
        let needs_original = matches!(action, Some(Action::Copy | Action::Save | Action::Pin));
        let original = (needs_original || store)
            .then_some(self.last)
            .flatten()
            .and_then(|selection| self.monitors.get(selection.monitor)?.crop(selection.rect));
        if needs_original && original.is_none() {
            self.status = Status::Failed(strings(cx).capture_failed.into());
            cx.notify();
            return;
        }
        let lines = match self.recognition.done() {
            Some(recognition) if store => recognition.lines.clone(),
            _ => Vec::new(),
        };
        let selftest = self.selftest;
        self.close_windows(cx);
        if let Some(text) = text {
            if selftest {
                log::info!("selftest: would copy {} characters", text.chars().count());
            } else {
                copy_text(text, cx);
            }
        }
        if original.is_none() && translated.is_none() {
            return;
        }

        cx.spawn(async move |_, cx| {
            let started = Instant::now();
            let (original, translated) = cx
                .background_executor()
                .spawn(async move {
                    let encode = |image: Option<RgbImage>| {
                        image.and_then(|image| {
                            capture::encode_png(&image)
                                .inspect_err(|err| log::error!("PNG encoding failed: {err}"))
                                .ok()
                        })
                    };
                    (encode(original), encode(translated))
                })
                .await;
            if selftest {
                log::info!(
                    "selftest: encoded the original ({:?} bytes) and the translated image \
                     ({:?} bytes) in {} ms",
                    original.as_ref().map(Vec::len),
                    translated.as_ref().map(Vec::len),
                    started.elapsed().as_millis()
                );
                return;
            }
            cx.update(|cx| {
                deliver(action, original.as_deref(), translated.as_deref(), cx);
                if store && let Some(png) = &original {
                    host::deliver_png(
                        [png],
                        "store",
                        |job_id, [path]| ScreenshotEvent::Store {
                            job_id,
                            path,
                            lines,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// 卸下键盘钩子，关掉所有覆盖窗口。窗口在当前事件处理完之后再关（关闭可能正发生在某个窗口的回调里）。
    fn close_windows(&mut self, cx: &mut Context<Self>) {
        self.closed = true;
        #[cfg(target_os = "windows")]
        crate::keys::windows::stop();
        let handles = std::mem::take(&mut self.handles);
        let images: Vec<_> = self
            .monitors
            .iter()
            .map(|monitor| monitor.image.clone())
            .collect();
        cx.defer(move |cx| {
            for (_, handle) in handles {
                let _ = handle.update(cx, |_, window, cx| {
                    for image in &images {
                        cx.drop_image(image.clone(), Some(window));
                    }
                    window.remove_window();
                });
            }
            super::closed(cx);
        });
    }
}

/// 截图像素的中心点（命中测试用）。
fn pixel_center(at: Point) -> text_layer::Point {
    (at.x as f32 + 0.5, at.y as f32 + 0.5)
}

/// 窗口取到的整帧按选区裁下来；`width` 是这块屏截图的宽，窗口和截图的比例由它算出
/// （覆盖窗口是 1:1，自测窗口是缩小的）。
fn crop_rendered(image: &RgbaImage, rect: Rect, width: u32) -> Option<RgbImage> {
    let scale = image.width() as f32 / width.max(1) as f32;
    let at = |value: i32| (value.max(0) as f32 * scale).round() as u32;
    let (left, top) = (at(rect.left), at(rect.top));
    let (right, bottom) = (at(rect.right), at(rect.bottom));
    let cropped = imageops::crop_imm(
        image,
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    )
    .to_image();
    (cropped.width() > 0 && cropped.height() > 0).then(|| cropped.convert())
}

/// 把文字交给主程序写进剪贴板。
fn copy_text(text: String, cx: &mut App) {
    let reply = host::request(
        Vec::new(),
        |job_id| ScreenshotEvent::Copy {
            job_id,
            content: ScreenshotContent::Text { text },
        },
        cx,
    );
    cx.foreground_executor()
        .spawn(async move {
            if let ScreenshotReply::Failed { message } = reply.await {
                log::warn!("the host could not copy the text: {message}");
            }
        })
        .detach();
}

/// 把编好的图片交给主程序（复制、贴图）或存盘。
pub(crate) fn deliver(
    action: Option<Action>,
    original: Option<&[u8]>,
    translated: Option<&[u8]>,
    cx: &mut App,
) {
    match (action, original, translated) {
        (Some(Action::Copy), Some(png), _) | (Some(Action::CopyTranslatedImage), _, Some(png)) => {
            host::deliver_png(
                [png],
                "copy",
                |job_id, [path]| ScreenshotEvent::Copy {
                    job_id,
                    content: ScreenshotContent::Image { path },
                },
                cx,
            );
        }
        (Some(Action::Pin), Some(original), Some(translated)) => host::deliver_png(
            [translated, original],
            "pin",
            |job_id, [path, original]| ScreenshotEvent::Pin {
                job_id,
                path,
                original: Some(original),
            },
            cx,
        ),
        (Some(Action::Pin), Some(png), None) => host::deliver_png(
            [png],
            "pin",
            |job_id, [path]| ScreenshotEvent::Pin {
                job_id,
                path,
                original: None,
            },
            cx,
        ),
        (Some(Action::Save), Some(png), _) => save(png.to_vec(), cx),
        _ => {}
    }
}

/// 系统保存框，默认 `KwikPaste_<yyyyMMdd_HHmmss>.png`，只存 PNG。
fn save(png: Vec<u8>, cx: &mut App) {
    let directory = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    let name = format!(
        "KwikPaste_{}.png",
        chrono::Local::now().format("%Y%m%d_%H%M%S")
    );
    // macOS 的辅助应用不在前台，保存框会落在别的应用后面。
    #[cfg(target_os = "macos")]
    cx.activate(true);
    let picked = cx.prompt_for_new_path(&directory, Some(&name));
    cx.background_executor()
        .spawn(async move {
            let path = match picked.await {
                Ok(Ok(Some(path))) => png_path(path),
                Ok(Ok(None)) => return,
                Ok(Err(err)) => {
                    log::error!("the save dialog failed: {err:#}");
                    return;
                }
                Err(_) => return,
            };
            if let Err(err) = std::fs::write(&path, &png) {
                log::error!("{} could not be written: {err}", path.display());
            }
        })
        .detach();
}

/// 保存框不限制扩展名，没写 `.png` 就补上。
fn png_path(path: PathBuf) -> PathBuf {
    let is_png = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"));
    if is_png {
        path
    } else {
        let mut name = path.into_os_string();
        name.push(".png");
        PathBuf::from(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_hotkey_opens_its_view() {
        assert_eq!(View::from(ScreenshotMode::Capture), View::Shot);
        assert_eq!(View::from(ScreenshotMode::Ocr), View::Text);
        assert_eq!(View::from(ScreenshotMode::Translate), View::Translate);
    }

    #[test]
    fn each_view_lists_its_actions_in_order_and_ends_with_the_main_one() {
        let flat = |view: View| -> Vec<Action> { view.actions().concat() };
        assert_eq!(
            flat(View::Shot),
            [
                Action::LongShot,
                Action::Pin,
                Action::Recognize,
                Action::Translate,
                Action::Save,
                Action::Close,
                Action::Copy,
            ]
        );
        assert_eq!(
            flat(View::Text),
            [
                Action::Back,
                Action::Translate,
                Action::Pin,
                Action::Close,
                Action::CopyText,
            ]
        );
        assert_eq!(
            flat(View::Translate),
            [
                Action::Back,
                Action::CopyTranslatedImage,
                Action::Pin,
                Action::Close,
                Action::CopyTranslation,
            ]
        );
        for view in [View::Shot, View::Text, View::Translate] {
            assert_eq!(flat(view).last(), Some(&view.main_action()));
        }
    }

    #[test]
    fn saved_files_always_end_in_png() {
        assert_eq!(png_path("a/shot".into()), PathBuf::from("a/shot.png"));
        assert_eq!(png_path("a/shot.PNG".into()), PathBuf::from("a/shot.PNG"));
        assert_eq!(
            png_path("a/shot.jpg".into()),
            PathBuf::from("a/shot.jpg.png")
        );
    }

    #[test]
    fn the_rendered_frame_is_cropped_at_the_window_scale() {
        let mut frame = RgbaImage::new(100, 50);
        frame.put_pixel(20, 10, image::Rgba([1, 2, 3, 255]));
        // 截图 200 宽、窗口 100 宽：选区 (40, 20)–(60, 40) 对应窗口里 (20, 10)–(30, 20)。
        let rect = Rect {
            left: 40,
            top: 20,
            right: 60,
            bottom: 40,
        };
        let cropped = crop_rendered(&frame, rect, 200).expect("a crop");
        assert_eq!(cropped.dimensions(), (10, 10));
        assert_eq!(cropped.get_pixel(0, 0).0, [1, 2, 3]);
        let outside = Rect { left: 400, ..rect };
        assert!(crop_rendered(&frame, outside, 200).is_none());
    }
}
