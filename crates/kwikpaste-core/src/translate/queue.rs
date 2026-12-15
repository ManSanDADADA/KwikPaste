//! 历史与截图各按需启动一条会话，截图不排在后台联网任务后面。
//! 闲置时不留线程、定时器和进程。

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use kwikpaste_ext_protocol::{
    self as protocol, FreeService, TranslateEngine, TranslateFailure, TranslateOutcome,
    TranslateRequest, TranslateResponse, SCREENSHOT_JOB, STREAM_SCREENSHOT_JOB,
};

use super::{config, languages, load, save, translatable, TranslationState};
use crate::db::models::ClipboardItem;
use crate::events::CoreEvent;
use crate::extensions::process::{self, ChildHandle, ProcessHost};
use crate::root::CoreInner;
use crate::settings::TranslateEngineKind;

const FREE_TIMEOUT: Duration = Duration::from_secs(30);
const AI_TIMEOUT: Duration = Duration::from_secs(120);
/// 队列空了以后进程再留这么久：连着翻几条时不用每次重起进程、重新连接。
const LINGER: Duration = Duration::from_secs(60);
/// 自动任务失败后自动队列暂停这么久，免得断网或被限流时一直重复请求。
const AUTO_PAUSE: Duration = Duration::from_secs(60);

type Helper = ProcessHost<TranslateRequest, TranslateResponse>;

struct Job {
    id: String,
    auto: bool,
    /// 截图扩展的整段文字：不落库，结果直接回给调用方。
    raw: Option<Raw>,
}

struct Raw {
    text: String,
    first: String,
    second: String,
    engine: TranslateEngine,
    deadline: Option<Instant>,
    preview: Option<super::screenshot::PreviewSender>,
    reply: tokio::sync::oneshot::Sender<TranslateOutcome>,
}

#[derive(Clone, Copy)]
enum Lane {
    History,
    Screenshot,
}

#[derive(Default)]
struct Worker {
    queue: VecDeque<Job>,
    running: bool,
    child: Option<ChildHandle>,
}

#[derive(Default)]
struct State {
    screenshot: Option<Arc<super::screenshot::Cached>>,
    history: Worker,
    shots: Worker,
    active: Option<String>,
    /// 最近一次失败的原因，重新排队时清掉。
    failed: HashMap<String, (TranslateFailure, String)>,
    /// `stop` 每调一次加一；在跑的会话发现变了就收尾退出。
    epoch: u64,
    /// 还没放开的 [`Paused`] 个数；不为零时新任务直接丢掉。
    suspended: u32,
    auto_paused_until: Option<Instant>,
    /// 「复制译文」「粘贴译文」刚写出的文本的指纹：监听把它记成新记录时，自动模式不翻。
    written: Option<String>,
}

impl State {
    fn worker(&mut self, lane: Lane) -> &mut Worker {
        match lane {
            Lane::History => &mut self.history,
            Lane::Screenshot => &mut self.shots,
        }
    }
}

#[derive(Default)]
pub(crate) struct TranslateService {
    core: OnceLock<Weak<CoreInner>>,
    state: Mutex<State>,
    history_wake: Condvar,
    screenshot_wake: Condvar,
    finished: tokio::sync::Notify,
}

impl TranslateService {
    pub(crate) fn bind(&self, core: Weak<CoreInner>) {
        let _ = self.core.set(core);
    }

