//! 覆盖层会话：所有屏的截图、窗口列表、选区、拖动、模式和状态条。各屏的窗口都观察它。
//!
//! 选区只在一块屏里（起点所在的屏），坐标是这块屏的截图像素。

use std::path::PathBuf;

use gpui::{AnyWindowHandle, App, Context, SharedString};
use kwikpaste_ext_protocol::{
    ScreenshotContent, ScreenshotContext, ScreenshotEvent, ScreenshotMode, TranslateAvailability,
};

use crate::capture::{self, Capture, Monitor};
use crate::geometry::{self, Handle, Point, Rect};
use crate::host;
use crate::keys::Key;
use crate::strings::strings;

/// 工具条的三段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Image,
    Text,
    Translate,
}

impl From<ScreenshotMode> for Mode {
    fn from(mode: ScreenshotMode) -> Self {
        match mode {
            ScreenshotMode::Ocr => Mode::Text,
            ScreenshotMode::Translate => Mode::Translate,
        }
    }
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Image, Mode::Text, Mode::Translate];

    /// 工具条上这个模式的按钮，顺序即显示顺序。
    pub fn actions(self) -> &'static [Action] {
        match self {
            Mode::Image => &[Action::CopyImage, Action::Pin, Action::Save, Action::Close],
            Mode::Text => &[Action::CopyText, Action::Pin, Action::Close],
            Mode::Translate => &[
                Action::CopyTranslation,
                Action::CopyTranslatedImage,
                Action::Pin,
                Action::Close,
            ],
        }
    }

    /// `Enter` 执行的主操作。
    fn main_action(self) -> Action {
        match self {
            Mode::Image => Action::CopyImage,
            Mode::Text => Action::CopyText,
            Mode::Translate => Action::CopyTranslation,
        }
    }

    /// 这个模式现在不能用的原因（悬停提示）；能用时为 `None`。
    pub fn unavailable(self, cx: &App) -> Option<&'static str> {
        let context = host::context(cx);
        let strings = strings(cx);
        match self {
            Mode::Image => None,
            _ if !context.ocr => Some(strings.needs_ocr),
            Mode::Text => None,
            Mode::Translate => match context.translate {
                TranslateAvailability::Ready => None,
                TranslateAvailability::NotInstalled => Some(strings.needs_translate),
                TranslateAvailability::Offline => Some(strings.offline),
            },
        }
    }
}

/// 工具条按钮。执行后都会关闭覆盖层。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    CopyImage,
    Pin,
    Save,
    Close,
    CopyText,
    CopyTranslation,
    CopyTranslatedImage,
}

/// 选区上方的状态条；第二段加上识别、翻译的进度和结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Empty,
    Failed(SharedString),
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
    pub mode: Mode,
    pub selection: Option<Selection>,
    /// 最近一次非空的选区：存入历史用（“有过选区”）。
    last: Option<Selection>,
    pub drag: Option<Drag>,
    pub cursor: Option<Cursor>,
    /// Shift 按着（译文模式按住看原图）。
    pub shift: bool,
    pub status: Status,
    handles: Vec<AnyWindowHandle>,
    closed: bool,
    /// 自测：关闭时退出进程，不和主程序通信。
    selftest: bool,
}

impl Session {
    /// 想要的模式不能用（没装识别、翻译）时退回原图。
    pub fn new(capture: Capture, mode: Mode, context: &ScreenshotContext, selftest: bool) -> Self {
        let mode = match mode {
            Mode::Text if !context.ocr => Mode::Image,
            Mode::Translate
                if !context.ocr || context.translate != TranslateAvailability::Ready =>
            {
                Mode::Image
            }
            mode => mode,
        };
        Self {
            monitors: capture.monitors,
            windows: capture.windows,
            mode,
            selection: None,
            last: None,
            drag: None,
            cursor: None,
            shift: false,
            status: Status::Empty,
            handles: Vec::new(),
            closed: false,
            selftest,
        }
    }

    pub fn add_window(&mut self, handle: AnyWindowHandle) {
        self.handles.push(handle);
    }

    fn bounds(&self, monitor: usize) -> Rect {
        self.monitors
            .get(monitor)
            .map(Monitor::pixel_bounds)
            .unwrap_or_default()
    }

