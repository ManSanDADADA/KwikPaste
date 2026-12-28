//! OS 级剪贴板监听：把 clipboard-rs 的 watcher 接到「读取 → 去重入库 → 通知宿主」闭环。
//!
//! clipboard-rs 已实现 macOS（`NSPasteboard.changeCount` 轮询）/ Windows
//! （`AddClipboardFormatListener` → `WM_CLIPBOARDUPDATE`）的平台监听，这里不重复造。
//!
//! 线程模型：`ClipboardWatcherContext::start_watch()` 是阻塞调用，故整个监听跑在独立
//! `std::thread` 上。系统剪贴板句柄**在该线程内构造**，不跨线程移动；只有 `Send` 的数据
//! （记录、来源应用）会被投递到 core runtime 做入库与通知。
//!
//! 一次变化的处理拆成可测试的 [`capture_change`]：自动测试用内存剪贴板驱动它，监听线程本身只能真机验证。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use clipboard_rs::{ClipboardHandler, ClipboardWatcher, ClipboardWatcherContext, WatcherShutdown};
use tokio::sync::OwnedRwLockReadGuard;

use super::apps_registry::materialize_source;
use super::backend::{ClipboardBackend, SystemClipboard};
use super::formats::PrivateFormat;
use super::ingest::build_item_with_settings;
use super::read::ClipboardReader;
use crate::app_ids::contains_app;
use crate::db::models::{ClipboardApp, ClipboardItem, ClipboardKind};
use crate::error::{AppError, Result};
use crate::root::CoreInner;

/// macOS 轮询 `changeCount` 的间隔。clipboard-rs 默认 500ms，对复制响应（尤其图片）偏慢；
/// 120ms 跟手且 CPU 开销可忽略。Windows 走事件驱动（`WM_CLIPBOARDUPDATE`），此值被忽略。
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(120);

/// 同一次复制的重复通知窗口，见 [`RepeatFilter`]。
const REPEAT_WINDOW: Duration = Duration::from_secs(1);

/// 别的程序占着 Windows 剪贴板时读取失败，在有界时间内重试。写入方可能一直开着剪贴板直到写完：
/// Snowshot 先放位图、再现场编码大图 PNG，变化通知先到、剪贴板却要几百毫秒后才放开，所以总共要等到 2 秒左右。
const CLIPBOARD_READ_RETRY_DELAYS: [Duration; 7] = [
    Duration::from_millis(15),
    Duration::from_millis(35),
    Duration::from_millis(75),
    Duration::from_millis(150),
    Duration::from_millis(300),
    Duration::from_millis(600),
    Duration::from_millis(1000),
];

/// Windows 上收到变化通知后先等剪贴板静下来再读。Excel 拖动单元格时会先把选区放上剪贴板、紧接着自己再打开剪贴板；
/// 这时去读（文本、HTML、RTF 都要 Excel 现场渲染）会占住剪贴板，Excel 就弹「剪贴板出现问题」。
#[cfg(target_os = "windows")]
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(150);

/// macOS 上应用清空剪贴板时序号就变了，内容随后才写进去（序号不再变），马上读会读到空的或只写了一部分的。
/// 来源应用取的是等待之后的前台应用，所以只等一小会儿。
#[cfg(target_os = "macos")]
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(40);

/// 剪贴板一直在变时最多等这么多轮，之后照常读取。
const CLIPBOARD_SETTLE_MAX_ROUNDS: usize = 6;

/// 剪贴板序号：Windows `GetClipboardSequenceNumber`（没有剪贴板权限时取不到），macOS `changeCount`。
fn clipboard_sequence() -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        clipboard_win::seq_num().map(|seq| seq.get())
    }
    #[cfg(target_os = "macos")]
    {
        u32::try_from(objc2_app_kit::NSPasteboard::generalPasteboard().changeCount()).ok()
    }
}

/// 等到剪贴板序号在一个 [`CLIPBOARD_SETTLE_DELAY`] 内不再变化，返回最终序号。
fn wait_for_settled_clipboard() -> Option<u32> {
    let mut seq = clipboard_sequence();
    for _ in 0..CLIPBOARD_SETTLE_MAX_ROUNDS {
        std::thread::sleep(CLIPBOARD_SETTLE_DELAY);
        let next = clipboard_sequence();
        if next == seq {
            break;
        }
        seq = next;
    }
    seq
}

fn read_with_retry<T, E: std::fmt::Display>(
    retry_delays: &[Duration],
    mut read: impl FnMut() -> std::result::Result<Option<T>, E>,
) -> std::result::Result<Option<T>, E> {
    let mut result = read();
    for delay in retry_delays {
        let Err(err) = &result else {
            return result;
        };
        log::debug!("clipboard watcher: read failed ({err}); retrying in {delay:?}");
        std::thread::sleep(*delay);
        result = read();
    }
    result
}