    fn core(&self) -> Option<Arc<CoreInner>> {
        self.core.get()?.upgrade()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 只保留上一张完整译图。扩展启停会变更 epoch 并清空缓存。
    pub(super) fn screenshot(&self) -> (u64, Option<Arc<super::screenshot::Cached>>) {
        let state = self.state();
        (
            state.epoch,
            state
                .screenshot
                .as_ref()
                .filter(|entry| !entry.expired())
                .cloned(),
        )
    }

    pub(super) fn remember_screenshot(&self, epoch: u64, cached: super::screenshot::Cached) {
        let mut state = self.state();
        if state.epoch == epoch && state.suspended == 0 {
            state.screenshot = Some(Arc::new(cached));
        }
    }

    pub(crate) fn clear_screenshot(&self) {
        self.state().screenshot = None;
    }

    pub(super) fn expire_screenshot(&self) {
        self.state().screenshot.take_if(|entry| entry.expired());
    }

    pub(crate) fn status(&self, id: &str) -> TranslationState {
        let state = self.state();
        if state.active.as_deref() == Some(id) || state.history.queue.iter().any(|job| job.id == id)
        {
            return TranslationState::Pending;
        }
        match state.failed.get(id) {
            Some((kind, message)) => TranslationState::Failed {
                kind: *kind,
                message: message.clone(),
            },
            None => TranslationState::Idle,
        }
    }

    pub(crate) fn pending(&self, id: &str) -> bool {
        self.status(id) == TranslationState::Pending
    }

    pub(crate) fn mark_written(&self, content_hash: String) {
        self.state().written = Some(content_hash);
    }

    /// 排队，没有会话在跑就起一条。手动请求排到队首；已经在队里的自动请求不重复排。
    pub(crate) fn enqueue(&self, id: String, auto: bool) {
        let Some(core) = self.core() else {
            return;
        };
        let (start, epoch) = {
            let mut state = self.state();
            if state.suspended > 0 {
                return;
            }
            if state.active.as_deref() == Some(id.as_str()) {
                return;
            }
            if let Some(position) = state.history.queue.iter().position(|job| job.id == id) {
                if auto {
                    return;
                }
                state.history.queue.remove(position);
            }
            state.failed.remove(&id);
            let job = Job {
                id: id.clone(),
                auto,
                raw: None,
            };
            if auto {
                state.history.queue.push_back(job);
            } else {
                state.history.queue.push_front(job);
            }
            let start = !state.history.running;
            state.history.running = true;
            (start, state.epoch)
        };
        self.wake_or_start(&core, start, epoch, Lane::History);
        core.events
            .emit(CoreEvent::TranslationChanged { id: Some(id) });
    }

    /// 仅截图翻译快捷键触发，启动时不发送图片、原文或密钥。会话已存在时直接复用。
    pub(crate) fn warm_screenshot(&self) {
        let Some(core) = self.core() else { return };
        if core.offline()
            || core.settings.snapshot().extensions.translate.engine != TranslateEngineKind::Ai
        {
            return;
        }
        let epoch = {
            let mut state = self.state();
            if state.suspended > 0 || state.shots.running {
                return;
            }
            state.shots.running = true;
            state.epoch
        };
        self.wake_or_start(&core, true, epoch, Lane::Screenshot);
    }

    /// 截图有独立的短生命周期连接，关闭扩展时一起取消。
    pub(super) fn enqueue_raw(
        &self,
        text: String,
        (first, second): (String, String),
        engine: TranslateEngine,
        deadline: Option<Instant>,
        expected_epoch: u64,
        preview: Option<super::screenshot::PreviewSender>,
    ) -> tokio::sync::oneshot::Receiver<TranslateOutcome> {
        let (reply, receiver) = tokio::sync::oneshot::channel();
        let Some(core) = self.core() else {
            return receiver;
        };
        let (start, epoch) = {
            let mut state = self.state();
            if state.suspended > 0 || state.epoch != expected_epoch {
                return receiver;
            }
            state.shots.queue.push_back(Job {
                id: String::new(),
                auto: false,
                raw: Some(Raw {
                    text,
                    first,
                    second,
                    engine,
                    deadline,
                    preview,
                    reply,
                }),
            });
            let start = !state.shots.running;
            state.shots.running = true;
            (start, state.epoch)
        };
        self.wake_or_start(&core, start, epoch, Lane::Screenshot);
        receiver
    }

    fn wake(&self, lane: Lane) -> &Condvar {
        match lane {
            Lane::History => &self.history_wake,
            Lane::Screenshot => &self.screenshot_wake,
        }
    }

    fn wake_or_start(&self, core: &Arc<CoreInner>, start: bool, epoch: u64, lane: Lane) {
        if start {
            let worker = core.clone();
            let spawned = std::thread::Builder::new()
                .name("translate-session".into())
                .spawn(move || session(&worker, epoch, lane));
            if let Err(err) = spawned {
                log::warn!("translate session thread unavailable: {err}");
                let mut state = self.state();
                let worker = state.worker(lane);
                worker.running = false;
                worker.queue.clear();
                drop(state);
                self.finished.notify_waiters();
            }
        } else {
            self.wake(lane).notify_one();
        }
    }

    /// 文本记录入库（含去重命中）：自动模式开着、可翻译、不是刚写出的译文、自动队列没在暂停、
    /// 还没有当前内容的译文时排到队尾。
    pub(crate) async fn on_inserted(&self, item: &ClipboardItem, id: &str) {
        let Some(core) = self.core() else {
            return;
        };
        if core.extensions.resolve("translate").is_none() || core.offline() {
            return;
        }
        let settings = core.settings.snapshot().extensions.translate;
        if !settings.auto || !translatable(item) {
            return;
        }
        if settings.engine == TranslateEngineKind::Ai && !config::load(&core.paths).complete() {
            return;
        }
        {
            let state = self.state();
            if state.written.as_deref() == Some(item.content_hash.as_str()) {
                return;
            }
            if state
                .auto_paused_until
                .is_some_and(|until| Instant::now() < until)
            {
                return;
            }
        }
        let pool = core.db.pool().await;
        if !matches!(load(&pool, id, &item.content_hash).await, Ok(None)) {
            return;
        }
        self.enqueue(id.to_owned(), true);
    }

    /// 清队列、结束扩展进程、等会话线程收尾。扩展安装、卸载、启停和 core 关闭前调用：
    /// Windows 上运行中的 exe 换不掉。返回的 [`Paused`] 放开之前不接新任务，要拿到改完扩展目录。
    pub(crate) async fn stop(&self) -> Paused<'_> {
        let children = {
            let mut state = self.state();
            state.screenshot = None;
            state.epoch = state.epoch.wrapping_add(1);
            state.suspended += 1;
            state.history.queue.clear();
            state.shots.queue.clear();
            [state.history.child.clone(), state.shots.child.clone()]
        };
        for child in children.into_iter().flatten() {
            process::kill(&child);
        }
        self.screenshot_wake.notify_all();
        self.history_wake.notify_all();
        loop {
            let done = self.finished.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            let running = {
                let state = self.state();
                state.history.running || state.shots.running
            };
            if !running {
                break;
            }
            done.await;
        }
        Paused(self)
    }
}

