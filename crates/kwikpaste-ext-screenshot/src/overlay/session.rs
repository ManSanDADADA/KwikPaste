//! 覆盖层会话：所有屏的截图、窗口列表、选区、拖动、视图、标注和正在输入的文字、识别和翻译结果、
//! 状态条。各屏的窗口都观察它。
//!
//! 选区只在一块屏里（起点所在的屏），坐标是这块屏的截图像素。识别、翻译结果属于当前选区，
//! 选区一变就作废，按当前视图重新来。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, Context, Global, SharedString, Window};
use image::{RgbImage, RgbaImage, buffer::ConvertBuffer as _, imageops};
use kwikpaste_ext_protocol::{
    ScreenshotContent, ScreenshotEvent, ScreenshotMode, ScreenshotReply, TextLine,
    TranslateAvailability,
};
use kwikpaste_ui::TextAreaInput;

use super::view;
use crate::annotate::model::{self, Annotations, Color, Grip, Level, Shape};
use crate::annotate::tools::{Remembered, Tool, Variant};
use crate::capture::{self, Capture, Monitor};
use crate::editing::{self, Typing};
use crate::geometry::{self, Handle, Point, Rect};
use crate::host;
use crate::keys::Key;
use crate::paragraphs::{self, Area, Paragraph};
use crate::scroll;
use crate::strings::strings;
use crate::text_layer::{self, TextLayer};

/// 选区定下来之后等这么久再识别：连按方向键微调时只识别最后一次。
const SETTLE: Duration = Duration::from_millis(150);
/// 手柄、抓点的判定半径（逻辑像素），比画出来的大一些，好抓。
pub const HANDLE_HIT: f32 = 8.;

/// 每个工具记住的变体和样式：截图之间保留，直到快贴退出（扩展常驻）。
#[derive(Default)]
struct RememberedTools(Remembered);

impl Global for RememberedTools {}

/// 选区定下后的视图：截图视图，或识字、翻译之后的文字视图、译文视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Shot,
    Text,
    Translate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarMenu {
    Tools,
    More,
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
                &[Action::LongShot, Action::Recognize, Action::Translate],
                &[Action::Pin, Action::Save],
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

/// 导出的画面：带标注的截图，或译图。
enum Rendered {
    Annotated(RgbImage),
    Translated(RgbImage),
}

/// 样式条上的一次修改。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restyle {
    Variant(Variant),
    Color(Color),
    Level(Level),
}

/// 在某处按下左键会做什么（光标形状也按它定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// 拖选区手柄改范围。
    Handle(Handle),
    /// 拖选中标注的抓点。
    Grip(u64, Grip),
    /// 选中并拖动这个标注。
    Move(u64),
    Erase,
    /// 用当前工具画新标注。
    Draw,
    /// 「选择」工具下拖动空白处平移选区，双击复制。
    MoveSelection,
    /// 文字视图里拖选文字。
    SelectText,
    /// 丢掉选区重新框选。
    Reselect,
    /// 译文视图内，或有标注时在选区外按下。
    Ignore,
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
    pub changed: usize,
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

#[derive(Clone, Debug, PartialEq)]
pub enum Drag {
    /// 左键按下：移动不到 4 像素松开是单击（选中窗口），否则是拖动框选。
    Select { monitor: usize, from: Point },
    /// 按下时的抓取点和选区，拖到屏幕边缘再移回来时仍按原偏移定位。
    MoveSelection { from: Point, start: Selection },
    /// 拖手柄改大小。
    Handle {
        handle: Handle,
        from: Point,
        start: Rect,
    },
    /// 画新标注 `id`。
    Draw { id: u64, from: Point },
    /// 拖动标注。
    Move { id: u64, from: Point, start: Shape },
    /// 拖选中标注的抓点。
    Grip {
        id: u64,
        grip: Grip,
        from: Point,
        start: Shape,
    },
    /// 橡皮擦拖过；`k` 是像素 / 逻辑像素（命中的宽容度按逻辑像素算）。
    Erase { k: f32 },
}

/// 正在输入的文字标注：它的 id 和输入框。输入期间标注本身不画，由输入框显示。
pub struct TextEdit {
    pub id: u64,
    pub input: TextAreaInput,
    typing: Typing,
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
    /// 完整回复前的预览不能用于复制、贴图、历史或导出。
    preview: Preview,
    /// 文字视图的选区：锚点和焦点（整段文字里的字符序号）。
    pub text_selection: Option<(usize, usize)>,
    /// 正在拖选文字。
    selecting: bool,
    /// 译文视图下光标所在的段落。
    pub hovered_paragraph: Option<usize>,
    /// 下拉里手动选的目标语言；`None` 时按翻译设置的方向。只影响这一次截图。
    pub target: Option<String>,
    /// 导出画面的那一帧：不画悬停框、选区边框、手柄、工具条这些。
    pub exporting: bool,
    /// 标注都在选区所在的屏上，选区丢掉时一起清空。
    pub annotations: Annotations,
    /// 识别快照的打码区域，屏幕物理像素。移动、撤销或删除时连同旧识别结果一起失效。
    pub masks: Vec<Rect>,
    pub tool: Tool,
    pub toolbar_menu: Option<ToolbarMenu>,
    pub style_collapsed: bool,
    /// 打开时从 [`RememberedTools`] 拷进来，改样式时写回去。
    tools: Remembered,
    pub editing: Option<TextEdit>,
    /// 选区每变一次加一：旧选区的识别、翻译回复到了也不用。
    generation: u64,
    /// 每发一次翻译加一：换目标语言后旧的回复不用。
    translations: u64,
    handles: Vec<(usize, AnyWindowHandle)>,
    closed: bool,
    /// 自测：结果只写日志，不交给主程序。
    pub selftest: bool,
    pub unavailable_at_start: Option<&'static str>,
    /// 只在双重门控自测中保留导出帧，用于离线比对。
    pub test_image: Option<RgbImage>,
}

