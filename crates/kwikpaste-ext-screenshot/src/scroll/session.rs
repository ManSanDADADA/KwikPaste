//! 长截图的会话：两个窗口显示的状态、截帧循环、自动滚动，结束时交付长图。
//!
//! 截帧循环是一个前台任务：每 [`TICK`] 把截帧和拼接交给后台线程（[`Frames`] 整个移过去再移回来），
//! 结果交给会话。画面停稳（这一帧和上一次截到的完全相同）才拼，同一个画面只拼一次。

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use gpui::{AnyWindowHandle, AsyncApp, Context, RenderImage, WeakEntity};
use image::{RgbImage, RgbaImage, imageops};
use kwikpaste_ext_protocol::ScreenshotEvent;

use super::view::{PREVIEW_HEIGHT, PREVIEW_WIDTH};
use super::{Layout, platform};
use crate::capture;
use crate::geometry::Rect;
use crate::host;
use crate::keys::Key;
use crate::overlay::{self, Action};
use crate::stitch::{Outcome, Stitcher};

const TICK: Duration = Duration::from_millis(100);
/// 自动滚动两格之间至少隔这么久，而且要等画面停稳。
const SCROLL_EVERY: Duration = Duration::from_millis(200);
/// 连续这么多次滚动后画面都没变，当作到底。
const STILL_SCROLLS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Stitching,
    TooFast,
    Full,
    Failed,
}

/// 控制窗口的按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Auto,
    Pin,
    Save,
    Cancel,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Cancel,
    Deliver(Action),
}

/// 长图最下面一段缩小后的图。
pub struct Preview {
    pub image: Arc<RenderImage>,
    /// 对应长图的行数。
    pub rows: usize,
}

pub struct ScrollSession {
    /// 选区（屏幕坐标）。
    selection: Rect,
    /// 一帧的像素高度（预览里框出最后一帧用）。
    pub frame_height: usize,
    pub status: Status,
    pub frames: usize,
    /// 长图的像素宽高；第一帧之前为 `None`。
    pub size: Option<(usize, usize)>,
    pub preview: Option<Preview>,
    pub auto: bool,
    end: Option<End>,
    windows: Vec<AnyWindowHandle>,
    /// 预览图画在这个窗口里，换图时从它的纹理图集里删掉旧图。
    control: Option<AnyWindowHandle>,
}

impl ScrollSession {
    pub fn new(selection: Rect, frame_height: usize) -> Self {
        Self {
            selection,
            frame_height,
            status: Status::Stitching,
            frames: 0,
            size: None,
            preview: None,
            auto: false,
            end: None,
            windows: Vec::new(),
            control: None,
        }
    }

    pub fn add_window(&mut self, handle: AnyWindowHandle, control: bool) {
        self.windows.push(handle);
        if control {
            self.control = Some(handle);
        }
    }

    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) {
        match key {
            Key::Escape => self.end(End::Cancel, cx),
            Key::Enter => self.end(End::Deliver(Action::Copy), cx),
            Key::Space => self.set_auto(false, cx),
            _ => {}
        }
    }

    pub fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Auto => self.set_auto(!self.auto, cx),
            Command::Pin => self.end(End::Deliver(Action::Pin), cx),
            Command::Save => self.end(End::Deliver(Action::Save), cx),
            Command::Cancel => self.end(End::Cancel, cx),
            Command::Copy => self.end(End::Deliver(Action::Copy), cx),
        }
    }

    /// 开始时把指针移到选区中央；键盘钩子跟着决定吞不吞空格。
    pub fn set_auto(&mut self, auto: bool, cx: &mut Context<Self>) {
        if self.auto == auto || self.end.is_some() || (auto && self.status == Status::Full) {
            return;
        }
        self.auto = auto;
        if auto {
            platform::center_cursor(self.selection);
        }
        platform::hook(auto);
        cx.notify();
    }

    /// 结束：马上关窗口、卸钩子，截帧循环在下一拍看到后交付长图。还没有长图时只能取消。
    pub fn end(&mut self, end: End, cx: &mut Context<Self>) {
        if self.end.is_some() || (end != End::Cancel && self.size.is_none()) {
            return;
        }
        self.end = Some(end);
        self.auto = false;
        platform::unhook();
        let windows = std::mem::take(&mut self.windows);
        let preview = self.preview.take().map(|preview| preview.image);
        let control = self.control.take();
        // 可能正在某个窗口的点击回调里，窗口这时借不出来。
        cx.defer(move |cx| {
            for handle in windows {
                let _ = handle.update(cx, |_, window, cx| {
                    if Some(handle) == control
                        && let Some(image) = &preview
                    {
                        cx.drop_image(image.clone(), Some(window));
                    }
                    window.remove_window();
                });
            }
        });
        cx.notify();
    }

    fn stepped(&mut self, step: Step, cx: &mut Context<Self>) {
        self.status = match (step.failed, step.outcome) {
            (true, _) => Status::Failed,
            (_, Some(Outcome::Full(_))) => Status::Full,
            _ if self.status == Status::Full => Status::Full,
            (_, Some(Outcome::Lost)) => Status::TooFast,
            (_, Some(Outcome::Appended(_))) => Status::Stitching,
            _ if step.started || self.status == Status::Failed => Status::Stitching,
            _ => self.status,
        };
        if let Some((frames, size)) = step.stitched {
            self.frames = frames;
            self.size = Some(size);
        }
        if let Some(preview) = step.preview {
            let old = self.preview.replace(preview).map(|preview| preview.image);
            if let (Some(old), Some(control)) = (old, self.control) {
                cx.defer(move |cx| {
                    let _ = control.update(cx, |_, window, cx| cx.drop_image(old, Some(window)));
                });
            }
        }
        cx.notify();
    }
}