/// [`TranslateService::stop`] 的暂停期；放开后排队的任务才会再起会话。
pub(crate) struct Paused<'a>(&'a TranslateService);

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.suspended = state.suspended.saturating_sub(1);
    }
}

fn session(core: &Arc<CoreInner>, epoch: u64, lane: Lane) {
    let mut helper: Option<Helper> = None;
    if matches!(lane, Lane::Screenshot) && core.translate.state().shots.queue.is_empty() {
        let ai = config::load(&core.paths);
        if !core.offline()
            && !ai.api_key.trim().is_empty()
            && engine(TranslateEngineKind::Ai, || ai).tokenhub_translation()
        {
            if let Some(exe) = core.extensions.resolve("translate") {
                helper = start_helper(core, epoch, &exe, lane, true).ok();
            }
        }
    }
    while let Some(mut job) = next_job(core, epoch, lane, &mut helper) {
        if let Some(raw) = job.raw.take() {
            if raw.reply.is_closed() {
                continue;
            }
            let outcome = run_raw(core, epoch, &raw, &mut helper);
            if let Some(outcome) = outcome {
                let _ = raw.reply.send(outcome);
            }
            continue;
        }
        let outcome = run(core, epoch, &job, &mut helper);
        let mut state = core.translate.state();
        state.active = None;
        let mut auto_failed = false;
        if let Some(TranslateOutcome::Failed { kind, message }) = outcome {
            // 只记类型：服务返回的说明里可能带着原文。
            log::warn!("translation of {} failed: {kind:?}", job.id);
            if state.epoch == epoch {
                state.failed.insert(job.id.clone(), (kind, message));
                if job.auto {
                    auto_failed = true;
                    state.auto_paused_until = Some(Instant::now() + AUTO_PAUSE);
                    state.history.queue.retain(|job| !job.auto);
                }
            }
        }
        drop(state);
        // 自动任务失败时队列里别的自动任务也被清掉了，列表整体刷新一次。
        core.events.emit(CoreEvent::TranslationChanged {
            id: (!auto_failed).then_some(job.id),
        });
    }
}