    /// 选区唯一的入口：改选区都经过这里（第二段在这里作废识别和翻译结果）。
    pub fn select(&mut self, selection: Option<Selection>) {
        let selection = selection.filter(|selection| !selection.rect.is_empty());
        if selection.is_some() {
            self.last = selection;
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

    pub fn press(&mut self, monitor: usize, at: Point, handle_radius: i32, cx: &mut Context<Self>) {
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
            // 选区里的按下留给文字层（第二段）。
            if selection.rect.contains(at) {
                return;
            }
        }
        self.drag = Some(Drag::Select { monitor, from: at });
        self.select(None);
        cx.notify();
    }

    /// 光标移动。拖动中窗口捕获了鼠标，光标可能已在别的屏上，坐标仍按起点屏算，选区夹在屏内。
    pub fn moved(&mut self, monitor: usize, at: Point, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    pub fn released(&mut self, at: Point, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    /// 右键：有选区时取消选区回到框选，没有时退出。
    pub fn right_click(&mut self, cx: &mut Context<Self>) {
        if self.selection.is_none() && self.drag.is_none() {
            self.close(cx);
            return;
        }
        self.drag = None;
        self.select(None);
        cx.notify();
    }

    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) {
        match key {
            Key::Escape => self.close(cx),
            Key::Enter => {
                let action = self.mode.main_action();
                if self.enabled(action) {
                    self.run(action, cx);
                }
            }
            Key::Arrow { dx, dy } => {
                if let (Some(selection), None) = (self.selection, self.drag) {
                    let rect =
                        geometry::nudge(selection.rect, dx, dy, self.bounds(selection.monitor));
                    self.select(Some(Selection { rect, ..selection }));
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
            // 文字层的全选、复制（第二段）。
            Key::SelectAll | Key::Copy => {}
        }
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode != mode && mode.unavailable(cx).is_none() {
            self.mode = mode;
            cx.notify();
        }
    }

    /// 按钮现在能不能点。文字、译文相关的操作由第二段接上。
    pub fn enabled(&self, action: Action) -> bool {
        let selected = self.selection.is_some();
        match action {
            Action::Close => true,
            Action::CopyImage | Action::Save => selected,
            Action::Pin => selected && self.mode != Mode::Translate,
            Action::CopyText | Action::CopyTranslation | Action::CopyTranslatedImage => false,
        }
    }

    pub fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Close => self.close(cx),
            Action::CopyImage | Action::Pin | Action::Save => self.finish(Some(action), cx),
            Action::CopyText | Action::CopyTranslation | Action::CopyTranslatedImage => {}
        }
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
        let text = format!("#{r:02X}{g:02X}{b:02X}");
        self.close(cx);
        let reply = host::request(
            Vec::new(),
            |job_id| ScreenshotEvent::Copy {
                job_id,
                content: ScreenshotContent::Text { text },
            },
            cx,
        );
        cx.spawn(async move |_, _| {
            if let kwikpaste_ext_protocol::ScreenshotReply::Failed { message } = reply.await {
                log::warn!("the host could not copy the color: {message}");
            }
        })
        .detach();
    }

    /// 关闭覆盖层（`Esc`、右键、关闭按钮）。
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.finish(None, cx);
    }

    /// 关闭覆盖层；`action` 是关闭前要做的图片操作。打开了存入历史且有过选区时同时发 `Store`。
    /// 先裁出选区（截图随覆盖层一起释放），编码和交给主程序在关闭之后进行。
    fn finish(&mut self, action: Option<Action>, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        let store = !self.selftest && host::context(cx).store_history;
        let image = (action.is_some() || store)
            .then_some(self.last)
            .flatten()
            .and_then(|selection| self.monitors.get(selection.monitor)?.crop(selection.rect));
        if action.is_some() && image.is_none() {
            self.status = Status::Failed(strings(cx).capture_failed.into());
            cx.notify();
            return;
        }
        self.close_windows(cx);
        let Some(image) = image else {
            return;
        };

        cx.spawn(async move |_, cx| {
            let encoded = cx
                .background_executor()
                .spawn(async move { capture::encode_png(&image) })
                .await;
            let png = match encoded {
                Ok(png) => png,
                Err(err) => {
                    log::error!("the selection could not be encoded: {err}");
                    return;
                }
            };
            cx.update(|cx| {
                match action {
                    Some(Action::CopyImage) => host::deliver_png(
                        &png,
                        "copy",
                        |job_id, path| ScreenshotEvent::Copy {
                            job_id,
                            content: ScreenshotContent::Image { path },
                        },
                        cx,
                    )
                    .detach(),
                    Some(Action::Pin) => host::deliver_png(
                        &png,
                        "pin",
                        |job_id, path| ScreenshotEvent::Pin {
                            job_id,
                            path,
                            original: None,
                        },
                        cx,
                    )
                    .detach(),
                    Some(Action::Save) => save(png.clone(), cx),
                    _ => {}
                }
                if store {
                    host::deliver_png(
                        &png,
                        "store",
                        |job_id, path| ScreenshotEvent::Store {
                            job_id,
                            path,
                            lines: Vec::new(),
                        },
                        cx,
                    )
                    .detach();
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
        let selftest = self.selftest;
        cx.defer(move |cx| {
            for handle in handles {
                let _ = handle.update(cx, |_, window, cx| {
                    for image in &images {
                        cx.drop_image(image.clone(), Some(window));
                    }
                    window.remove_window();
                });
            }
            super::closed(cx);
            if selftest {
                cx.quit();
            }
        });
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
    fn saved_files_always_end_in_png() {
        assert_eq!(png_path("a/shot".into()), PathBuf::from("a/shot.png"));
        assert_eq!(png_path("a/shot.PNG".into()), PathBuf::from("a/shot.PNG"));
        assert_eq!(
            png_path("a/shot.jpg".into()),
            PathBuf::from("a/shot.jpg.png")
        );
    }
}