impl Session {
    /// 想要的视图不能用（没装识别、翻译）时退回截图视图。
    pub fn new(capture: Capture, view: View, selftest: bool, cx: &App) -> Self {
        let unavailable_at_start = view.unavailable(cx);
        let view = if unavailable_at_start.is_some() {
            View::Shot
        } else {
            view
        };
        Self {
            unavailable_at_start,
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
            preview: Preview::default(),
            text_selection: None,
            selecting: false,
            hovered_paragraph: None,
            target: None,
            exporting: false,
            annotations: Annotations::default(),
            masks: Vec::new(),
            tool: Tool::Select,
            toolbar_menu: None,
            style_collapsed: false,
            tools: cx
                .try_global::<RememberedTools>()
                .map(|tools| tools.0.clone())
                .unwrap_or_default(),
            editing: None,
            generation: 0,
            translations: 0,
            handles: Vec::new(),
            closed: false,
            test_image: None,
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
            self.invalidate_text();
        }
        self.selection = selection;
        self.status = Status::Empty;
    }

    /// 新选区或新的遮挡范围不能复用文字、翻译或尚未返回的任务。
    fn invalidate_text(&mut self) {
        self.generation += 1;
        self.recognition = Stage::Idle;
        self.translation = Stage::Idle;
        self.preview.clear();
        self.text_selection = None;
        self.selecting = false;
        self.hovered_paragraph = None;
    }

    /// 在请求、接收异步结果和交付图片的边界统一核对，覆盖拖动和撤销路径。
    fn sync_masks(&mut self) {
        let masks = redactions(&self.annotations, self.last);
        if self.masks != masks {
            self.masks = masks;
            self.invalidate_text();
        }
    }

    /// 识别、历史和译图附带的原图只能读取遮挡后的选区。
    fn safe_crop(&self, selection: Selection) -> Option<RgbImage> {
        let mut image = self.monitors.get(selection.monitor)?.crop(selection.rect)?;
        redact(&mut image, selection.rect, &self.masks);
        Some(image)
    }

    /// 按住 Shift 只影响预览，导出始终画译文。
    pub fn show_translation(&self) -> bool {
        self.view == View::Translate && (self.exporting || !self.shift)
    }