/// 取下一条任务；没有就等，等满 [`LINGER`] 还没有、或会话被 `stop` 叫停时收尾并返回 `None`。
fn next_job(core: &CoreInner, epoch: u64, lane: Lane, helper: &mut Option<Helper>) -> Option<Job> {
    let service = &core.translate;
    let mut state = service.state();
    let mut idle = false;
    loop {
        let stopped = state.epoch != epoch;
        if !stopped {
            if let Some(job) = state.worker(lane).queue.pop_front() {
                if matches!(lane, Lane::History) {
                    state.active = Some(job.id.clone());
                }
                return Some(job);
            }
        }
        if stopped || idle {
            // 在锁内收尾：之后排队的任务看到 running 为假会另起会话，`stop` 等到这里时进程已经退出。
            drop(helper.take());
            let worker = state.worker(lane);
            worker.child = None;
            worker.running = false;
            drop(state);
            service.finished.notify_waiters();
            return None;
        }
        let (next, timeout) = service
            .wake(lane)
            .wait_timeout(state, LINGER)
            .unwrap_or_else(|p| p.into_inner());
        state = next;
        idle = timeout.timed_out();
    }
}

/// 翻一条：取全文、组请求、等结果，成功就落库。`None` 表示这条不用再管：记录没了、
/// 不再可翻译，或扩展没了。
fn run(
    core: &Arc<CoreInner>,
    epoch: u64,
    job: &Job,
    helper: &mut Option<Helper>,
) -> Option<TranslateOutcome> {
    let failed = |message: String| TranslateOutcome::Failed {
        kind: TranslateFailure::Other,
        message,
    };
    let exe = core.extensions.resolve("translate")?;
    let pool = core.rt.block_on(core.db.pool());
    let item = core
        .rt
        .block_on(crate::db::items::find_item_by_id(&pool, &job.id))
        .ok()
        .flatten()
        .filter(translatable)?;
    let settings = core.settings.snapshot().extensions.translate;
    let (first, second) = languages(&settings, core.language());
    let engine = engine(settings.engine, || config::load(&core.paths));
    let timeout = timeout_for(&engine);
    let request = TranslateRequest::Translate {
        job_id: job.id.clone(),
        text: crate::clipboard::fragment_source(&item).to_owned(),
        first,
        second,
        auto: job.auto,
        engine,
    };
    // 进程起不来（被杀毒软件删了、系统不让运行）、超时、管道断开都走这里，按「其它」显示。
    let outcome = match send(core, epoch, &exe, helper, request, timeout, None) {
        Ok(TranslateResponse::Translate { outcome, .. }) => outcome,
        Ok(TranslateResponse::Progress { .. }) => failed("unexpected translation progress".into()),
        Err(err) => failed(err.to_string()),
    };
    if let TranslateOutcome::Done {
        text,
        source,
        target,
        provider,
    } = &outcome
    {
        // 请求可能等了很久，其间换存储位置或覆盖导入会关掉开头取的连接池。
        let pool = core.rt.block_on(core.db.pool());
        let saved = core.rt.block_on(save(
            &pool,
            &job.id,
            &item.content_hash,
            text,
            source.as_deref(),
            target,
            provider,
        ));
        if let Err(err) = saved {
            return Some(failed(err.to_string()));
        }
    }
    Some(outcome)
}