/// 监听暂停开关。切换存储位置、覆盖导入备份期间置位，回调早返回跳过整条入库链路。
/// 不停 watcher 线程本身，避免反复重建平台句柄。
#[derive(Debug, Default, Clone)]
pub struct WatcherPause(Arc<AtomicBool>);

impl WatcherPause {
    pub fn is_paused(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, paused: bool) {
        self.0.store(paused, Ordering::Relaxed);
    }

    /// 暂停采集，返回的 guard drop 时恢复成暂停前的状态（宿主原本就暂停着则保持暂停）。
    pub(crate) fn pause_scoped(&self) -> PauseGuard {
        let previous = self.0.swap(true, Ordering::Relaxed);
        PauseGuard {
            pause: self.clone(),
            previous,
        }
    }
}

/// 一次复制可能触发好几次剪贴板通知：.NET 的 `Clipboard.SetText` 先 `OleSetClipboard` 再
/// `OleFlushClipboard`，两次 `WM_CLIPBOARDUPDATE` 相隔十几毫秒；macOS 上两次写入也可能落在两次轮询里。
/// 内容与上一次采集相同、间隔不到窗口的通知算同一次复制，不再入库：否则去重入库会再发一个同步序号、
/// 再放一次提示音、再推一次给同步设备。中间复制过别的内容、或者隔了窗口再复制，都是真的再次复制。
pub(crate) struct RepeatFilter {
    window: Duration,
    last: Option<(String, Instant)>,
}

impl RepeatFilter {
    pub(crate) fn new(window: Duration) -> Self {
        Self { window, last: None }
    }

    /// 记下这次采集的内容；它是上一次采集的重复通知时返回 `true`。连续的重复通知顺延窗口。
    fn is_repeat(&mut self, content_hash: &str, now: Instant) -> bool {
        let repeat = matches!(
            &self.last,
            Some((hash, at)) if hash == content_hash && now.saturating_duration_since(*at) < self.window
        );
        self.last = Some((content_hash.to_owned(), now));
        repeat
    }
}

/// [`WatcherPause::pause_scoped`] 的恢复 guard。
pub(crate) struct PauseGuard {
    pause: WatcherPause,
    previous: bool,
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        self.pause.set_paused(self.previous);
    }
}