    /// 正在框选或拖选区手柄（这时显示放大镜、不显示工具条）。
    pub fn adjusting(&self) -> bool {
        matches!(self.drag, Some(Drag::Select { .. } | Drag::Handle { .. }))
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

    /// 放大镜：框选过程中（还没有选区或正在框选、拖手柄）显示在光标旁。
    pub fn magnifier(&self) -> Option<Cursor> {
        (self.selection.is_none() || self.adjusting())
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

    /// 在 `monitor` 的 `at` 按下左键会做什么；`k` 是这块屏的像素 / 逻辑像素。
    pub fn route(&self, monitor: usize, at: Point, k: f32) -> Press {
        match self
            .selection
            .filter(|selection| selection.monitor == monitor)
        {
            Some(selection) => route(
                at,
                selection.rect,
                (HANDLE_HIT * k).round() as i32,
                &self.annotations,
                self.tool,
                self.view,
                k,
            ),
            None if self.can_reselect() => Press::Reselect,
            None => Press::Ignore,
        }
    }

    /// 左键按下；`clicks` 是连击次数（截图视图双击复制或重新编辑文字，文字视图双击选一行）。
    /// 正在输入时按在输入框外只结束输入。
    pub fn press(
        &mut self,
        monitor: usize,
        at: Point,
        clicks: usize,
        k: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.exporting {
            return;
        }
        if self.dismiss_menu(cx) {
            return;
        }
        self.cursor = Some(Cursor { monitor, at });
        if self.editing.is_some() {
            self.end_typing(cx);
            return;
        }
        match self.route(monitor, at, k) {
            Press::Handle(handle) => {
                if let Some(selection) = self.selection {
                    self.drag = Some(Drag::Handle {
                        handle,
                        from: at,
                        start: selection.rect,
                    });
                }
            }
            Press::Grip(id, grip) => {
                if let Some(start) = self.annotations.get(id).map(|item| item.shape.clone()) {
                    self.annotations.begin();
                    self.drag = Some(Drag::Grip {
                        id,
                        grip,
                        from: at,
                        start,
                    });
                }
            }
            Press::Move(id)
                if clicks >= 2
                    && self
                        .annotations
                        .get(id)
                        .is_some_and(|item| matches!(item.shape, Shape::Text { .. })) =>
            {
                self.start_typing(Some(id), at, window, cx);
            }
            Press::Move(id) => {
                self.annotations.selected = Some(id);
                if let Some(start) = self.annotations.get(id).map(|item| item.shape.clone()) {
                    self.annotations.begin();
                    self.drag = Some(Drag::Move {
                        id,
                        from: at,
                        start,
                    });
                }
            }
            Press::Erase => {
                self.annotations.begin();
                self.annotations.erase_at(at, k);
                self.drag = Some(Drag::Erase { k });
            }
            Press::Draw => self.draw(at, window, cx),
            Press::MoveSelection => {
                self.annotations.selected = None;
                if clicks >= 2 {
                    self.run(Action::Copy, cx);
                } else if let Some(start) = self.selection {
                    self.drag = Some(Drag::MoveSelection { from: at, start });
                }
            }
            Press::SelectText => self.press_text(at, clicks),
            Press::Reselect => {
                self.drag = Some(Drag::Select { monitor, from: at });
                self.drop_selection();
            }
            Press::Ignore => {}
        }
        cx.notify();
    }

    /// 用当前工具在 `at` 开始画：文字放下输入框，序号直接放下，其余加上初始形状再跟着拖动。
    fn draw(&mut self, at: Point, window: &mut Window, cx: &mut Context<Self>) {
        if self.tool == Tool::Text {
            self.start_typing(None, at, window, cx);
            return;
        }
        let number = self.annotations.next_number();
        let Some(shape) = self.tools.shape(self.tool, at, at, self.shift, number) else {
            return;
        };
        self.annotations.begin();
        let id = self.annotations.add(shape, self.tools.style(self.tool));
        if self.tool == Tool::Number {
            self.annotations.end();
        } else {
            self.drag = Some(Drag::Draw { id, from: at });
        }
    }

    /// 在文字标注 `id` 上打字，`id` 为 `None` 时在 `at` 放一个新的。覆盖窗口先拿键盘，拿不到就不放
    /// 输入框，状态条说明。整个输入算一步撤销，到 [`Self::end_typing`] 为止。
    fn start_typing(
        &mut self,
        id: Option<u64>,
        at: Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typing = match editing::begin(window) {
            Ok(typing) => typing,
            Err(err) => {
                log::warn!("the overlay could not take the keyboard for typing: {err}");
                self.status = Status::Failed(strings(cx).cannot_type.into());
                return;
            }
        };
        let input = TextAreaInput::unwrapped(window, cx);
        self.annotations.begin();
        let id = match id {
            Some(id) => {
                if let Some(Shape::Text { text, .. }) = self.annotations.get(id).map(|a| &a.shape) {
                    input.set_value(text.clone(), window, cx);
                }
                self.annotations.selected = Some(id);
                id
            }
            None => {
                let shape = Shape::Text {
                    at,
                    text: String::new(),
                    extent: (0, 0),
                };
                self.annotations.add(shape, self.tools.style(Tool::Text))
            }
        };
        input.focus(window, cx);
        // 覆盖层自己的“按下即聚焦”排在这次按下之后，不让它把焦点抢回去。
        window.prevent_default();
        self.editing = Some(TextEdit { id, input, typing });
    }

    /// 结束输入（点输入框外、`Esc`、换工具、执行动作、关闭前）：没写字就删掉这个标注，否则写回文字，
    /// 键盘和前台还回去。文字的宽高由界面量出后写进 `extent`。
    pub fn end_typing(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else {
            return;
        };
        let text = edit.input.value(cx).to_string();
        if text.trim().is_empty() {
            self.annotations.remove(edit.id);
        } else {
            self.annotations.update(edit.id, |annotation| {
                if let Shape::Text { text: written, .. } = &mut annotation.shape {
                    *written = text;
                }
            });
        }
        self.annotations.end();
        edit.typing.end();
        cx.notify();
    }

    /// 选区外按下、右键时能不能丢掉选区重新框选：有标注时不能，免得误丢。
    fn can_reselect(&self) -> bool {
        self.annotations.is_empty()
    }

    /// 丢掉选区回到框选；这时已没有标注，剩下的撤销记录跟着选区一起清掉。
    fn drop_selection(&mut self) {
        self.annotations = Annotations::default();
        self.style_collapsed = false;
        self.select(None);
    }

    /// 菜单外的首次点击只收起菜单，避免误画标注或丢掉选区。
    fn dismiss_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.toolbar_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub fn toggle_menu(&mut self, menu: ToolbarMenu, cx: &mut Context<Self>) {
        self.end_typing(cx);
        self.toolbar_menu = (self.toolbar_menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    /// 换工具（工具条、数字键、右键），同时结束输入、取消选中标注。拖动中不换。
    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        self.end_typing(cx);
        self.tool = tool;
        self.toolbar_menu = None;
        self.style_collapsed = false;
        self.annotations.selected = None;
        cx.notify();
    }

    /// 样式条作用的对象和它现在的变体、样式：有选中的标注时是它自己的，
    /// 否则是当前画图工具记住的。不显示样式条时为 `None`。
    pub fn styled(&self) -> Option<(Tool, Remembered)> {
        let mut tools = self.tools.clone();
        match self
            .annotations
            .selected
            .and_then(|id| self.annotations.get(id))
        {
            Some(annotation) => Some((tools.learn(annotation), tools)),
            None => self.tool.draws().then_some((self.tool, tools)),
        }
    }

    /// 改样式条：作用于选中的标注（算一步撤销；正在输入时并进输入那一步），并记成这种工具下次的
    /// 变体和样式。
    pub fn restyle(&mut self, change: Restyle, cx: &mut Context<Self>) {
        let Some((tool, mut tools)) = self.styled() else {
            return;
        };
        let style = tools.style(tool);
        match change {
            Restyle::Variant(variant) => variant.apply(&mut tools),
            Restyle::Color(color) => tools.set_style(tool, model::Style { color, ..style }),
            Restyle::Level(level) => tools.set_style(tool, model::Style { level, ..style }),
        }
        if let Some(id) = self.annotations.selected {
            self.annotations.begin();
            self.annotations
                .update(id, |annotation| tools.apply(annotation));
            if self.editing.is_none() {
                self.annotations.end();
            }
        }
        cx.set_global(RememberedTools(tools.clone()));
        self.tools = tools;
        cx.notify();
    }

    /// 撤销、重做（先结束输入）；拖动中不做。
    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        self.dismiss_menu(cx);
        if self.drag.is_some() {
            return;
        }
        self.end_typing(cx);
        let changed = if redo {
            self.annotations.redo()
        } else {
            self.annotations.undo()
        };
        if changed {
            cx.notify();
        }
    }

    /// 文字层：单击定插入点开始拖选，双击选一行，按在文字外取消选择。
    fn press_text(&mut self, at: Point, clicks: usize) {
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
    }

    /// 单击取消选中标注时忽略轻微抖动。和方向键一样，只移动裁剪框，标注留在原图位置。
    fn move_selection(&mut self, start: Selection, from: Point, at: Point) {
        if self.selection == Some(start) && geometry::is_click(from, at) {
            return;
        }
        let rect = geometry::nudge(
            start.rect,
            at.x - from.x,
            at.y - from.y,
            self.bounds(start.monitor),
        );
        self.select(Some(Selection { rect, ..start }));
    }

    /// 光标移动。拖动中窗口捕获了鼠标，光标可能已在别的屏上，坐标仍按起点屏算，选区夹在屏内。
    pub fn moved(&mut self, monitor: usize, at: Point, cx: &mut Context<Self>) {
        self.cursor = Some(Cursor { monitor, at });
        match self.drag.clone() {
            // 拖出过 4 像素后就一直是框选，哪怕又拖回起点附近。
            Some(Drag::Select { monitor, from })
                if self.selection.is_some() || !geometry::is_click(from, at) =>
            {
                let rect = geometry::span(from, at, self.bounds(monitor));
                self.select(Some(Selection { monitor, rect }));
            }
            Some(Drag::MoveSelection { from, start }) => self.move_selection(start, from, at),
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
                    // 拖过对边的那一下宽或高是 0：留着上一个选区，不然选区没了，有标注时也不能重新框选。
                    if !rect.is_empty() {
                        self.select(Some(Selection { rect, ..selection }));
                    }
                }
            }
            Some(Drag::Draw { id, from }) => {
                let next = self.tools.shape(self.tool, from, at, self.shift, 0);
                self.annotations
                    .update(id, |annotation| match (&mut annotation.shape, next) {
                        (Shape::Pen { points, .. }, _) => model::push_point(points, at),
                        (shape, Some(next)) => *shape = next,
                        (_, None) => {}
                    });
            }
            Some(Drag::Move { id, from, start }) => {
                let shape = model::translate(&start, at.x - from.x, at.y - from.y);
                self.annotations
                    .update(id, |annotation| annotation.shape = shape);
            }
            Some(Drag::Grip {
                id,
                grip,
                from,
                start,
            }) => {
                let shape =
                    model::drag_grip(&start, grip, at.x - from.x, at.y - from.y, self.shift);
                self.annotations
                    .update(id, |annotation| annotation.shape = shape);
            }
            Some(Drag::Erase { k }) => {
                self.annotations.erase_at(at, k);
            }
            Some(Drag::Select { .. }) | None => {}
        }
        if self.selecting
            && let Some(caret) = self
                .text_layer()
                .and_then(|layer| layer.nearest_caret(pixel_center(at)))
            && let Some((_, focus)) = self.text_selection.as_mut()
        {
            *focus = caret;
        }
        cx.notify();
    }