/// 按本次请求的设置选择翻译服务，防止中途切换配置把同一张截图发往另一个端点。
pub(super) fn engine(
    kind: TranslateEngineKind,
    load: impl FnOnce() -> super::TranslateAiConfig,
) -> TranslateEngine {
    let free = |service| TranslateEngine::Free { service };
    match kind {
        TranslateEngineKind::Free => free(None),
        TranslateEngineKind::Google => free(Some(FreeService::Google)),
        TranslateEngineKind::Microsoft => free(Some(FreeService::Microsoft)),
        TranslateEngineKind::Volc => free(Some(FreeService::Volc)),
        TranslateEngineKind::Transmart => free(Some(FreeService::Transmart)),
        TranslateEngineKind::Ai => {
            let ai = load();
            TranslateEngine::OpenAi {
                base_url: ai.base_url.trim().to_owned(),
                api_key: ai.api_key.trim().to_owned(),
                model: ai.model.trim().to_owned(),
                prompt: Some(ai.prompt).filter(|prompt| !prompt.trim().is_empty()),
            }
        }
    }
}

fn timeout_for(engine: &TranslateEngine) -> Duration {
    match engine {
        TranslateEngine::Free { .. } => FREE_TIMEOUT,
        TranslateEngine::OpenAi { .. } => AI_TIMEOUT,
    }
}

/// 翻一段不属于记录的文字。`None` 表示扩展没了，调用方的接收端随发送端一起得到错误。
fn run_raw(
    core: &Arc<CoreInner>,
    epoch: u64,
    raw: &Raw,
    helper: &mut Option<Helper>,
) -> Option<TranslateOutcome> {
    let exe = core.extensions.resolve("translate")?;
    if core.offline() {
        return None;
    }
    let mut engine = raw.engine.clone();
    let timeout = timeout_for(&engine);
    let stream = engine.tokenhub_translation();
    // 回放的帧不给出真实服务地址，即便误用了不支持自测的旧扩展也无法外发。
    #[cfg(test)]
    if std::env::var_os(protocol::HY_REPLAY_ENV).is_some() {
        if let TranslateEngine::OpenAi { base_url, .. } = &mut engine {
            base_url.clear();
        }
    }
    let (text, numbered) = if stream {
        (raw.text.clone(), None)
    } else {
        super::screenshot::numbered_input(&mut engine, &raw.text).map_or_else(
            || (raw.text.clone(), None),
            |(text, count)| (text, Some(count)),
        )
    };
    let request = TranslateRequest::Translate {
        job_id: if stream {
            STREAM_SCREENSHOT_JOB
        } else {
            SCREENSHOT_JOB
        }
        .to_owned(),
        text,
        first: raw.first.clone(),
        second: raw.second.clone(),
        auto: false,
        engine,
    };
    let timeout = raw.deadline.map_or(timeout, |end| {
        end.saturating_duration_since(Instant::now()).min(timeout)
    });
    if timeout.is_zero() {
        return Some(TranslateOutcome::Failed {
            kind: TranslateFailure::Network,
            message: io::Error::from(io::ErrorKind::TimedOut).to_string(),
        });
    }
    Some(
        match send(core, epoch, &exe, helper, request, timeout, Some(raw)) {
            Ok(TranslateResponse::Progress { .. }) => return None,
            Ok(TranslateResponse::Translate { mut outcome, .. }) => {
                if let (Some(count), TranslateOutcome::Done { text, .. }) = (numbered, &mut outcome)
                {
                    *text = super::screenshot::restore_order(text, count).unwrap_or_default();
                }
                outcome
            }
            Err(err) => TranslateOutcome::Failed {
                kind: TranslateFailure::Other,
                message: err.to_string(),
            },
        },
    )
}

/// 截图管道允许返回多帧，历史翻译仍使用一次请求一次响应。
fn start_helper(
    core: &CoreInner,
    epoch: u64,
    exe: &Path,
    lane: Lane,
    warm: bool,
) -> io::Result<Helper> {
    let host = match lane {
        Lane::History => Helper::start("translate", exe)?,
        Lane::Screenshot => {
            let args = warm.then(|| protocol::TOKENHUB_WARM_ARG.into());
            #[cfg(test)]
            let args = if std::env::var_os(protocol::HY_REPLAY_ENV).is_some() {
                Some(protocol::HY_REPLAY_ARG.into())
            } else {
                args
            };
            Helper::start_duplex("translate", exe, args.as_slice(), protocol::MAX_FRAME_BYTES)?
        }
    };
    let mut state = core.translate.state();
    if state.epoch != epoch {
        return Err(io::Error::other("translate session stopped"));
    }
    state.worker(lane).child = Some(host.child.clone());
    Ok(host)
}