/// 处理一次剪贴板变化的同步部分：识别来源 → 过滤忽略的应用 → 读取（带重试）→ 转成记录
/// （图片在这里落盘）→ 同一次复制的重复通知、自身写回则跳过 → 补齐来源应用。返回 `None` 表示这次不入库。
///
/// **先**抓来源应用：Windows 优先用剪贴板所有者，其它情况用前台。自身写回的事件会在 guard 处丢弃，
/// 但顺序换不得：guard 判定依赖 content_hash，必须先把内容读出来才能判，而读取期间用户可能已经切走前台。
/// `cursor` 是收到通知时的光标位置：截图工具名单里的应用写入的图片，来源记成那里的程序。
/// 在监听线程调用；返回的图片发布 guard 必须随记录保留到异步入库完成。
pub(crate) fn capture_change<B: ClipboardBackend>(
    core: &CoreInner,
    reader: &ClipboardReader<B>,
    cursor: Option<(i32, i32)>,
    retry_delays: &[Duration],
    repeats: &mut RepeatFilter,
) -> Option<(
    ClipboardItem,
    Option<ClipboardApp>,
    OwnedRwLockReadGuard<()>,
)> {
    if core.watcher_pause.is_paused() {
        return None;
    }

    let sequence = clipboard_sequence();

    let owner = core.platform().clipboard_owner();
    let source = core.platform().clipboard_source_app(owner.as_deref());
    log::debug!("clipboard change: owner {owner:?}");
    let settings = core.settings.snapshot();

    // 用户在偏好里勾选了「过滤此应用」时整条丢弃，省掉无效的读取与图片解码。按应用比较：
    // 商店、Squirrel 应用升级后路径换了版本号，勾选时存下的旧版本 id 照样命中。
    if let Some(src) = &source {
        if contains_app(&settings.clipboard.filters.excluded_app_ids, &src.id) {
            return None;
        }
    }

    // 和来源应用一样要在读取之前认，读取大图期间窗口可能已经换了。
    let captured = source
        .as_ref()
        .filter(|src| contains_app(&settings.clipboard.capture.screenshot_app_ids, &src.id))
        .and_then(|src| core.platform().app_at(cursor?, &src.id));

    let payload = match read_with_retry(retry_delays, || {
        reader.read_with_capture(&settings.clipboard.capture)
    }) {
        Ok(Some(payload)) => payload,
        Ok(None) => return None,
        Err(err) => {
            log::warn!("clipboard watcher: read failed: {err}");
            return None;
        }
    };

    // 归属识别或重试期间内容已变，交给下一条变化通知重新过滤来源，不能沿用旧归属。
    // 没有剪贴板权限时两次都取不到序号，照常采集。
    if clipboard_sequence() != sequence {
        return None;
    }

    // 源应用常在有人读时才现场渲染私有格式，渲染会改序号，所以放在上面的核对之后读。
    let formats = reader.read_private_formats(&payload, &settings.clipboard.capture, sequence);

    let payload = super::merge_lines_for_app(
        payload,
        &settings.clipboard.capture.merge_lines_app_ids,
        source.as_ref().map(|src| src.id.as_str()),
    );

    let publication = core.rt.block_on(core.cleanup.image_publication());
    let mut item = match build_item_with_settings(
        &core.images,
        &payload,
        &settings.clipboard.capture,
        &settings.clipboard.sensitive,
        settings.clipboard.content.copy_plain,
        settings.clipboard.compiled_rules(),
    ) {
        Ok(Some(item)) => item,
        Ok(None) => return None,
        Err(err) => {
            log::warn!("clipboard watcher: build item failed: {err}");
            return None;
        }
    };

    // 同一次复制的重复通知、自身写回触发的变更（避免回环）都跳过入库。两样都要判：
    // 刚复制过的内容马上被写回时，写回的通知也是「重复」，但仍要消费掉写回登记，
    // 不然它会吞掉之后一次真的复制。
    let repeat = repeats.is_repeat(&item.content_hash, Instant::now());
    let own_writeback = core.guard.should_skip(&item.content_hash);
    if repeat || own_writeback {
        return None;
    }
    if crate::wetype::written_by_official_client(core, owner.as_deref()) {
        return None;
    }
    store_formats(core, &item, &formats);

    // 自动分组和上面的忽略名单都认实际写入剪贴板的应用，截图工具已有的规则不受来源改写影响。
    item.group_id = source
        .as_ref()
        .and_then(|src| super::persist::auto_group(&settings.clipboard.auto_group_rules, &src.id));
    let source = match item.kind {
        ClipboardKind::Image => captured.or(source),
        _ => source,
    };
    let source_app = source.map(|src| materialize_source(&core.app_icons, Some(&core.apps), src));
    if let Some(src) = &source_app {
        item.source_app_id = Some(src.id.clone());
    }

    Some((item, source_app, publication))
}

/// 图片记录存下随图的私有格式；失败只记日志，图片照样入库。
pub(crate) fn store_formats(core: &CoreInner, item: &ClipboardItem, formats: &[PrivateFormat]) {
    if item.kind != ClipboardKind::Image {
        return;
    }
    if let Err(err) = core.images.store_formats(&item.content, formats) {
        log::warn!("store clipboard formats for {} failed: {err}", item.content);
    }
}

/// 把 [`capture_change`] 的结果交给 core runtime 入库并通知宿主；失败只记日志（监听场景无人接收结果）。
fn persist_captured(
    core: Arc<CoreInner>,
    item: ClipboardItem,
    source_app: Option<ClipboardApp>,
    publication: OwnedRwLockReadGuard<()>,
) {
    let rt = core.rt.clone();
    rt.spawn(async move {
        let _publication = publication;
        if let Err(err) =
            super::persist::persist_and_notify(&core, &item, source_app.as_ref()).await
        {
            log::error!("clipboard watcher: persist failed: {err}");
        }
    });
}

