//! 与主程序的对接：stdin 上的命令由专用线程读出，经 channel 交给 GPUI；事件从 stdout 发出
//! （只经 [`send`] 一处，带锁）；请求按 `job_id` 等回复，回复后删掉请求带的临时文件。

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use futures::channel::oneshot;
use gpui::{App, Global, Task};
use kwikpaste_ext_protocol::{
    self as protocol, ScreenshotCommand, ScreenshotContext, ScreenshotEvent, ScreenshotReply,
    TranslateAvailability,
};
use kwikpaste_ui::theme::{self, ThemePreference};

use crate::overlay;

type Progress = Box<dyn FnMut(usize, Vec<String>, &mut App)>;

struct Pending {
    reply: oneshot::Sender<ScreenshotReply>,
    progress: Option<Progress>,
}

/// 主程序的 `Context`，加上还在等回复的请求。
pub struct Host {
    context: ScreenshotContext,
    pending: HashMap<String, Pending>,
    next_job: u64,
}

impl Global for Host {}

impl Default for Host {
    fn default() -> Self {
        Self {
            context: DEFAULT_CONTEXT.clone(),
            pending: HashMap::new(),
            next_job: 0,
        }
    }
}

/// 收到第一份 `Context` 之前用的值。
static DEFAULT_CONTEXT: LazyLock<ScreenshotContext> = LazyLock::new(|| ScreenshotContext {
    theme: "auto".into(),
    text_scale: 1.,
    locale: "zh-CN".into(),
    ocr: false,
    translate: TranslateAvailability::NotInstalled,
    first_language: "zh-Hans".into(),
    second_language: "en".into(),
    store_history: false,
    toolbar_layout: None,
});

/// 自测没有主程序：不往 stdout 写帧。
static ATTACHED: AtomicBool = AtomicBool::new(false);
static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
const TEMP_ROOT: &str = "kwikpaste-screenshot";

pub fn context(cx: &App) -> &ScreenshotContext {
    cx.try_global::<Host>()
        .map_or(&*DEFAULT_CONTEXT, |host| &host.context)
}

/// 接上主程序：读 stdin 的线程、命令循环；stdin 关闭（主程序退出或要我们退出）时退出。
/// 自测时收到第一份 `Context` 才算接上了主程序，stdin 关闭也不退出。
pub fn serve(selftest: bool, cx: &mut App) {
    if !selftest {
        ATTACHED.store(true, Ordering::SeqCst);
        clean_stale_temp();
        overlay::trim_when_idle(cx);
    }
    let (sender, commands) = async_channel::unbounded();
    let reader = std::thread::Builder::new()
        .name("stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut buffer = Vec::new();
            loop {
                match protocol::read_frame::<ScreenshotCommand>(&mut stdin, &mut buffer) {
                    Ok(Some(command)) => {
                        if sender.send_blocking(command).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        log::error!("unreadable frame from the host: {err}");
                        break;
                    }
                }
            }
        });
    if let Err(err) = reader {
        log::error!("the stdin reader could not start: {err}");
        cx.quit();
        return;
    }

    cx.spawn(async move |cx| {
        while let Ok(command) = commands.recv().await {
            cx.update(|cx| handle(command, cx));
        }
        if selftest {
            return;
        }
        log::info!("the host closed stdin; exiting");
        cx.update(|cx| {
            overlay::close(cx);
            cx.quit();
        });
    })
    .detach();
}

fn handle(command: ScreenshotCommand, cx: &mut App) {
    match command {
        ScreenshotCommand::Start { mode } => overlay::start(mode, cx),
        ScreenshotCommand::Context(context) => {
            ATTACHED.store(true, Ordering::SeqCst);
            apply_context(context, cx);
        }
        ScreenshotCommand::TranslationProgress {
            job_id,
            offset,
            texts,
        } => {
            // 调用期间释放 Host 的可变借用，覆盖层可能需要读取主题或插件状态。
            let update = cx
                .default_global::<Host>()
                .pending
                .get_mut(&job_id)
                .and_then(|pending| pending.progress.take());
            if let Some(mut update) = update {
                update(offset, texts, cx);
                if let Some(pending) = cx.default_global::<Host>().pending.get_mut(&job_id) {
                    pending.progress = Some(update);
                }
            }
        }
        ScreenshotCommand::Reply { job_id, result } => {
            match cx.default_global::<Host>().pending.remove(&job_id) {
                Some(waiter) => {
                    let _ = waiter.reply.send(result);
                }
                None => log::warn!("reply for an unknown job {job_id}"),
            }
        }
    }
}

/// 主题（`auto` 跟随窗口外观）、文字大小和语言即时生效。
fn apply_context(context: ScreenshotContext, cx: &mut App) {
    let preference = match context.theme.as_str() {
        "light" => ThemePreference::Light,
        "dark" => ThemePreference::Dark,
        _ => ThemePreference::System,
    };
    theme::set_preference(preference, cx);
    theme::set_text_scale(context.text_scale, cx);
    cx.default_global::<Host>().context = context;
    cx.refresh_windows();
}