/// 逐帧核对请求标识。超时、取消或协议错误后丢弃整个管道，防止迟到的译文串进下一张图。
async fn screenshot_reply(
    host: &mut Helper,
    request: TranslateRequest,
    raw: &Raw,
) -> io::Result<TranslateResponse> {
    let TranslateRequest::Translate { ref job_id, .. } = request;
    let expected = job_id.clone();
    host.sender()?
        .try_send(request)
        .map_err(|_| io::Error::other("translate helper unavailable"))?;
    loop {
        match host.next_event().await? {
            TranslateResponse::Progress {
                job_id,
                index,
                text,
                target,
            } if expected == STREAM_SCREENSHOT_JOB && job_id == expected => {
                if raw.reply.is_closed() {
                    return Err(io::Error::other("translation cancelled"));
                }
                if let Some(tx) = &raw.preview {
                    let _ = tx.try_send((index, text, target));
                }
            }
            frame @ TranslateResponse::Translate { .. } => {
                if matches!(&frame, TranslateResponse::Translate {job_id, ..} if *job_id == expected)
                {
                    return Ok(frame);
                }
                return Err(io::Error::other("translation job mismatch"));
            }
            _ => return Err(io::Error::other("unexpected translation event")),
        }
    }
}

/// 截图的所有预览和最终帧共享同一个超时。
fn send(
    core: &CoreInner,
    epoch: u64,
    exe: &Path,
    helper: &mut Option<Helper>,
    request: TranslateRequest,
    timeout: Duration,
    raw: Option<&Raw>,
) -> io::Result<TranslateResponse> {
    let lane = if raw.is_some() {
        Lane::Screenshot
    } else {
        Lane::History
    };
    if helper.is_none() {
        *helper = Some(start_helper(core, epoch, exe, lane, false)?);
    }
    let Some(host) = helper.as_mut() else {
        return Err(io::Error::other("translate helper unavailable"));
    };
    let result = if let Some(raw) = raw {
        core.rt.block_on(async {
            tokio::time::timeout(timeout, screenshot_reply(host, request, raw))
                .await
                .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        })
    } else {
        host.request(request, timeout)
    };
    if result.is_err() {
        process::kill(&host.child);
        *helper = None;
        core.translate.state().worker(lane).child = None;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{block_on, Fixture};

    #[test]
    fn screenshot_jobs_do_not_wait_behind_history_or_clear_its_active_id() {
        let fixture = Fixture::new();
        let core = fixture.start();
        let service = &core.0.translate;
        // 模拟两条会话都已启动。手动取任务，无需联网或启动第三方进程。
        let epoch = {
            let mut state = service.state();
            state.history.running = true;
            state.shots.running = true;
            state.active = Some("busy".into());
            state.epoch
        };
        service.enqueue("background".into(), true);
        let receiver = service.enqueue_raw(
            "foreground".into(),
            ("zh-Hans".into(), "en".into()),
            TranslateEngine::Free { service: None },
            None,
            epoch,
            None,
        );
        let job = next_job(&core.0, epoch, Lane::Screenshot, &mut None).unwrap();
        assert_eq!(job.raw.as_ref().unwrap().text, "foreground");
        assert!(service.pending("busy"));
        assert!(service.pending("background"));
        let history = next_job(&core.0, epoch, Lane::History, &mut None).unwrap();
        assert_eq!(history.id, "background");
        drop(job);
        assert!(block_on(receiver).is_err());
        {
            let mut state = service.state();
            state.history.running = false;
            state.shots.running = false;
            state.active = None;
        }
        block_on(core.shutdown()).unwrap();
    }
}
