//! macOS：ScreenCaptureKit。先取可共享内容（显示器和窗口），再给每块屏开一个 `SCStream`，
//! 收到第一帧就停。没有屏幕录制权限时取可共享内容就会失败。
//!
//! 屏幕坐标是 point，原点在主屏左上角、y 向下（`CGDisplayBounds`、`SCWindow.frame` 都是这个坐标系）。
//!
//! 长截图另开一个持续的流（[`Stream`]），只截选区。

use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use block2::RcBlock;
use kwikpaste_ext_protocol::CaptureFailure;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSError, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCRunningApplication, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use super::Frame;
use crate::geometry::Rect;

/// 等系统回调的上限。
const TIMEOUT: Duration = Duration::from_secs(3);
/// `SCStreamErrorUserDeclined`：没有屏幕录制权限。
const USER_DECLINED: isize = -3801;
/// `kCVPixelFormatType_32BGRA`。
const BGRA: u32 = 0x4247_5241;
/// 长截图截帧的帧率上限。
const STREAM_FPS: i32 = 10;

/// 一块屏的结果只报一次：第一帧，或者开流失败的原因。
type Report = Arc<Mutex<Option<mpsc::Sender<Result<Frame, String>>>>>;

/// ScreenCaptureKit 的可共享内容是不可变快照（Swift 里是 `Sendable`），可以带到别的线程读。
struct Content(Retained<SCShareableContent>);

unsafe impl Send for Content {}

pub fn capture() -> Result<(Vec<Frame>, Vec<Rect>), CaptureFailure> {
    let content = shareable_content()?;
    let windows = windows(&content.0);
    let displays = unsafe { content.0.displays() };

    let (sender, reports) = mpsc::channel();
    let mut streams = Vec::new();
    for display in displays.iter() {
        let report: Report = Arc::new(Mutex::new(Some(sender.clone())));
        match start(&display, report) {
            Ok(stream) => streams.push(stream),
            Err(err) => log::warn!("a display was skipped: {err}"),
        }
    }
    drop(sender);

    let deadline = Instant::now() + TIMEOUT;
    let mut frames = Vec::new();
    for _ in 0..streams.len() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            log::warn!("some displays sent no frame in time");
            break;
        };
        match reports.recv_timeout(left) {
            Ok(Ok(frame)) => frames.push(frame),
            Ok(Err(err)) => log::warn!("a display was skipped: {err}"),
            Err(_) => {
                log::warn!("some displays sent no frame in time");
                break;
            }
        }
    }
    for stream in &streams {
        unsafe { stream.stopCaptureWithCompletionHandler(None) };
    }
    Ok((frames, windows))
}

fn shareable_content() -> Result<Content, CaptureFailure> {
    let (sender, received) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err((error.code(), error.localizedDescription().to_string())),
                None => unsafe { Retained::retain(content) }
                    .map(Content)
                    .ok_or((0, "no shareable content".to_owned())),
            };
            let _ = sender.send(result);
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &handler,
        );
    }
    match received.recv_timeout(TIMEOUT) {
        Ok(Ok(content)) => Ok(content),
        Ok(Err((USER_DECLINED, _))) => Err(CaptureFailure::Permission),
        Ok(Err((code, message))) => Err(CaptureFailure::Other {
            message: format!("{message} ({code})"),
        }),
        Err(_) => Err(CaptureFailure::Other {
            message: "ScreenCaptureKit did not answer".into(),
        }),
    }
}

/// 普通层级（`windowLayer == 0`）、在屏幕上的窗口；菜单栏、Dock 之类不算。
fn windows(content: &SCShareableContent) -> Vec<Rect> {
    unsafe { content.windows() }
        .iter()
        .filter(|window| unsafe { window.isOnScreen() && window.windowLayer() == 0 })
        .map(|window| from_cg(unsafe { window.frame() }))
        .filter(|rect| !rect.is_empty())
        .collect()
}