/// 主程序在不在（自测时可能不在）。
pub fn attached() -> bool {
    ATTACHED.load(Ordering::SeqCst)
}

/// 写一帧事件到 stdout。
pub fn send(event: &ScreenshotEvent) -> io::Result<()> {
    if !ATTACHED.load(Ordering::SeqCst) {
        return Err(io::Error::other("no host is attached"));
    }
    let mut buffer = OUTPUT.lock().unwrap_or_else(PoisonError::into_inner);
    protocol::write_frame(&mut io::stdout().lock(), event, &mut buffer)
}

/// 发一个请求并等回复；回复到了（或发送失败）就删掉 `files`。
pub fn request(
    files: Vec<PathBuf>,
    event: impl FnOnce(String) -> ScreenshotEvent,
    cx: &mut App,
) -> impl Future<Output = ScreenshotReply> + 'static {
    request_inner(files, event, None, cx)
}

/// 只给支持按段显示的任务加标记；旧主程序会原样带回任务 ID，照常完成最终回复。
pub fn translate(
    paragraphs: Vec<String>,
    target: Option<String>,
    progress: impl FnMut(usize, Vec<String>, &mut App) + 'static,
    cx: &mut App,
) -> impl Future<Output = ScreenshotReply> + 'static {
    request_inner(
        Vec::new(),
        |job_id| ScreenshotEvent::Translate {
            job_id,
            paragraphs,
            target,
        },
        Some(Box::new(progress)),
        cx,
    )
}

fn request_inner(
    files: Vec<PathBuf>,
    event: impl FnOnce(String) -> ScreenshotEvent,
    progress: Option<Progress>,
    cx: &mut App,
) -> impl Future<Output = ScreenshotReply> + 'static {
    let (waiter, reply) = oneshot::channel();
    let host = cx.default_global::<Host>();
    host.next_job += 1;
    let job_id = if progress.is_some() {
        format!("{}{}", protocol::PROGRESS_JOB_PREFIX, host.next_job)
    } else {
        host.next_job.to_string()
    };
    host.pending.insert(
        job_id.clone(),
        Pending {
            reply: waiter,
            progress,
        },
    );
    let sent = send(&event(job_id.clone()));
    if sent.is_err() {
        cx.default_global::<Host>().pending.remove(&job_id);
    }

    async move {
        let reply = match sent {
            Ok(()) => reply.await.unwrap_or_else(|_| ScreenshotReply::Failed {
                message: "the host dropped the request".into(),
            }),
            Err(err) => ScreenshotReply::Failed {
                message: err.to_string(),
            },
        };
        for file in files {
            if let Err(err) = fs::remove_file(&file) {
                log::warn!("temporary file {} was not removed: {err}", file.display());
            }
        }
        reply
    }
}

/// 把 PNG 写成临时文件，用 `event(job_id, paths)` 发给主程序并等回复。
pub fn request_png<const N: usize>(
    pngs: [&[u8]; N],
    event: impl FnOnce(String, [String; N]) -> ScreenshotEvent,
    cx: &mut App,
) -> Task<ScreenshotReply> {
    let mut files = Vec::with_capacity(N);
    for png in pngs {
        match write_temp_png(png) {
            Ok(file) => files.push(file),
            Err(err) => {
                return Task::ready(ScreenshotReply::Failed {
                    message: format!("the image could not be written: {err}"),
                });
            }
        }
    }
    let paths = std::array::from_fn(|index| {
        files
            .get(index)
            .map(|file| file.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let reply = request(files, |job_id| event(job_id, paths), cx);
    cx.foreground_executor().spawn(reply)
}

/// 同 [`request_png`]，只记失败的日志。
pub fn deliver_png<const N: usize>(
    pngs: [&[u8]; N],
    what: &'static str,
    event: impl FnOnce(String, [String; N]) -> ScreenshotEvent,
    cx: &mut App,
) {
    let reply = request_png(pngs, event, cx);
    cx.foreground_executor()
        .spawn(async move {
            if let ScreenshotReply::Failed { message } = reply.await {
                log::warn!("the host could not {what} the image: {message}");
            }
        })
        .detach();
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir()
        .join(TEMP_ROOT)
        .join(std::process::id().to_string())
}

fn write_temp_png(png: &[u8]) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let dir = temp_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.png", NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::write(&path, png)?;
    Ok(path)
}

/// 启动时清掉已经不在运行的进程留下的临时目录。
fn clean_stale_temp() {
    let Ok(entries) = fs::read_dir(std::env::temp_dir().join(TEMP_ROOT)) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() || process_running(pid) {
            continue;
        }
        if let Err(err) = fs::remove_dir_all(entry.path()) {
            log::warn!("stale temporary directory of {pid} was not removed: {err}");
        }
    }
}

#[cfg(target_os = "windows")]
fn process_running(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let mut code = 0;
    let alive =
        unsafe { GetExitCodeProcess(process, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32;
    let _ = unsafe { CloseHandle(process) };
    alive
}

#[cfg(target_os = "macos")]
fn process_running(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    unsafe { libc::kill(pid, 0) == 0 || *libc::__error() == libc::EPERM }
}