/// 后台截帧和拼接的全部状态。
pub struct Frames {
    grabber: platform::Grabber,
    width: usize,
    height: usize,
    /// 屏幕像素每逻辑像素。
    scale: f32,
    stitcher: Option<Stitcher>,
    /// 上一次截到的帧，和它有没有拼过（或当了第一帧）。
    previous: Option<Vec<u8>>,
    used: bool,
    /// 预览图的像素宽度和要取的长图行数。
    preview_width: u32,
    preview_rows: usize,
}

/// 一拍的结果。
#[derive(Default)]
struct Step {
    /// 这一帧和上一次截到的一样 / 不一样（截屏失败时两个都是假）。
    stable: bool,
    changed: bool,
    failed: bool,
    /// 这一帧当了第一帧。
    started: bool,
    outcome: Option<Outcome>,
    /// 长图变了：帧数和宽高。
    stitched: Option<(usize, (usize, usize))>,
    preview: Option<Preview>,
}

impl Frames {
    /// `width`、`height` 是选区的像素大小，`scale` 是屏幕像素每逻辑像素（预览图按它取清晰度）。
    pub fn new(grabber: platform::Grabber, width: usize, height: usize, scale: f32) -> Self {
        Self {
            grabber,
            width,
            height,
            scale,
            stitcher: None,
            previous: None,
            used: false,
            preview_width: (PREVIEW_WIDTH * scale).round().max(1.) as u32,
            preview_rows: (PREVIEW_HEIGHT / PREVIEW_WIDTH * width as f32).ceil() as usize,
        }
    }

    fn step(&mut self) -> Step {
        let frame = match self.grabber.grab() {
            Ok(frame) => frame,
            Err(err) => {
                log::warn!("a scrolling capture frame failed: {err:#}");
                return Step {
                    failed: true,
                    ..Step::default()
                };
            }
        };
        if self.previous.as_deref() != Some(frame.as_slice()) {
            self.previous = Some(frame);
            self.used = false;
            return Step {
                changed: true,
                ..Step::default()
            };
        }
        if self.used {
            return Step {
                stable: true,
                ..Step::default()
            };
        }
        self.used = true;

        let (started, outcome) = match self.stitcher.as_mut() {
            Some(stitcher) => (false, Some(stitcher.push(&frame))),
            None => {
                self.stitcher = Stitcher::new(self.width, self.height, frame, self.scale);
                if self.stitcher.is_none() {
                    log::error!("a {}×{} frame has the wrong size", self.width, self.height);
                }
                (self.stitcher.is_some(), None)
            }
        };
        if let Some(outcome) = &outcome {
            log::info!("scrolling capture: {outcome:?}");
        }
        let grew = started || matches!(outcome, Some(Outcome::Appended(_) | Outcome::Full(1..)));
        let stitched = self
            .stitcher
            .as_ref()
            .filter(|_| grew)
            .map(|stitcher| (stitcher.frames(), (stitcher.width(), stitcher.height())));
        Step {
            stable: true,
            started,
            outcome,
            stitched,
            preview: grew.then(|| self.preview()).flatten(),
            ..Step::default()
        }
    }