/// 在独立线程上启动 OS 级监听，返回停止句柄：句柄被丢弃时监听线程退出。
/// 平台句柄创建失败时返回错误，不会留下半启动的线程。
pub(crate) fn spawn(core: &Arc<CoreInner>) -> Result<WatcherShutdown> {
    let weak = Arc::downgrade(core);
    let running = core.watcher_running.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();

    std::thread::Builder::new()
        .name("clipboard-watcher".to_owned())
        .spawn(move || {
            // 平台剪贴板句柄在本线程内构造，不跨线程移动。
            let reader = match SystemClipboard::new() {
                Ok(backend) => ClipboardReader::with_backend(backend),
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };
            let mut watcher =
                match ClipboardWatcherContext::new_with_interval(CLIPBOARD_POLL_INTERVAL) {
                    Ok(watcher) => watcher,
                    Err(err) => {
                        let _ = ready_tx.send(Err(AppError::Clipboard(err.to_string())));
                        return;
                    }
                };

            watcher.add_handler(ClipboardChangeHandler {
                reader,
                core: weak,
                repeats: RepeatFilter::new(REPEAT_WINDOW),
                handled_seq: None,
            });
            running.store(true, Ordering::Relaxed);
            if ready_tx.send(Ok(watcher.get_shutdown_channel())).is_err() {
                running.store(false, Ordering::Relaxed);
                return;
            }

            log::info!("clipboard watcher started");
            // 阻塞直至停止句柄被丢弃。
            watcher.start_watch();
            running.store(false, Ordering::Relaxed);
            log::info!("clipboard watcher stopped");
        })
        .map_err(|err| AppError::Other(anyhow!("failed to spawn clipboard watcher: {err}")))?;

    ready_rx
        .recv()
        .map_err(|_| AppError::Other(anyhow!("clipboard watcher exited before starting")))?
}

struct ClipboardChangeHandler {
    reader: ClipboardReader<SystemClipboard>,
    core: Weak<CoreInner>,
    repeats: RepeatFilter,
    /// 已经读过的剪贴板序号：等待期间排队的通知指向同一次变化，不再重复读取。
    handled_seq: Option<u32>,
}

impl ClipboardHandler for ClipboardChangeHandler {
    fn on_clipboard_change(&mut self) {
        // 截图工具在松开鼠标时就复制，光标还停在选区里；等剪贴板静下来再取，可能已经移走了。
        let cursor = self
            .core
            .upgrade()
            .and_then(|core| core.platform().cursor_position());

        if self.handled_seq.is_some() && clipboard_sequence() == self.handled_seq {
            return;
        }
        self.handled_seq = wait_for_settled_clipboard();

        let Some(core) = self.core.upgrade() else {
            return;
        };

        if let Some((item, source_app, publication)) = capture_change(
            &core,
            &self.reader,
            cursor,
            &CLIPBOARD_READ_RETRY_DELAYS,
            &mut self.repeats,
        ) {
            persist_captured(core, item, source_app, publication);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const ZERO_DELAY_RETRIES: [Duration; 3] = [Duration::ZERO; 3];

    #[test]
    fn repeat_filter_merges_notifications_of_one_copy() {
        let mut repeats = RepeatFilter::new(Duration::from_secs(1));
        let start = Instant::now();

        assert!(!repeats.is_repeat("a", start));
        assert!(repeats.is_repeat("a", start + Duration::from_millis(17)));
        // 连续的重复通知顺延窗口。
        assert!(repeats.is_repeat("a", start + Duration::from_millis(900)));
        assert!(repeats.is_repeat("a", start + Duration::from_millis(1800)));
        // 隔了窗口、或者中间复制过别的内容，都是真的再次复制。
        assert!(!repeats.is_repeat("a", start + Duration::from_millis(2800)));
        assert!(!repeats.is_repeat("b", start + Duration::from_millis(2810)));
        assert!(!repeats.is_repeat("a", start + Duration::from_millis(2820)));
    }

    #[test]
    fn clipboard_read_retry_returns_immediate_success() {
        let attempts = Cell::new(0);

        let result = read_with_retry(&ZERO_DELAY_RETRIES, || {
            attempts.set(attempts.get() + 1);
            Ok::<_, &'static str>(Some("captured"))
        });

        assert_eq!(result, Ok(Some("captured")));
        assert_eq!(attempts.get(), 1);
    }

    #[test]
    fn clipboard_read_retry_recovers_after_transient_error() {
        let attempts = Cell::new(0);

        let result = read_with_retry(&ZERO_DELAY_RETRIES, || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err("clipboard busy")
            } else {
                Ok(Some("captured"))
            }
        });

        assert_eq!(result, Ok(Some("captured")));
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn clipboard_read_retry_does_not_retry_empty_content() {
        let attempts = Cell::new(0);

        let result = read_with_retry(&ZERO_DELAY_RETRIES, || {
            attempts.set(attempts.get() + 1);
            Ok::<Option<&'static str>, &'static str>(None)
        });

        assert_eq!(result, Ok(None));
        assert_eq!(attempts.get(), 1);
    }

    #[test]
    fn clipboard_read_retry_returns_final_error_after_exhaustion() {
        let attempts = Cell::new(0);

        let result = read_with_retry(&ZERO_DELAY_RETRIES, || {
            attempts.set(attempts.get() + 1);
            Err::<Option<&'static str>, _>(attempts.get())
        });

        assert_eq!(result, Err(4));
        assert_eq!(attempts.get(), 4);
    }
}