fn start(display: &SCDisplay, report: Report) -> Result<Retained<SCStream>, String> {
    let id = unsafe { display.displayID() };
    let mode = CGDisplayCopyDisplayMode(id);
    let width = CGDisplayMode::pixel_width(mode.as_deref());
    let height = CGDisplayMode::pixel_height(mode.as_deref());
    unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::<SCWindow>::new(),
        );
        let configuration = SCStreamConfiguration::new();
        configuration.setPixelFormat(BGRA);
        configuration.setWidth(width);
        configuration.setHeight(height);
        // 覆盖层上有真的光标，截图里不要再有一个。
        configuration.setShowsCursor(false);
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &configuration,
            None,
        );
        let output = StreamOutput::new({
            let report = report.clone();
            move |buffer: &CVPixelBuffer| {
                let frame = copy_pixels(buffer)
                    .map(|(width, height, bgra)| Frame {
                        bounds: from_cg(CGDisplayBounds(id)),
                        width,
                        height,
                        bgra,
                        display: u64::from(id),
                    })
                    .ok_or_else(|| "the frame could not be read".to_owned());
                send(&report, frame);
            }
        });
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                None,
            )
            .map_err(|error| error.localizedDescription().to_string())?;
        let handler = RcBlock::new(move |error: *mut NSError| {
            if let Some(error) = unsafe { error.as_ref() } {
                send(&report, Err(error.localizedDescription().to_string()));
            }
        });
        stream.startCaptureWithCompletionHandler(Some(&handler));
        Ok(stream)
    }
}

/// 长截图的截帧流：选区开一个 `SCStream`（不含光标，排除本进程的窗口），留着最新一帧。
/// 画面不变时 ScreenCaptureKit 不发新帧，最新一帧就一直是它。
pub struct Stream {
    stream: Retained<SCStream>,
    /// 实机确认：`SCStream` 是否强引用输出对象。这里自己留着，流停之前不会被释放。
    _output: Retained<StreamOutput>,
    latest: Arc<(Mutex<Option<Vec<u8>>>, Condvar)>,
    /// 帧的字节数：选区的像素宽 × 高 × 4。
    bytes: usize,
}

// SAFETY: `SCStream` 的启停可以在任意线程调用；输出对象只在 ScreenCaptureKit 的队列里调用自己的
// 闭包（`Send + Sync`）。
unsafe impl Send for Stream {}