    /// 长图最下面一段缩成预览宽度（图片按 BGRA 存，和截图一样）。
    fn preview(&self) -> Option<Preview> {
        let bottom = self.stitcher.as_ref()?.bottom(self.preview_rows);
        let rows = bottom.height;
        let height = (rows as f32 * self.preview_width as f32 / bottom.width.max(1) as f32)
            .round()
            .max(1.) as u32;
        let image = RgbaImage::from_raw(bottom.width as u32, rows as u32, bottom.bgra)?;
        let thumbnail = imageops::thumbnail(&image, self.preview_width, height);
        Some(Preview {
            image: Arc::new(RenderImage::new(vec![image::Frame::new(thumbnail)])),
            rows,
        })
    }
}

/// 自动滚动：画面停稳且离上一格够久才滚下一格。
#[derive(Default)]
struct AutoScroll {
    last: Option<Instant>,
    /// 上一格之后画面变过。
    moved: bool,
    still: u32,
}

impl AutoScroll {
    /// 返回是否该停：指针离开选区（在控制窗口上时只暂停，好去点「停止」）、到底。
    fn tick(&mut self, step: &Step, layout: &Layout) -> bool {
        self.moved |= step.changed;
        if !step.stable || self.last.is_some_and(|last| last.elapsed() < SCROLL_EVERY) {
            return false;
        }
        if platform::cursor_in(layout.control) {
            return false;
        }
        if !platform::cursor_in(layout.selection) {
            return true;
        }
        self.still = if self.last.is_some() && !self.moved {
            self.still + 1
        } else {
            0
        };
        if self.still >= STILL_SCROLLS {
            return true;
        }
        self.moved = false;
        self.last = Some(Instant::now());
        platform::wheel_down();
        false
    }
}

/// 截帧循环，会话结束后交付长图。
pub async fn run(
    session: WeakEntity<ScrollSession>,
    mut frames: Frames,
    layout: Layout,
    cx: &mut AsyncApp,
) {
    let mut auto = AutoScroll::default();
    let end = loop {
        cx.background_executor().timer(TICK).await;
        let Ok((end, on)) = session.read_with(cx, |session, _| (session.end, session.auto)) else {
            break End::Cancel;
        };
        if let Some(end) = end {
            break end;
        }
        let (back, step) = cx
            .background_executor()
            .spawn(async move {
                let step = frames.step();
                (frames, step)
            })
            .await;
        frames = back;
        if !on {
            auto = AutoScroll::default();
        }
        let full = matches!(step.outcome, Some(Outcome::Full(_)));
        let stop = on && (full || auto.tick(&step, &layout));
        let updated = session.update(cx, |session, cx| {
            session.stepped(step, cx);
            if stop {
                session.set_auto(false, cx);
            }
        });
        if updated.is_err() {
            break End::Cancel;
        }
    };
    if let (End::Deliver(action), Some(stitcher)) = (end, frames.stitcher) {
        deliver(action, stitcher, cx).await;
    }
    cx.update(super::closed);
}

/// 后台编码成 PNG，按动作复制、保存或贴图；打开了存入历史时再存一条（没有识别出的行）。
/// 没有主程序（自测）时只写日志。
async fn deliver(action: Action, stitcher: Stitcher, cx: &mut AsyncApp) {
    let started = Instant::now();
    let (width, height, frames) = (stitcher.width(), stitcher.height(), stitcher.frames());
    let png = cx
        .background_executor()
        .spawn(async move { encode(stitcher) })
        .await;
    let png = match png {
        Ok(png) => png,
        Err(err) => {
            log::error!("the long image could not be encoded: {err:#}");
            return;
        }
    };
    log::info!(
        "{action:?}: a {width}×{height} long image from {frames} frames, encoded in {} ms \
         ({} bytes)",
        started.elapsed().as_millis(),
        png.len()
    );
    if !host::attached() {
        log::info!("no host is attached; the long image is not delivered");
        return;
    }
    cx.update(|cx| {
        overlay::deliver(Some(action), Some(&png), None, cx);
        if host::context(cx).store_history {
            host::deliver_png(
                [&png],
                "store",
                |job_id, [path]| ScreenshotEvent::Store {
                    job_id,
                    path,
                    lines: Vec::new(),
                },
                cx,
            );
        }
    });
}

fn encode(stitcher: Stitcher) -> anyhow::Result<Vec<u8>> {
    let image = stitcher.finish();
    let rgb: Vec<u8> = image
        .bgra
        .chunks_exact(4)
        .flat_map(|bgra| [bgra[2], bgra[1], bgra[0]])
        .collect();
    let rgb = RgbImage::from_raw(image.width as u32, image.height as u32, rgb)
        .ok_or_else(|| anyhow!("the long image has the wrong size"))?;
    Ok(capture::encode_png(&rgb)?)
}