    pub fn released(&mut self, at: Point, cx: &mut Context<Self>) {
        self.selecting = false;
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            Drag::Select { monitor, from } => {
                let rect = if self.selection.is_none() && geometry::is_click(from, at) {
                    self.window_under(monitor, from)
                } else {
                    Some(geometry::span(from, at, self.bounds(monitor)))
                };
                self.select(rect.map(|rect| Selection { monitor, rect }));
            }
            Drag::MoveSelection { from, start } => self.move_selection(start, from, at),
            Drag::Draw { id, .. } => {
                if self
                    .annotations
                    .get(id)
                    .is_some_and(|annotation| too_small(&annotation.shape))
                {
                    self.annotations.remove(id);
                }
                self.annotations.end();
            }
            Drag::Move { .. } | Drag::Grip { .. } | Drag::Erase { .. } => self.annotations.end(),
            Drag::Handle { .. } => {}
        }
        self.schedule(cx);
        cx.notify();
    }

    /// 右键：正在输入时只结束输入；截图视图里拿着标注工具时先放下工具；否则有选区时取消选区回到
    /// 框选，没有时退出。
    pub fn right_click(&mut self, cx: &mut Context<Self>) {
        if self.exporting || self.dismiss_menu(cx) {
            return;
        }
        if self.editing.is_some() {
            self.end_typing(cx);
            return;
        }
        if self.view == View::Shot && self.tool != Tool::Select && self.selection.is_some() {
            self.set_tool(Tool::Select, cx);
            return;
        }
        if self.selection.is_none() && self.drag.is_none() {
            self.close(cx);
            return;
        }
        if !self.can_reselect() {
            return;
        }
        self.drag = None;
        self.drop_selection();
        cx.notify();
    }

    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) {
        if !matches!(key, Key::Shift(_)) && self.dismiss_menu(cx) && key == Key::Escape {
            return;
        }
        if self.exporting && !matches!(key, Key::Escape) {
            return;
        }
        let shot = self.view == View::Shot;
        match key {
            Key::Escape => self.close(cx),
            Key::Enter => self.run(self.view.main_action(), cx),
            Key::Arrow { .. } if self.drag.is_some() => {}
            // 有选中的标注时移动它，每按一下算一步撤销。
            Key::Arrow { dx, dy } if shot && self.annotations.selected.is_some() => {
                if let Some(id) = self.annotations.selected {
                    self.annotations.begin();
                    self.annotations.update(id, |annotation| {
                        annotation.shape = model::translate(&annotation.shape, dx, dy);
                    });
                    self.annotations.end();
                    cx.notify();
                }
            }
            Key::Arrow { dx, dy } => {
                if let Some(selection) = self.selection {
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
            Key::Undo if shot => self.undo(false, cx),
            Key::Redo if shot => self.undo(true, cx),
            Key::Delete if shot && self.drag.is_none() => {
                if let Some(id) = self.annotations.selected {
                    self.annotations.begin();
                    self.annotations.remove(id);
                    self.annotations.end();
                    cx.notify();
                }
            }
            Key::Tool(n) if shot => {
                if let Some(tool) = Tool::from_key(n) {
                    self.set_tool(tool, cx);
                }
            }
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
            self.unavailable_at_start = None;
            self.view = view;
            self.hovered_paragraph = None;
            self.run_jobs(cx);
            cx.notify();
        }
    }

    /// 换目标语言：只重新翻译这一次截图。
    pub fn set_target(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.exporting || self.closed {
            return;
        }
        self.target = Some(target.to_owned());
        self.preview.clear();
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
        self.sync_masks();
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
        let Some(image) = self.safe_crop(selection) else {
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
            if !this
                .update(cx, |session, _| {
                    session.sync_masks();
                    !session.closed && session.generation == generation
                })
                .unwrap_or(false)
            {
                return;
            }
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
                session.sync_masks();
                if !session.closed && session.generation == generation {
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
        let (mut lines, engine) = match reply {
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
        lines.retain(|line| visible_line(line, rect, &self.masks));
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

    /// 绘制缓存键包含已返回的段落数。预览可见时，导出动作仍由完整结果控制。
    pub fn display_translation(&self) -> Option<((u64, usize), &[String])> {
        match &self.translation {
            Stage::Done(done) => Some(((done.id, 0), &done.texts)),
            Stage::Running | Stage::Failed(_) if self.preview.completed > 0 => Some((
                (self.translations, self.preview.completed),
                &self.preview.texts,
            )),
            _ => None,
        }
    }

    pub fn translated_count(&self) -> usize {
        self.preview.completed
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
        let weak = cx.weak_entity();
        let total = paragraphs.len();
        self.preview.clear();
        let reply = host::translate(
            paragraphs,
            target,
            move |offset, texts, cx| {
                let _ = weak.update(cx, |session, cx| {
                    session.sync_masks();
                    let first = session.preview.completed == 0;
                    if !session.closed
                        && session.generation == generation
                        && session.translations == id
                        && matches!(session.translation, Stage::Running)
                        && session.preview.append(total, offset, texts)
                    {
                        if first {
                            log::info!(
                                "first translated paragraphs ready in {} ms",
                                started.elapsed().as_millis()
                            );
                        }
                        cx.notify();
                    }
                });
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let reply = reply.await;
            let _ = this.update(cx, |session, cx| {
                session.sync_masks();
                if !session.closed && session.generation == generation && session.translations == id
                {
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
        // 网络失败时仍展示已命中的本地术语，复制与导出只允许使用完整回复。
        if !matches!(reply, ScreenshotReply::Failed { .. }) {
            self.preview.clear();
        }
        self.translation = match reply {
            ScreenshotReply::Translated {
                mut texts,
                source,
                target,
                provider,
            } => {
                let Some(recognition) = self.recognition.done() else {
                    return;
                };
                if texts.len() != recognition.paragraphs.len() {
                    self.translation = Stage::Failed(strings(cx).misaligned.into());
                    cx.notify();
                    return;
                }
                let mut changed = 0;
                for (text, p) in texts.iter_mut().zip(&recognition.paragraphs) {
                    if text.trim().is_empty() {
                        text.clone_from(&p.text);
                    } else if text.trim() != p.text {
                        changed += 1;
                    }
                }
                log::info!(
                    "translated {} paragraphs ({provider}) in {} ms",
                    texts.len(),
                    elapsed.as_millis()
                );
                // 正常回包沿用预览的任务编号，直接注入的自测结果另分配编号。
                if !matches!(self.translation, Stage::Running) {
                    self.translations += 1;
                }
                Stage::Done(Translation {
                    id: self.translations,
                    changed,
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

    /// 按钮不能用的原因（悬停提示）：识字、翻译要的扩展不可用，长截图不带标注。
    /// 没有原因时为 `None`。
    pub fn unavailable(&self, action: Action, cx: &App) -> Option<&'static str> {
        match action {
            Action::Recognize => View::Text.unavailable(cx),
            Action::Translate => View::Translate.unavailable(cx),
            Action::LongShot if !self.annotations.is_empty() => {
                Some(strings(cx).long_shot_disabled)
            }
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

    /// 执行工具条操作，先结束输入（写好的字要进导出的图）。
    pub fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        self.dismiss_menu(cx);
        if self.exporting || self.closed {
            return;
        }
        self.end_typing(cx);
        self.sync_masks();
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
            Action::Copy | Action::Save | Action::Pin
                if self.view == View::Shot && !self.annotations.is_empty() =>
            {
                self.export(action, cx);
            }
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

    /// 带标注的复制、保存、贴图和复制译图、贴译图：先把这一帧画成导出状态，下一帧从窗口取图，
    /// 按选区裁下来再继续。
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
            let scheduled = handle.update(cx, |_, window, cx| {
                kwikpaste_ui::hide_tooltip(window, cx);
                // 帧回调在画之前调用：第一个回调这一帧画的是导出状态，第二个回调时它已画好。
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |window, cx| {
                        let image = window.render_to_image();
                        log::info!(
                            "the overlay was rendered for export in {} ms",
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
        let cropped = image
            .inspect_err(|err| log::error!("the overlay could not be rendered: {err:#}"))
            .ok()
            .and_then(|image| crop_rendered(&image, selection.rect, width));
        match cropped {
            Some(image) => {
                let rendered = match self.view {
                    View::Shot => Rendered::Annotated(image),
                    View::Text | View::Translate => Rendered::Translated(image),
                };
                self.finish(Some(action), Some(rendered), cx);
            }
            None => {
                self.status = Status::Failed(strings(cx).export_failed.into());
                cx.notify();
            }
        }
    }

    /// 关闭覆盖层；`action` 是关闭前要做的操作，`rendered` 是导出的画面：带标注的截图代替从截图
    /// 裁出的原图（复制、保存、贴图、存入历史都用它）。打开了存入历史且有过选区时同时发 `Store`，
    /// 带上已识别的行。先取出要交出去的内容（截图随覆盖层一起释放），编码和交给主程序在关闭之后进行。
    fn finish(
        &mut self,
        action: Option<Action>,
        rendered: Option<Rendered>,
        cx: &mut Context<Self>,
    ) {
        if self.closed {
            return;
        }
        self.sync_masks();
        let store = !self.selftest && host::context(cx).store_history;
        let text = match action {
            Some(Action::CopyText) => self.all_text(),
            Some(Action::CopyTranslation) => self.translated_text(),
            _ => None,
        };
        let (annotated, mut translated) = match rendered {
            Some(Rendered::Annotated(image)) => (Some(image), None),
            Some(Rendered::Translated(image)) => (None, Some(image)),
            None => (None, None),
        };
        // GPU 缩放取整的半像素边缘也必须彻底遮住。
        if let (Some(image), Some(selection)) = (&mut translated, self.last) {
            redact(image, selection.rect, &self.masks);
        }
        if self.selftest {
            self.test_image = translated.take();
        }
        let needs_original = matches!(action, Some(Action::Copy | Action::Save | Action::Pin));
        let original = annotated.or_else(|| {
            (needs_original || store)
                .then_some(self.last)
                .flatten()
                .and_then(|selection| self.safe_crop(selection))
        });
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

    /// 结束输入（把前台还回去），卸下键盘钩子，关掉所有覆盖窗口。窗口在当前事件处理完之后再关
    /// （关闭可能正发生在某个窗口的回调里）。
    fn close_windows(&mut self, cx: &mut Context<Self>) {
        self.end_typing(cx);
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

/// 本地术语可散布在整张图上，空字符串表示该段仍在翻译，排版保留原像素。
/// 在线批次依旧按连续区间追加，缺帧或越界时等待完整回复。
#[derive(Default)]
struct Preview {
    texts: Vec<String>,
    completed: usize,
    next: usize,
}

impl Preview {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn append(&mut self, total: usize, offset: usize, texts: Vec<String>) -> bool {
        if offset != self.next || texts.is_empty() || texts.len() > total.saturating_sub(offset) {
            return false;
        }
        if texts.len() == total {
            let completed = texts.iter().filter(|t| !t.is_empty()).count();
            if !self.texts.is_empty() || completed == 0 || completed == total {
                return false;
            }
            self.completed = completed;
            self.texts = texts;
            return true;
        }
        let end = offset + texts.len();
        if end >= total {
            return false;
        }
        if self.texts.is_empty() {
            self.texts.resize_with(total, String::new);
        }
        let Some(slots) = self.texts.get_mut(offset..end) else {
            return false;
        };
        if slots
            .iter()
            .zip(&texts)
            .any(|(slot, text)| !slot.is_empty() && slot != text)
        {
            return false;
        }
        let before = self.completed;
        for (slot, text) in slots.iter_mut().zip(texts) {
            if slot.is_empty() && !text.is_empty() {
                *slot = text;
                self.completed += 1;
            }
        }
        self.next = end;
        self.completed > before
    }
}

/// 只保留落在当前选区的马赛克、模糊区域，用实色覆盖，避免弱模糊仍可识读。
fn redactions(annotations: &Annotations, selection: Option<Selection>) -> Vec<Rect> {
    annotations
        .items()
        .iter()
        .filter_map(|a| match a.shape {
            Shape::Filter { rect, .. } => rect.intersect(selection?.rect),
            _ => None,
        })
        .collect()
}

/// 图片坐标相对选区，遮挡坐标相对整屏。
fn redact(image: &mut RgbImage, selection: Rect, masks: &[Rect]) {
    let [_, r, g, b] = Color::Black.rgb().to_be_bytes();
    let sx = image.width() as f64 / f64::from(selection.width().max(1));
    let sy = image.height() as f64 / f64::from(selection.height().max(1));
    for mask in masks.iter().filter_map(|m| m.intersect(selection)) {
        let left = (f64::from(mask.left - selection.left) * sx).floor() as u32;
        let right = (f64::from(mask.right - selection.left) * sx).ceil() as u32;
        let top = (f64::from(mask.top - selection.top) * sy).floor() as u32;
        let bottom = (f64::from(mask.bottom - selection.top) * sy).ceil() as u32;
        for y in top..bottom {
            for x in left..right {
                if let Some(pixel) = image.get_pixel_mut_checked(x, y) {
                    *pixel = image::Rgb([r, g, b]);
                }
            }
        }
    }
}

/// 丢弃非法行框和跨过遮挡的行，避免识别引擎把遮挡两边拼成一个敏感字段。
fn visible_line(line: &TextLine, rect: Rect, masks: &[Rect]) -> bool {
    if line.text.trim().is_empty() || !line.quad.iter().flatten().all(|p| (0.0..=1.0).contains(p)) {
        return false;
    }
    let area = Area::around(&line.quad.map(|[x, y]| {
        (
            rect.left as f32 + x * rect.width() as f32,
            rect.top as f32 + y * rect.height() as f32,
        )
    }));
    area.width() > 0.
        && area.height() > 0.
        && masks.iter().all(|mask| {
            area.left >= mask.right as f32
                || area.right <= mask.left as f32
                || area.top >= mask.bottom as f32
                || area.bottom <= mask.top as f32
        })
}

/// 有选区的屏上按下时按顺序判断：选区手柄（优先于画图）→ 选中标注的抓点 → 标注
/// （「选择」工具点哪个是哪个，画图工具只抓已选中的）→ 橡皮擦 → 在选区里画新标注 →
/// 平移选区 → 选区外。文字、译文视图不显示标注，选区内保留各自的交互。
fn route(
    at: Point,
    selection: Rect,
    radius: i32,
    annotations: &Annotations,
    tool: Tool,
    view: View,
    k: f32,
) -> Press {
    if let Some(handle) = geometry::handle_at(selection, at, radius) {
        return Press::Handle(handle);
    }
    if view == View::Shot {
        if let Some(id) = annotations.selected
            && let Some(grip) = annotations.grip_at(at, radius)
        {
            return Press::Grip(id, grip);
        }
        if let Some(id) = annotations.hit(at, k)
            && (tool == Tool::Select || annotations.selected == Some(id))
        {
            return Press::Move(id);
        }
        if tool == Tool::Eraser {
            return Press::Erase;
        }
    }
    if selection.contains(at) {
        return match view {
            View::Shot if tool.draws() => Press::Draw,
            View::Shot => Press::MoveSelection,
            View::Text => Press::SelectText,
            View::Translate => Press::Ignore,
        };
    }
    if annotations.is_empty() {
        Press::Reselect
    } else {
        Press::Ignore
    }
}

/// 松开时太小的新标注不留：矩形、马赛克的宽或高不到 2 像素，线短于 2 像素，画笔不到 2 个点。
fn too_small(shape: &Shape) -> bool {
    match shape {
        Shape::Rect { rect, .. } | Shape::Filter { rect, .. } => {
            rect.width() < 2 || rect.height() < 2
        }
        Shape::Line { from, to, .. } => {
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            dx * dx + dy * dy < 4
        }
        Shape::Pen { points, .. } => points.len() < 2,
        Shape::Text { .. } | Shape::Number { .. } => false,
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
    fn only_contiguous_partial_replies_are_visible() {
        let mut preview = Preview::default();
        assert!(!preview.append(4, 2, vec!["丙".into()]));
        assert!(preview.append(4, 0, vec!["甲".into(), "乙".into()]));
        assert!(!preview.append(4, 0, vec!["甲".into()]));
        assert!(!preview.append(4, 2, vec!["丙".into(), "丁".into()]));
        assert!(preview.append(4, 2, vec!["丙".into()]));
        assert_eq!(preview.texts, ["甲", "乙", "丙", ""]);
        assert_eq!(preview.completed, 3);
    }

    #[test]
    fn scattered_terms_leave_gaps_and_never_overwrite_confirmed_rows() {
        let mut preview = Preview::default();
        assert!(!preview.append(3, 0, vec![String::new(); 3]));
        assert!(!preview.append(3, 0, vec!["错".into(); 3]));
        assert!(preview.append(3, 0, vec![String::new(), "操作".into(), String::new()]));
        assert_eq!(preview.completed, 1);
        assert!(!preview.append(3, 0, vec!["设置".into(), "错".into()]));
        assert!(preview.append(3, 0, vec!["设置".into(), "操作".into()]));
        assert_eq!(preview.completed, 2);
        assert_eq!(preview.texts, ["设置", "操作", ""]);
        preview.clear();
        assert!(preview.texts.is_empty());
        assert_eq!(preview.completed, 0);
    }

    #[test]
    fn filters_are_solid_for_ocr_history_and_scaled_export() {
        let mut annotations = Annotations::default();
        let rect = Rect {
            left: 90,
            top: 80,
            right: 300,
            bottom: 250,
        };
        let selection = Some(Selection {
            monitor: 0,
            rect: SELECTION,
        });
        for filter in [model::Filter::Mosaic, model::Filter::Blur] {
            annotations.begin();
            annotations.add(
                Shape::Filter { rect, filter },
                model::Style {
                    color: Color::Black,
                    level: Level::Small,
                },
            );
            annotations.end();
            let masks = redactions(&annotations, selection);
            let line = |x| TextLine {
                text: "hidden".into(),
                quad: [[x, 0.], [x + 0.2, 0.], [x + 0.2, 0.3], [x, 0.3]],
            };
            assert!(!visible_line(&line(0.4), SELECTION, &masks));
            assert!(visible_line(&line(0.6), SELECTION, &masks));
            for (w, h) in [(400, 300), (600, 450)] {
                let mut img = RgbImage::from_pixel(w, h, image::Rgb([255; 3]));
                redact(&mut img, SELECTION, &masks);
                assert_ne!(img.get_pixel(w / 2 - 1, h / 2 - 1).0, [255; 3]);
                assert_eq!(img.get_pixel(w / 2, h / 2).0, [255; 3]);
            }
            assert!(annotations.undo());
            assert!(redactions(&annotations, selection).is_empty());
        }
    }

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
                Action::Recognize,
                Action::Translate,
                Action::Pin,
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

    const SELECTION: Rect = Rect {
        left: 100,
        top: 100,
        right: 500,
        bottom: 400,
    };

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// 选区里一个描边矩形 (200, 200)–(300, 300)，按 `selected` 选中或不选中。
    fn one_rect(selected: bool) -> (Annotations, u64) {
        let mut annotations = Annotations::default();
        let id = annotations.add(
            Shape::Rect {
                rect: Rect {
                    left: 200,
                    top: 200,
                    right: 300,
                    bottom: 300,
                },
                ellipse: false,
                filled: false,
            },
            model::Style {
                color: Color::Red,
                level: Level::Medium,
            },
        );
        if !selected {
            annotations.selected = None;
        }
        (annotations, id)
    }

    fn shot(at: Point, annotations: &Annotations, tool: Tool) -> Press {
        route(at, SELECTION, 8, annotations, tool, View::Shot, 1.)
    }

    #[test]
    fn selection_handles_win_over_drawing() {
        let (annotations, _) = one_rect(false);
        assert_eq!(
            shot(p(102, 99), &annotations, Tool::Pen),
            Press::Handle(Handle::TopLeft)
        );
    }

    #[test]
    fn the_selected_annotation_offers_its_grips() {
        let (annotations, id) = one_rect(true);
        assert_eq!(
            shot(p(301, 299), &annotations, Tool::Shape),
            Press::Grip(id, Grip::Handle(Handle::BottomRight))
        );
    }

    #[test]
    fn select_picks_any_annotation_and_drawing_tools_only_the_selected_one() {
        let (unselected, id) = one_rect(false);
        assert_eq!(
            shot(p(200, 225), &unselected, Tool::Select),
            Press::Move(id)
        );
        assert_eq!(shot(p(200, 225), &unselected, Tool::Shape), Press::Draw);
        let (selected, id) = one_rect(true);
        assert_eq!(shot(p(200, 225), &selected, Tool::Shape), Press::Move(id));
    }

    #[test]
    fn the_eraser_erases() {
        let (annotations, _) = one_rect(false);
        assert_eq!(shot(p(150, 150), &annotations, Tool::Eraser), Press::Erase);
    }

    #[test]
    fn drawing_tools_draw_inside_the_selection() {
        let empty = Annotations::default();
        assert_eq!(shot(p(150, 150), &empty, Tool::Number), Press::Draw);
    }

    #[test]
    fn select_moves_the_capture_only_on_empty_space_in_shot_view() {
        assert_eq!(
            shot(p(150, 150), &Annotations::default(), Tool::Select),
            Press::MoveSelection
        );
        let (annotations, _) = one_rect(true);
        assert_eq!(
            shot(p(150, 150), &annotations, Tool::Select),
            Press::MoveSelection
        );
        assert_eq!(
            shot(p(300, 100), &annotations, Tool::Select),
            Press::Handle(Handle::Top)
        );
    }

    #[test]
    fn text_and_translation_keep_their_own_interactions() {
        let (annotations, _) = one_rect(true);
        // 文字视图不显示标注：画图工具、标注都不算。
        assert_eq!(
            route(
                p(200, 250),
                SELECTION,
                8,
                &annotations,
                Tool::Pen,
                View::Text,
                1.
            ),
            Press::SelectText
        );
        assert_eq!(
            route(
                p(150, 150),
                SELECTION,
                8,
                &annotations,
                Tool::Select,
                View::Translate,
                1.
            ),
            Press::Ignore
        );
    }

    #[test]
    fn outside_the_selection_reselects_only_without_annotations() {
        let empty = Annotations::default();
        assert_eq!(shot(p(20, 20), &empty, Tool::Shape), Press::Reselect);
        let (annotations, _) = one_rect(false);
        assert_eq!(shot(p(20, 20), &annotations, Tool::Select), Press::Ignore);
    }

    #[test]
    fn tiny_new_shapes_are_dropped() {
        let line = |to: Point| Shape::Line {
            from: p(0, 0),
            to,
            arrow: true,
        };
        assert!(too_small(&line(p(1, 1))));
        assert!(!too_small(&line(p(2, 0))));
        assert!(too_small(&Shape::Pen {
            points: vec![p(0, 0)],
            highlighter: false,
        }));
        assert!(too_small(&Shape::Filter {
            rect: Rect {
                left: 0,
                top: 0,
                right: 30,
                bottom: 1,
            },
            filter: model::Filter::Blur,
        }));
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