impl Stream {
    /// `display` 同 [`Frame::display`]；`source` 是选区在这块屏里的 point（这块屏左上角为原点），
    /// `width`、`height` 是选区的像素大小，输出按它缩放（正好一比一）。
    /// 本进程要已经有窗口显示着，才在可共享内容的应用列表里、能被排除。
    pub fn start(display: u64, source: Rect, width: usize, height: usize) -> anyhow::Result<Self> {
        let content = shareable_content().map_err(|failure| anyhow!("{failure:?}"))?;
        let screen = unsafe { content.0.displays() }
            .iter()
            .find(|screen| u64::from(unsafe { screen.displayID() }) == display)
            .ok_or_else(|| anyhow!("display {display} is not in the shareable content"))?;
        let pid = std::process::id() as libc::pid_t;
        let own: Vec<Retained<SCRunningApplication>> = unsafe { content.0.applications() }
            .iter()
            .filter(|application| unsafe { application.processID() } == pid)
            .collect();
        if own.is_empty() {
            log::warn!("this process is not in the shareable content; its windows are captured");
        }

        let latest = Arc::new((Mutex::new(None), Condvar::new()));
        let output = StreamOutput::new({
            let latest = latest.clone();
            move |buffer: &CVPixelBuffer| {
                let Some((_, _, bgra)) = copy_pixels(buffer) else {
                    return;
                };
                let (frame, arrived) = &*latest;
                *frame.lock().unwrap_or_else(PoisonError::into_inner) = Some(bgra);
                arrived.notify_all();
            }
        });
        unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &screen,
                &NSArray::from_retained_slice(&own),
                &NSArray::<SCWindow>::new(),
            );
            let configuration = SCStreamConfiguration::new();
            configuration.setPixelFormat(BGRA);
            configuration.setSourceRect(CGRect::new(
                CGPoint::new(f64::from(source.left), f64::from(source.top)),
                CGSize::new(f64::from(source.width()), f64::from(source.height())),
            ));
            configuration.setWidth(width);
            configuration.setHeight(height);
            // 光标会让相邻两帧对不上。
            configuration.setShowsCursor(false);
            configuration.setMinimumFrameInterval(CMTime::new(1, STREAM_FPS));
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                None,
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    None,
                )
                .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
            let handler = RcBlock::new(|error: *mut NSError| {
                if let Some(error) = unsafe { error.as_ref() } {
                    log::error!(
                        "the scrolling capture stream could not start: {}",
                        error.localizedDescription()
                    );
                }
            });
            stream.startCaptureWithCompletionHandler(Some(&handler));
            Ok(Self {
                stream,
                _output: output,
                latest,
                bytes: width * height * 4,
            })
        }
    }

    /// 最新一帧（紧凑的 BGRA）；刚开流还没有帧时最多等 [`TIMEOUT`]。
    pub fn latest(&self) -> anyhow::Result<Vec<u8>> {
        let (frame, arrived) = &*self.latest;
        let frame = frame.lock().unwrap_or_else(PoisonError::into_inner);
        let (frame, _) = arrived
            .wait_timeout_while(frame, TIMEOUT, |frame| frame.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        let frame = frame
            .clone()
            .ok_or_else(|| anyhow!("ScreenCaptureKit sent no frame"))?;
        if frame.len() != self.bytes {
            return Err(anyhow!(
                "the frame has {} bytes instead of {}",
                frame.len(),
                self.bytes
            ));
        }
        Ok(frame)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

fn send(report: &Report, result: Result<Frame, String>) {
    let sender = report.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(sender) = sender {
        let _ = sender.send(result);
    }
}

/// 把像素缓冲区按行拷成紧凑的 BGRA（每行末尾可能有对齐填充）。
fn copy_pixels(buffer: &CVPixelBuffer) -> Option<(u32, u32, Vec<u8>)> {
    let width = CVPixelBufferGetWidth(buffer);
    let height = CVPixelBufferGetHeight(buffer);
    let stride = CVPixelBufferGetBytesPerRow(buffer);
    let row = width * 4;
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
    let pixels = (!base.is_null() && stride >= row).then(|| {
        let mut pixels = Vec::with_capacity(row * height);
        for y in 0..height {
            pixels.extend_from_slice(unsafe {
                std::slice::from_raw_parts(base.add(y * stride), row)
            });
        }
        pixels
    });
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
    Some((
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        pixels?,
    ))
}

fn from_cg(rect: CGRect) -> Rect {
    Rect {
        left: rect.origin.x.round() as i32,
        top: rect.origin.y.round() as i32,
        right: (rect.origin.x + rect.size.width).round() as i32,
        bottom: (rect.origin.y + rect.size.height).round() as i32,
    }
}

/// 收到一帧图像时调用（在 ScreenCaptureKit 的队列里）。
type OnFrame = Box<dyn Fn(&CVPixelBuffer) + Send + Sync>;

struct OutputIvars {
    on_frame: OnFrame,
}

define_class!(
    // SAFETY: NSObject 没有子类化要求；`StreamOutput` 不实现 Drop，ivars 由 define_class! 释放。
    #[unsafe(super(NSObject))]
    #[ivars = OutputIvars]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer_of_type(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            buffer_type: SCStreamOutputType,
        ) {
            if buffer_type != SCStreamOutputType::Screen {
                return;
            }
            // 没有图像的样本（画面没变化时的状态帧）跳过，等下一帧。
            let Some(buffer) = (unsafe { sample_buffer.image_buffer() }) else {
                return;
            };
            (self.ivars().on_frame)(&buffer);
        }
    }
);

impl StreamOutput {
    fn new(on_frame: impl Fn(&CVPixelBuffer) + Send + Sync + 'static) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars {
            on_frame: Box::new(on_frame),
        });
        unsafe { msg_send![super(this), init] }
    }
}
