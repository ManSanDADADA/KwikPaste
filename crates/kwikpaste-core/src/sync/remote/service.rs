//! 远程同步运行时：连服务器、读事件流、串行上传，以及偏好页看到的状态（REMOTE.md §4.7、§7）。
//!
//! 已加入同步组且开着远程同步时跑一个运行时：主循环先 `GET /v1/info`，再开事件流逐帧处理，
//! 断线按 5 秒到 1 分钟退避重连；上传另有一个任务串行执行，排队的帧合进下一个请求。
//! 设备令牌失效、服务器令牌不对、协议不兼容时停下，等设置变化或下次启动再试。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;

use super::client::{
    encode_frame, ApiError, Client, FrameReader, PairingAnswer, VersionRange, MAX_REQUEST_BYTES,
    PROTOCOL, STREAM_READ_TIMEOUT,
};
use super::crypto::{parse_hlc, random_key, unpack, DeviceInfo, GroupKeys, HlcClock};
use super::entries::{self, Incoming, MetaEntry, Outgoing};
use super::pairing::{self, JoinGrant};
use super::settings::{self as remote_settings, SettingsEntry};
use super::state::{self, RemoteFile, ServerConfig};
use super::{
    RemoteDeviceView, RemoteImages, RemotePairingCode, RemotePolicy, RemoteServer,
    RemoteServerView, RemoteStatus, RemoteSyncState,
};
use crate::db::models::{ClipboardItem, Platform};
use crate::error::{AppError, Result};
use crate::events::CoreEvent;
use crate::i18n::commands::{label, Key};
use crate::root::{Core, CoreInner};
use crate::settings::RemoteSync;
use crate::sync::engine::{self, ReceiveOptions};
use crate::sync::protocol::{from_hex, to_hex};
use crate::sync::{current_platform, effective_device_name, identity};

const BACKOFF_MIN: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const UPLOAD_QUEUE: usize = 256;
/// 历史上传每页的记录数。
const HISTORY_PAGE: usize = 50;
/// 补齐进度最多积攒一页或 250 毫秒，遇到 synced、断线或停止立即刷出。
const CHECKPOINT_INTERVAL: Duration = Duration::from_millis(250);
/// 远程同步的配对码位数（服务器生成，局域网是 6 位）。
const REMOTE_CODE_DIGITS: usize = 8;

/// 由 `Core` 持有。`remote.json` 随 core 读入；网络部分要宿主调用 [`Core::start_remote_sync`] 后才按设置启动。
pub(crate) struct RemoteService {
    dir: PathBuf,
    core: OnceLock<Weak<CoreInner>>,
    started: AtomicBool,
    inner: Mutex<Inner>,
    lifecycle: tokio::sync::Mutex<Option<Runtime>>,
}

struct Inner {
    file: Option<RemoteFile>,
    view: View,
    clock: HlcClock,
    /// 上次按设置启停时的远程同步设置，用来发现「同步全部历史」「同步设置」刚打开。
    applied: Option<RemoteSync>,
    run: Option<Arc<Run>>,
}

/// 偏好页要看的状态（不落盘）。服务器策略在运行时上（[`Run::policy`]）。
struct View {
    status: RemoteStatus,
    devices: Vec<RemoteDeviceView>,
    pairing: Option<Invitation>,
    image_quota_until: Option<DateTime<Utc>>,
    last_sync_at: Option<DateTime<Utc>>,
    history_upload: Option<(u64, u64)>,
    /// 本机被移出同步组：凭据已清掉，界面仍显示原来的服务器和「已不在同步组里」，直到退出或重新加入。
    revoked: Option<RemoteServerView>,
}

/// 服务端支持时，用邀请 ID 和事件对应；界面只看到配对码和过期时间。
struct Invitation {
    code: RemotePairingCode,
    id: Option<String>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            status: RemoteStatus::Connecting,
            devices: Vec::new(),
            pairing: None,
            image_quota_until: None,
            last_sync_at: None,
            history_upload: None,
            revoked: None,
        }
    }
}

/// 一次运行（已加入同步组、开着远程同步）共用的东西。
pub(super) struct Run {
    pub client: Client,
    pub keys: GroupKeys,
    pub device_id: String,
    pub uploads: mpsc::Sender<Upload>,
    /// 设置变了：主循环检查设备名与设置差异。
    nudge: Notify,
    /// 事件流连上了：正在退避的上传马上重试。
    connected: Notify,
    /// 服务器策略，第一次连上后才有；上传任务等它。
    policy: watch::Sender<Option<RemotePolicy>>,
    max_batch_frames: AtomicUsize,
    /// 申请响应和设备事件可能经不同连接乱序到达，等本次申请登记后再处理其失效通知。
    invitation: tokio::sync::Mutex<()>,
    /// 这次运行还没从头收过一遍设置：「同步设置」关着时、或旧版本不认识的设置项当时跳过了。
    settings_pass: AtomicBool,
}

impl Run {
    pub fn nudge(&self) {
        self.nudge.notify_one();
    }

    /// 已经连上过、服务器收元数据。
    pub fn accepts_meta(&self) -> bool {
        self.policy
            .borrow()
            .as_ref()
            .is_some_and(|policy| policy.history && policy.meta)
    }
}

/// 交给上传任务的活。
pub(super) enum Upload {
    Capture {
        item: Box<ClipboardItem>,
        hlc: String,
        at: Option<Instant>,
        skip: Vec<String>,
    },
    Frame(Outgoing),
    History,
}

struct Runtime {
    run: Arc<Run>,
    task: JoinHandle<()>,
    uploader: JoinHandle<()>,
}

/// 被丢弃时终止任务：主循环被终止时上传任务跟着停。
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 一次连接为什么结束。
enum End {
    Revoked,
    ServerToken,
    Incompatible(String),
    Retry {
        status: RemoteStatus,
        wait: Option<Duration>,
    },
}

/// 自部署扩大可接收范围要把之前跳过的历史再拉一次；仅发送范围变化只需重新排队上传。
#[derive(Debug, PartialEq, Eq)]
enum Reconfigure {
    Continue,
    Restart,
    Replay,
}

impl Reconfigure {
    fn for_change(old: &RemoteSync, next: &RemoteSync, self_host: bool) -> Self {
        if self_host
            && next.full_history
            && (!old.full_history
                || next.text && !old.text
                || next.image && (!old.image || next.max_image_mb > old.max_image_mb))
        {
            return Self::Replay;
        }
        if next.settings && !old.settings
            || self_host
                && (old.full_history != next.full_history
                    || next.full_history
                        && (old.only_favorites_or_grouped != next.only_favorites_or_grouped
                            || old.text != next.text
                            || old.image != next.image
                            || old.max_image_mb != next.max_image_mb
                            || old.image_quality != next.image_quality))
        {
            return Self::Restart;
        }
        Self::Continue
    }
}

impl RemoteService {
    pub(crate) fn new(dir: PathBuf) -> Self {
        let file = state::load(&dir);
        Self {
            dir,
            core: OnceLock::new(),
            started: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                file,
                view: View::default(),
                clock: HlcClock::default(),
                applied: None,
                run: None,
            }),
            lifecycle: tokio::sync::Mutex::new(None),
        }
    }

    /// `Core` 建好后登记自己。
    pub(crate) fn bind(&self, core: Weak<CoreInner>) {
        let _ = self.core.set(core);
    }

    pub(super) fn bound_core(&self) -> Option<Arc<CoreInner>> {
        if !self.started.load(Ordering::Acquire) {
            return None;
        }
        self.core.get()?.upgrade()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, core: &CoreInner) {
        core.events.emit(CoreEvent::RemoteSyncChanged);
    }

    fn update_view(&self, core: &CoreInner, update: impl FnOnce(&mut View)) {
        update(&mut self.lock().view);
        self.emit(core);
    }

    fn set_status(&self, core: &CoreInner, status: RemoteStatus) {
        self.update_view(core, |view| view.status = status);
    }

    /// 改 `remote.json` 并落盘（没有加入同步组时什么都不做）。
    fn update_file(&self, update: impl FnOnce(&mut RemoteFile)) {
        let mut inner = self.lock();
        let Some(file) = inner.file.as_mut() else {
            return;
        };
        update(file);
        if let Err(err) = state::save(&self.dir, file) {
            log::warn!("remote sync state save failed: {err:#}");
        }
    }

    pub(super) fn run(&self) -> Option<Arc<Run>> {
        self.lock().run.clone()
    }

    pub(super) fn tick(&self, device_id: &str) -> String {
        self.lock().clock.tick().wire(device_id)
    }

    /// 加入（或建立）同步组的时间。
    fn joined_at(&self) -> Option<DateTime<Utc>> {
        self.lock().file.as_ref().map(|file| file.joined_at)
    }

    /// 记录来源设备的名字：组里其他设备，含已经移出的。
    pub(crate) fn display_name(&self, device_id: &str) -> Option<String> {
        self.lock()
            .file
            .as_ref()?
            .device_names
            .get(device_id)
            .cloned()
    }

    /// 记下其他设备的名字，有变化才落盘；解不开设备信息时名字只是设备 id，不记。
    fn remember_names(&self, core: &CoreInner, devices: &[RemoteDeviceView]) {
        let mut inner = self.lock();
        let Some(file) = inner.file.as_mut() else {
            return;
        };
        let mut changed = false;
        for device in devices
            .iter()
            .filter(|device| !device.is_self && device.name != device.id)
        {
            if file.device_names.get(&device.id) != Some(&device.name) {
                file.device_names
                    .insert(device.id.clone(), device.name.clone());
                changed = true;
            }
        }
        if changed {
            if let Err(err) = state::save(&self.dir, file) {
                log::warn!("remote sync state save failed: {err:#}");
            }
            drop(inner);
            core.events.emit(CoreEvent::ClipboardReloaded);
        }
    }

    /// 本机的元数据改动要不要记下来同步：加入了自部署服务器的同步组（官方服务器不收元数据）、
    /// 开着「同步全部历史」。不看运行时：断网、刚启动还没连上时的改动也要留着，连上后再发。
    pub(super) fn tracks_meta(&self, core: &CoreInner) -> bool {
        self.meta_keys(core).is_some()
    }

    /// 记元数据改动要用的设备 id 与组密钥（条件见 [`Self::tracks_meta`]）。
    pub(super) fn meta_keys(&self, core: &CoreInner) -> Option<(String, GroupKeys)> {
        if !core.settings.snapshot().sync.remote.full_history {
            return None;
        }
        let inner = self.lock();
        let file = inner
            .file
            .as_ref()
            .filter(|file| matches!(file.server, ServerConfig::SelfHost { .. }))?;
        match GroupKeys::from_base64(&file.group_key) {
            Ok(keys) => Some((file.device_id.clone(), keys)),
            Err(err) => {
                log::warn!("remote sync group key is invalid: {err:#}");
                None
            }
        }
    }

    /// 宿主启用远程同步：之后按设置启停。
    pub(super) async fn start(&self, core: &Arc<CoreInner>) {
        self.started.store(true, Ordering::Release);
        self.apply(core).await;
    }

    /// 按当前设置启动、停止或更新运行时。「同步全部历史」刚打开时从头补齐一次：关着时元数据和
    /// 加入前的记录被跳过了。「同步设置」刚打开时重启运行时，启动时从头收一遍设置，游标不动。
    pub(super) async fn apply(&self, core: &Arc<CoreInner>) {
        let mut lifecycle = self.lifecycle.lock().await;
        if !self.started.load(Ordering::Acquire) {
            return;
        }
        let remote = core.settings.snapshot().sync.remote;
        let (configured, change, recheck) = {
            let mut inner = self.lock();
            let previous = inner.applied.replace(remote.clone());
            let self_host = inner
                .file
                .as_ref()
                .is_some_and(|f| matches!(f.server, ServerConfig::SelfHost { .. }));
            let change = previous.as_ref().map_or(Reconfigure::Continue, |old| {
                Reconfigure::for_change(old, &remote, self_host)
            });
            let recheck = inner
                .file
                .as_ref()
                .filter(|_| {
                    change == Reconfigure::Replay
                        && remote.image
                        && previous.as_ref().is_some_and(|old| {
                            !old.image
                                || !old.full_history
                                || remote.max_image_mb > old.max_image_mb
                        })
                })
                .map(|f| f.device_id.clone());
            (inner.file.is_some(), change, recheck)
        };

        let enabled = configured && remote.enabled && !core.offline();
        if let Some(runtime) = lifecycle.as_ref() {
            if enabled && change == Reconfigure::Continue && !runtime.task.is_finished() {
                runtime.run.nudge.notify_one();
                return;
            }
        }
        if let Some(runtime) = lifecycle.take() {
            self.stop_runtime(runtime).await;
        }
        if change == Reconfigure::Replay {
            self.reset_cursor();
        }
        if let Some(device) = recheck {
            if let Err(err) = crate::db::remote::recheck_legacy_images(
                &core.db.pool().await,
                &device,
                remote.only_favorites_or_grouped,
            )
            .await
            {
                log::warn!("remote sync could not verify legacy images: {err}");
            }
        }
        if !enabled {
            self.emit(core);
            return;
        }
        match self.start_runtime(core).await {
            Ok(runtime) => *lifecycle = runtime,
            Err(err) => {
                log::error!("remote sync start failed: {err:#}");
                let message = format!("{err:#}");
                self.set_status(core, RemoteStatus::Offline { message });
            }
        }
    }

    /// 先等旧任务完全退出，再归零；否则旧流最后一批进度可能覆盖新游标。
    fn reset_cursor(&self) {
        self.update_file(|file| {
            file.cursor = 0;
            file.caught_up = false;
        });
    }

    async fn start_runtime(&self, core: &Arc<CoreInner>) -> anyhow::Result<Option<Runtime>> {
        let device_id = self.device_id(core)?;
        let Some(file) = self.lock().file.clone() else {
            return Ok(None);
        };
        if file.device_id != device_id {
            log::warn!("remote sync credentials belong to another device identity, dropping them");
            self.forget(core, false).await?;
            return Ok(None);
        }

        let keys = GroupKeys::from_base64(&file.group_key)?;
        let client = Client::new(
            &file.server,
            Some(file.device_token.clone()),
            &core.info.version,
        )?;
        let pool = core.db.pool().await;
        if let Some((hlc, _)) = crate::db::remote::max_hlc(&pool)
            .await?
            .as_deref()
            .and_then(parse_hlc)
        {
            self.lock().clock.observe(hlc);
        }

        let (uploads, rx) = mpsc::channel(UPLOAD_QUEUE);
        let (policy, _) = watch::channel(None);
        let run = Arc::new(Run {
            client,
            keys,
            device_id,
            uploads,
            nudge: Notify::new(),
            connected: Notify::new(),
            policy,
            max_batch_frames: AtomicUsize::new(UPLOAD_QUEUE),
            invitation: tokio::sync::Mutex::new(()),
            settings_pass: AtomicBool::new(true),
        });
        {
            let mut inner = self.lock();
            inner.run = Some(run.clone());
            inner.view.status = RemoteStatus::Connecting;
        }
        self.emit(core);
        let uploader = tokio::spawn(upload_loop(Arc::downgrade(core), run.clone(), rx));
        let task = tokio::spawn(run_loop(
            Arc::downgrade(core),
            run.clone(),
            AbortOnDrop(uploader.abort_handle()),
        ));
        log::info!("remote sync started for group {}", file.group_id);
        Ok(Some(Runtime {
            run,
            task,
            uploader,
        }))
    }

    async fn stop_runtime(&self, runtime: Runtime) {
        {
            let mut inner = self.lock();
            if inner
                .run
                .as_ref()
                .is_some_and(|run| Arc::ptr_eq(run, &runtime.run))
            {
                inner.run = None;
            }
            inner.view.history_upload = None;
        }
        runtime.uploader.abort();
        runtime.task.abort();
        let _ = tokio::join!(runtime.task, runtime.uploader);
        log::info!("remote sync stopped");
    }

    /// core 关闭时停掉运行时；之后设置变化不再启动它。
    pub(super) async fn stop(&self) {
        self.started.store(false, Ordering::Release);
        if let Some(runtime) = self.lifecycle.lock().await.take() {
            self.stop_runtime(runtime).await;
        }
    }

    /// 本机的设备 id（局域网身份）。身份重新生成时局域网的配对关系一并作废。
    fn device_id(&self, core: &CoreInner) -> anyhow::Result<String> {
        let loaded = identity::load_or_create(&self.dir)?;
        if loaded.regenerated {
            core.sync.peers().forget_all();
        }
        Ok(loaded.identity.device_id().to_owned())
    }

    /// 清掉本机凭据与同步状态；`revoked` 时界面保留服务器并显示「已不在同步组里」。
    async fn forget(&self, core: &CoreInner, revoked: bool) -> Result<()> {
        let had_names = {
            let mut inner = self.lock();
            // 文件删不掉就保留当前组，用户能重试，也不会在重启后意外恢复已退出的组。
            if let Err(err) = state::remove(&self.dir) {
                log::warn!("{err:#}");
                inner.run = None;
                inner.view.status = storage_error(core);
                inner.view.pairing = None;
                drop(inner);
                self.emit(core);
                return Err(sync_error(core, Key::RemoteLocalStorageError));
            }
            let file = inner.file.take();
            inner.run = None;
            inner.view = View::default();
            if revoked {
                inner.view.revoked = file.as_ref().map(|file| file.server.view());
            }
            file.is_some_and(|file| !file.device_names.is_empty())
        };
        if had_names {
            core.events.emit(CoreEvent::ClipboardReloaded);
        }
        if let Err(err) = crate::db::remote::clear(&core.db.pool().await).await {
            log::warn!("remote sync state clear failed: {err}");
        }
        self.emit(core);
        Ok(())
    }

    pub(super) fn snapshot(&self, core: &CoreInner) -> RemoteSyncState {
        let enabled = core.settings.snapshot().sync.remote.enabled && !core.offline();
        let inner = self.lock();
        let view = &inner.view;
        let status = if view.revoked.is_some() {
            RemoteStatus::Revoked
        } else if inner.file.is_none() {
            RemoteStatus::NotConfigured
        } else if !enabled {
            RemoteStatus::Paused
        } else {
            view.status.clone()
        };
        let now = Utc::now();
        RemoteSyncState {
            server: inner
                .file
                .as_ref()
                .map(|file| file.server.view())
                .or_else(|| view.revoked.clone()),
            policy: inner
                .run
                .as_ref()
                .and_then(|run| run.policy.borrow().clone()),
            devices: view.devices.clone(),
            pairing: view
                .pairing
                .as_ref()
                .map(|invitation| invitation.code.clone())
                .filter(|pairing| pairing.expires_at > now),
            image_quota_until: view.image_quota_until.filter(|until| *until > now),
            last_sync_at: view.last_sync_at,
            history_upload: view
                .history_upload
                .filter(|_| status == RemoteStatus::Connected),
            status,
        }
    }

    /// 本机这次复制要不要发给同步组：运行中、设置允许这种内容、服务器收这种内容、图片额度没用完。
    pub(super) fn accepts(&self, core: &CoreInner, item: &ClipboardItem) -> bool {
        let remote = core.settings.snapshot().sync.remote;
        let inner = self.lock();
        let Some(run) = inner.run.as_ref().filter(|_| remote.enabled) else {
            return false;
        };
        let images = run
            .policy
            .borrow()
            .as_ref()
            .is_none_or(|policy| policy.images != RemoteImages::Off)
            && inner
                .view
                .image_quota_until
                .is_none_or(|until| until <= Utc::now());
        engine::in_scope(item, remote.only_favorites_or_grouped)
            && engine::is_syncable_types(item, remote.text, remote.image && images)
    }

    pub(super) fn capture(&self, item: &ClipboardItem, skip: Vec<String>) {
        self.queue_capture(item, skip, Some(Instant::now()));
    }

    /// 收藏或归组触发的补发不是刚复制的内容，其他设备只入库，不改其剪贴板。
    pub(super) fn share_selected(&self, item: &ClipboardItem, skip: Vec<String>) {
        self.queue_capture(item, skip, None);
    }

    fn queue_capture(&self, item: &ClipboardItem, skip: Vec<String>, at: Option<Instant>) {
        let Some(run) = self.run() else {
            return;
        };
        let hlc = self.tick(&run.device_id);
        let upload = Upload::Capture {
            item: Box::new(item.clone()),
            hlc,
            at,
            skip,
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = run.uploads.try_send(upload) {
            log::warn!("remote sync upload queue is full, dropping a record");
        }
    }

    /// 覆盖导入备份后：本机状态表已清空，游标归零从头补齐。
    pub(super) async fn after_import(&self) {
        let mut lifecycle = self.lifecycle.lock().await;
        if let Some(runtime) = lifecycle.take() {
            self.stop_runtime(runtime).await;
        }
        self.reset_cursor();
        drop(lifecycle);
        if let Some(core) = self.bound_core() {
            self.apply(&core).await;
        }
    }

    // ---- 偏好页的操作 ----

    pub(super) async fn check_server(
        &self,
        core: &CoreInner,
        server: RemoteServer,
    ) -> Result<(ServerConfig, Client, RemotePolicy)> {
        let config = match server {
            RemoteServer::Official => ServerConfig::Official,
            RemoteServer::SelfHost { url, token } => ServerConfig::SelfHost {
                url: super::client::normalize_url(&url)
                    .ok_or_else(|| sync_error(core, Key::RemoteInvalidUrl))?,
                token: token.trim().to_owned(),
            },
        };
        let client = Client::new(&config, None, &core.info.version)?;
        let info = client.info().await.map_err(|err| api_error(core, &err))?;
        if let Some(message) = incompatibility(core, &info.protocol) {
            return Err(AppError::Sync(message));
        }
        Ok((config, client, info.policy.into()))
    }

    pub(super) async fn create_group(
        &self,
        core: &Arc<CoreInner>,
        server: RemoteServer,
    ) -> Result<()> {
        self.ensure_not_configured(core)?;
        let (server, client, _) = self.check_server(core, server).await?;
        let device_id = self.device_id(core)?;
        let keys = GroupKeys::new(random_key());
        let name = effective_device_name(&core.settings.snapshot().sync.lan);
        let info = keys.seal_device(&device_id, &device_info(core, &name))?;
        let credentials = client
            .create_group(&device_id, &info)
            .await
            .map_err(|err| api_error(core, &err))?;
        let file = RemoteFile {
            server,
            group_id: credentials.group_id,
            device_id,
            device_token: credentials.device_token,
            group_key: keys.group_base64(),
            cursor: 0,
            caught_up: false,
            device_name: Some(name),
            joined_at: Utc::now(),
            device_names: BTreeMap::new(),
        };
        self.adopt(core, file).await
    }

    pub(super) async fn join_group(
        &self,
        core: &Arc<CoreInner>,
        server: RemoteServer,
        code: &str,
    ) -> Result<()> {
        self.ensure_not_configured(core)?;
        let code = crate::sync::pairing::normalize_code(code, REMOTE_CODE_DIGITS)
            .ok_or_else(|| sync_error(core, Key::RemoteInvalidCode))?;
        let (server, client, _) = self.check_server(core, server).await?;
        let device_id = self.device_id(core)?;

        let (joiner, message) = pairing::start_joiner(&code);
        let reply = client
            .join(&code, &device_id, &to_hex(&message))
            .await
            .map_err(|err| api_error(core, &err))?;
        let wrong_code = || sync_error(core, Key::SyncWrongCode);
        let spake = from_hex(&reply.spake).map_err(|_| sync_error(core, Key::RemoteServerError))?;
        let shared = joiner.finish(&spake).map_err(|_| wrong_code())?;
        let key = pairing::pairing_key(&shared, &reply.session);
        let grant =
            pairing::open_grant(&key, &reply.session, &reply.sealed).map_err(|_| wrong_code())?;
        let keys = GroupKeys::from_base64(&grant.group_key).map_err(|_| wrong_code())?;

        let name = effective_device_name(&core.settings.snapshot().sync.lan);
        let info = keys.seal_device(&device_id, &device_info(core, &name))?;
        let credentials = client
            .complete_join(&reply.session, &grant.join_secret, &info)
            .await
            .map_err(|err| api_error(core, &err))?;
        let file = RemoteFile {
            server,
            group_id: credentials.group_id,
            device_id,
            device_token: credentials.device_token,
            group_key: keys.group_base64(),
            cursor: 0,
            caught_up: false,
            device_name: Some(name),
            joined_at: Utc::now(),
            device_names: BTreeMap::new(),
        };
        self.adopt(core, file).await
    }

    fn ensure_not_configured(&self, core: &CoreInner) -> Result<()> {
        if self.lock().file.is_some() {
            return Err(sync_error(core, Key::RemoteAlreadyConfigured));
        }
        Ok(())
    }

    /// 建组或加入成功：保存凭据，清掉旧的同步状态，打开远程同步（设置变化随之启动运行时）。
    async fn adopt(&self, core: &Arc<CoreInner>, file: RemoteFile) -> Result<()> {
        let mut lifecycle = self.lifecycle.lock().await;
        self.ensure_not_configured(core)?;
        if let Some(runtime) = lifecycle.take() {
            self.stop_runtime(runtime).await;
        }
        crate::db::remote::clear(&core.db.pool().await).await?;
        state::save(&self.dir, &file)?;
        {
            let mut inner = self.lock();
            inner.file = Some(file);
            inner.view = View::default();
        }
        drop(lifecycle);
        self.emit(core);
        Core(core.clone())
            .update_settings(json!({ "sync": { "remote": { "enabled": true } } }))
            .await?;
        Ok(())
    }

    /// 成员接口的客户端：运行中用运行时的，否则按本机凭据新建。
    fn member(&self, core: &CoreInner) -> Result<(Client, String)> {
        if let Some(run) = self.run() {
            return Ok((run.client.clone(), run.device_id.clone()));
        }
        let Some(file) = self.lock().file.clone() else {
            return Err(sync_error(core, Key::RemoteNotConfigured));
        };
        let client = Client::new(&file.server, Some(file.device_token), &core.info.version)?;
        Ok((client, file.device_id))
    }

    pub(super) async fn request_code(&self, core: &CoreInner) -> Result<RemotePairingCode> {
        let run = self
            .run()
            .ok_or_else(|| sync_error(core, Key::RemoteUnreachable))?;
        let _request = run.invitation.lock().await;
        let reply = run
            .client
            .request_pairing()
            .await
            .map_err(|err| api_error(core, &err))?;
        let code = RemotePairingCode {
            code: reply.code,
            expires_at: reply.expires_at,
        };
        {
            let mut inner = self.lock();
            if inner
                .run
                .as_ref()
                .is_none_or(|active| !Arc::ptr_eq(active, &run))
            {
                return Err(sync_error(core, Key::RemoteUnreachable));
            }
            inner.view.pairing = Some(Invitation {
                code: code.clone(),
                id: reply.invitation_id,
            });
        }
        self.emit(core);
        self.expire_code_later(&code);
        Ok(code)
    }

    /// 配对码到期时从界面上撤掉（服务器那边同时作废），不用等下一次别的刷新。
    fn expire_code_later(&self, code: &RemotePairingCode) {
        let Some(owner) = self.bound_core() else {
            return;
        };
        let wait = (code.expires_at - Utc::now()).to_std().unwrap_or_default();
        let expiring = code.clone();
        let weak = Arc::downgrade(&owner);
        owner.rt.clone().spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(core) = weak.upgrade() else {
                return;
            };
            if core.remote.take_invitation(Some(&expiring)).is_some() {
                core.remote.emit(&core);
            }
        });
    }

    /// 在同一把锁里比较并撤下配对码，避免旧窗口或旧计时器撤下刚申请的新码。
    fn take_invitation(&self, expected: Option<&RemotePairingCode>) -> Option<Invitation> {
        let mut inner = self.lock();
        if expected.is_some_and(|code| inner.view.pairing.as_ref().is_none_or(|p| p.code != *code))
        {
            return None;
        }
        inner.view.pairing.take()
    }

    /// 作废配对码。本机先不再应答配对请求，通知服务器失败只记日志：码最多 5 分钟后自己过期。
    /// 离线模式下不联网，只停止应答。
    pub(super) async fn cancel_code(
        &self,
        core: &CoreInner,
        expected: Option<RemotePairingCode>,
    ) -> Result<()> {
        let Some(invitation) = self.take_invitation(expected.as_ref()) else {
            return Ok(());
        };
        self.emit(core);
        if core.offline() {
            return Ok(());
        }
        let (client, _) = self.member(core)?;
        if let Err(err) = client.cancel_pairing(invitation.id.as_deref()).await {
            log::warn!("remote sync pairing cancel failed: {err}");
        }
        Ok(())
    }

    pub(super) async fn remove_device(&self, core: &CoreInner, device_id: &str) -> Result<()> {
        let (client, self_id) = self.member(core)?;
        if device_id == self_id {
            return self.leave(core).await.map(|_| ());
        }
        client
            .remove_device(device_id)
            .await
            .map_err(|err| api_error(core, &err))?;
        self.update_view(core, |view| {
            view.devices.retain(|device| device.id != device_id)
        });
        Ok(())
    }

    /// 退出同步组：先停运行时，再请服务器移除本机，最后清掉本机状态。服务器移除不了（断网、
    /// 离线模式、服务器停了）本机也照样退出，否则服务器没了就永远退不出；返回服务器是否已不再登记本机，
    /// 没有时其他设备上会一直留着这台离线设备，要在那边移除。
    pub(super) async fn leave(&self, core: &CoreInner) -> Result<bool> {
        // 包括等待删除请求的全过程。设置变更不能在旧凭据尚存时重启任务。
        let mut lifecycle = self.lifecycle.lock().await;
        if let Some(runtime) = lifecycle.take() {
            self.stop_runtime(runtime).await;
        }
        let file = self.lock().file.clone();
        let removed = match file.filter(|_| !core.offline()) {
            None => false,
            Some(file) => {
                match Client::new(&file.server, Some(file.device_token), &core.info.version) {
                    Ok(client) => match client.remove_device(&file.device_id).await {
                        Ok(()) => true,
                        // 已经被移出或组已删除：服务器上本来就没有本机了。
                        Err(ApiError::Server { code, .. }) if code == "unauthorized" => true,
                        Err(err) => {
                            log::warn!("remote sync leave request failed: {err}");
                            false
                        }
                    },
                    Err(err) => {
                        log::warn!("remote sync leave request failed: {err:#}");
                        false
                    }
                }
            }
        };
        self.forget(core, false).await?;
        Ok(removed)
    }

    // ---- 运行时用 ----

    fn set_policy(&self, core: &CoreInner, run: &Run, policy: RemotePolicy) {
        run.policy.send_replace(Some(policy));
        self.emit(core);
    }

    /// 事件流从游标开始（补齐被打断时从断的地方接着补）。第一次补齐完成之前、不同步全部历史时只要设置；
    /// 之后要全部。
    fn stream_position(&self, history: bool) -> (u64, bool) {
        let inner = self.lock();
        inner.file.as_ref().map_or((0, history), |file| {
            (file.cursor, file.caught_up || history)
        })
    }

    /// 正在显示、还没过期的配对码。
    fn active_code(&self, invitation_id: Option<&str>) -> Option<String> {
        self.lock()
            .view
            .pairing
            .as_ref()
            .filter(|p| p.id.as_deref() == invitation_id && p.code.expires_at > Utc::now())
            .map(|p| p.code.code.clone())
    }

    fn device_platform(&self, device_id: &str) -> Platform {
        self.lock()
            .view
            .devices
            .iter()
            .find(|device| device.id == device_id)
            .map_or_else(current_platform, |device| device.platform)
    }

    /// 处理一批上传的结果（和发出的帧一一对应）：服务器收下的本机记录、元数据与设置改动不再待发；
    /// 图片额度用完时图片暂停到 `retryAt`，文本的额度不影响图片。
    async fn upload_results(
        &self,
        core: &CoreInner,
        frames: &[&Outgoing],
        results: &[super::client::UploadResult],
    ) {
        let pool = core.db.pool().await;
        let mut quota = None;
        for (frame, result) in frames.iter().zip(results) {
            match (result.status.as_str(), result.error.as_deref()) {
                ("rejected", Some("quota")) if frame.class == "image" => {
                    quota = result.retry_at.or(quota);
                }
                ("rejected", error) => log::info!(
                    "remote sync entry {} rejected: {}",
                    result.entry_id,
                    error.unwrap_or("unknown")
                ),
                _ if matches!(
                    frame.kind,
                    entries::ITEM | entries::META | remote_settings::KIND
                ) =>
                {
                    let confirmed =
                        crate::db::remote::confirm(&pool, &frame.entry_id, frame.kind, &frame.hlc)
                            .await;
                    if let Err(err) = confirmed {
                        log::warn!("remote sync state update failed: {err}");
                    }
                }
                _ => {}
            }
        }
        // 服务器不把本机上传的条目发回来：序号正好接着游标时直接推进，否则重连时会把它们整份再补一遍。
        // 中间隔着别的设备的条目就不动，那些还要从事件流收。
        let stored: Vec<u64> = results
            .iter()
            .filter(|result| result.status == "stored")
            .filter_map(|result| result.seq)
            .collect();
        if !stored.is_empty() {
            self.update_file(|file| {
                for seq in stored {
                    if file.caught_up && Some(seq) == file.cursor.checked_add(1) {
                        file.cursor = seq;
                    }
                }
            });
        }
        self.update_view(core, |view| {
            view.last_sync_at = Some(Utc::now());
            if quota.is_some() {
                view.image_quota_until = quota;
            }
        });
    }
}

fn sync_error(core: &CoreInner, key: Key) -> AppError {
    AppError::Sync(label(core.language(), key).to_owned())
}

fn storage_error(core: &CoreInner) -> RemoteStatus {
    RemoteStatus::Offline {
        message: label(core.language(), Key::RemoteLocalStorageError).to_owned(),
    }
}

fn device_info(core: &CoreInner, name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.to_owned(),
        platform: current_platform(),
        app_version: core.info.version.to_string(),
    }
}

/// 给用户看的错误：服务器错误码对应的根因，技术细节写日志。
fn api_error(core: &CoreInner, err: &ApiError) -> AppError {
    log::warn!("remote sync request failed: {err}");
    let key = match err {
        ApiError::Network(_) => Key::RemoteUnreachable,
        ApiError::Invalid(_) => Key::RemoteServerError,
        ApiError::Server { code, .. } => match code.as_str() {
            "serverToken" => Key::RemoteServerToken,
            "unauthorized" => Key::RemoteRevoked,
            "codeInvalid" => Key::RemoteCodeInvalid,
            "inviterOffline" => Key::RemoteInviterOffline,
            "pairingTimeout" => Key::RemotePairingTimeout,
            "groupFull" => Key::RemoteGroupFull,
            "rateLimited" | "quota" => Key::RemoteRateLimited,
            "incompatible" => Key::RemoteIncompatible,
            _ => Key::RemoteServerError,
        },
    };
    sync_error(core, key)
}

/// 协议版本没有交集时给用户看的原因：哪边旧按服务器报的范围判断。
fn incompatibility(core: &CoreInner, range: &VersionRange) -> Option<String> {
    if (range.min..=range.max).contains(&PROTOCOL) {
        return None;
    }
    let key = if range.max < PROTOCOL {
        Key::RemoteServerOutdated
    } else {
        Key::SyncSelfOutdated
    };
    Some(label(core.language(), key).to_owned())
}

/// 连接失败怎么办：令牌失效与版本不兼容停下，其余退避重试（`Retry-After` 优先）。
fn end_for(core: &CoreInner, err: &ApiError, backoff: Duration) -> End {
    log::warn!("remote sync connection failed: {err}");
    let offline = |key| RemoteStatus::Offline {
        message: label(core.language(), key).to_owned(),
    };
    match err {
        ApiError::Server { code, .. } if code == "unauthorized" => End::Revoked,
        ApiError::Server { code, .. } if code == "serverToken" => End::ServerToken,
        ApiError::Server { code, .. } if code == "incompatible" => {
            End::Incompatible(label(core.language(), Key::RemoteIncompatible).to_owned())
        }
        ApiError::Server {
            status,
            retry_after,
            ..
        } if status.as_u16() == 429 => {
            let wait = retry_after.unwrap_or(backoff);
            let now = Utc::now();
            let until = chrono::Duration::from_std(wait)
                .ok()
                .and_then(|wait| now.checked_add_signed(wait))
                .unwrap_or(now);
            End::Retry {
                status: RemoteStatus::RateLimited { until },
                wait: Some(wait),
            }
        }
        ApiError::Server { retry_after, .. } => End::Retry {
            status: offline(Key::RemoteServerError),
            wait: *retry_after,
        },
        ApiError::Invalid(_) => End::Retry {
            status: offline(Key::RemoteServerError),
            wait: None,
        },
        ApiError::Network(_) => End::Retry {
            status: offline(Key::RemoteUnreachable),
            wait: None,
        },
    }
}

fn disconnected(core: &CoreInner, reason: &str) -> End {
    log::info!("remote sync stream ended: {reason}");
    End::Retry {
        status: RemoteStatus::Offline {
            message: label(core.language(), Key::RemoteUnreachable).to_owned(),
        },
        wait: None,
    }
}

/// 主循环：连接、读事件流、按结果重连或停下。被终止时上传任务跟着停。
async fn run_loop(core: Weak<CoreInner>, run: Arc<Run>, uploader: AbortOnDrop) {
    let mut backoff = BACKOFF_MIN;
    loop {
        let Some(core) = core.upgrade() else {
            return;
        };
        core.remote.set_status(&core, RemoteStatus::Connecting);
        let wait = match session(&core, &run, &mut backoff).await {
            End::Revoked => {
                log::warn!("remote sync: this device was removed from the group");
                uploader.0.abort();
                if let Err(err) = core.remote.forget(&core, true).await {
                    log::warn!("remote sync local revocation cleanup failed: {err}");
                }
                core.events.emit(CoreEvent::RemoteSyncRevoked);
                return;
            }
            End::ServerToken => {
                stopped(&core, &run, RemoteStatus::ServerTokenInvalid);
                return;
            }
            End::Incompatible(message) => {
                stopped(&core, &run, RemoteStatus::Incompatible { message });
                return;
            }
            End::Retry { status, wait } => {
                core.remote.set_status(&core, status);
                let wait = wait.unwrap_or(backoff);
                backoff = (backoff * 2).min(BACKOFF_MAX);
                wait
            }
        };
        drop(core);
        tokio::time::sleep(wait).await;
    }
}

/// 停下不再重试：不再接收要上传的内容。
fn stopped(core: &CoreInner, run: &Arc<Run>, status: RemoteStatus) {
    {
        let mut inner = core.remote.lock();
        if inner
            .run
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, run))
        {
            inner.run = None;
        }
        inner.view.status = status;
        inner.view.history_upload = None;
    }
    core.remote.emit(core);
}

/// 一次连接：查服务器信息与策略、登记设备名、拉设备列表，然后读事件流直到断开。
async fn session(core: &Arc<CoreInner>, run: &Arc<Run>, backoff: &mut Duration) -> End {
    let info = match run.client.info().await {
        Ok(info) => info,
        Err(err) => return end_for(core, &err, *backoff),
    };
    if let Some(message) = incompatibility(core, &info.protocol) {
        return End::Incompatible(message);
    }
    run.max_batch_frames.store(
        info.policy
            .max_batch_frames
            .unwrap_or(UPLOAD_QUEUE)
            .clamp(1, UPLOAD_QUEUE),
        Ordering::Release,
    );
    let policy: RemotePolicy = info.policy.into();
    core.remote.set_policy(core, run, policy.clone());
    if let Err(err) = publish_name(core, run).await {
        return end_for(core, &err, *backoff);
    }
    if let Err(err) = refresh_devices(core, run).await {
        return end_for(core, &err, *backoff);
    }

    let remote = core.settings.snapshot().sync.remote;
    let (after, all) = core
        .remote
        .stream_position(history_active(&remote, &policy));
    // 首次只接收设置时，正式流本身就是从零开始的设置补齐。
    if (after != 0 || all)
        && settings_active(&remote, &policy)
        && run.settings_pass.load(Ordering::Acquire)
    {
        if let Some(end) =
            settings_pass(core, run, &policy, *backoff, info.capabilities.snapshot).await
        {
            return end;
        }
        run.settings_pass.store(false, Ordering::Release);
    }
    let mut response = match run.client.events(after, all, false).await {
        Ok(response) => response,
        Err(err) => return end_for(core, &err, *backoff),
    };
    core.remote.set_status(core, RemoteStatus::Connected);
    run.connected.notify_waiters();

    let mut reader = frame_reader(&policy);
    let mut progress = StreamProgress::new(core, after);
    loop {
        tokio::select! {
            end = read_chunk(core, &mut response, &mut reader) => {
                if let Some(end) = end {
                    return end;
                }
            }
            () = tokio::time::sleep_until((progress.checkpoint + CHECKPOINT_INTERVAL).into()), if progress.pending != 0 => {
                progress.flush();
                continue;
            }
            () = run.nudge.notified() => {
                settings_nudged(core, run, &policy).await;
                continue;
            }
        }
        loop {
            let frame = match reader.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(err) => return disconnected(core, &format!("{err:#}")),
            };
            if let Some(end) = handle_frame(core, run, &policy, frame, &mut progress).await {
                return end;
            }
            // 补齐有进展就不算连不上：服务器因为积压断开正在补齐的流时，下次马上接着补。
            if progress.progressed {
                *backoff = BACKOFF_MIN;
            }
        }
    }
}

/// 每次启动运行时先从头收一遍设置条目（`items=none`），游标不动：「同步设置」关着时、
/// 或旧版本不认识的设置项当时被跳过了，这里补上。支持快照的服务器不把这条短流登记为在线设备。
async fn settings_pass(
    core: &Arc<CoreInner>,
    run: &Arc<Run>,
    policy: &RemotePolicy,
    backoff: Duration,
    snapshot: bool,
) -> Option<End> {
    let mut response = match run.client.events(0, false, snapshot).await {
        Ok(response) => response,
        Err(err) => return Some(end_for(core, &err, backoff)),
    };
    let mut reader = frame_reader(policy);
    loop {
        if let Some(end) = read_chunk(core, &mut response, &mut reader).await {
            return Some(end);
        }
        loop {
            let (header, body) = match reader.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(err) => return Some(disconnected(core, &format!("{err:#}"))),
            };
            let Ok(header) = serde_json::from_slice::<EventHeader>(&header) else {
                continue;
            };
            match header.event.as_str() {
                "entry" => {
                    if let Err(err) = receive_entry(core, run, policy, &header, &body).await {
                        if let Some(end) = receive_error(core, &header, err) {
                            return Some(end);
                        }
                    }
                }
                "synced" => return None,
                "revoked" => return Some(End::Revoked),
                _ => {}
            }
        }
    }
}

fn frame_reader(policy: &RemotePolicy) -> FrameReader {
    let max_body = policy.max_entry_bytes.max(policy.image_max_bytes);
    FrameReader::new(usize::try_from(max_body).unwrap_or(usize::MAX))
}

/// 读事件流的下一块进 `reader`；流断了返回为什么断。
async fn read_chunk(
    core: &CoreInner,
    response: &mut reqwest::Response,
    reader: &mut FrameReader,
) -> Option<End> {
    match tokio::time::timeout(STREAM_READ_TIMEOUT, response.chunk()).await {
        Ok(Ok(Some(bytes))) => {
            reader.push(&bytes);
            None
        }
        Ok(Ok(None)) => Some(disconnected(core, "closed by the server")),
        Ok(Err(err)) => Some(disconnected(core, &err.to_string())),
        Err(_) => Some(disconnected(core, "read timed out")),
    }
}

/// 事件流的帧头；不同类型用到的字段不同，缺的取默认值。
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct EventHeader {
    #[serde(rename = "type")]
    event: String,
    seq: Option<u64>,
    entry_id: String,
    kind: String,
    hlc: String,
    from: String,
    live: bool,
    session: String,
    spake: String,
    invitation_id: Option<String>,
    invitation_status: Option<String>,
    device_id: Option<String>,
}

/// 补齐按页合并游标落盘和刷新。补齐帧不会写剪贴板，可在异常退出后幂等重放。
/// 转入实时阶段后立即保存，保证实时更新顺序；流被取消时由 Drop 刷出最后一批。
struct StreamProgress<'a> {
    core: &'a CoreInner,
    after: u64,
    checkpoint: Instant,
    pending: usize,
    reload: bool,
    progressed: bool,
    synced: bool,
}

impl<'a> StreamProgress<'a> {
    fn new(core: &'a CoreInner, after: u64) -> Self {
        Self {
            core,
            after,
            checkpoint: Instant::now(),
            pending: 0,
            reload: false,
            progressed: false,
            synced: false,
        }
    }

    /// 只在处理成功或明确忽略后推进。`synced` 带的最大序号在服务器重置后可能变小。
    fn advance(&mut self, seq: u64, synced: bool) {
        {
            let mut inner = self.core.remote.lock();
            let Some(file) = inner.file.as_mut() else {
                return;
            };
            if synced {
                file.cursor = seq;
                file.caught_up = true;
            } else {
                file.cursor = file.cursor.max(seq);
            }
            inner.view.last_sync_at = Some(Utc::now());
        }
        self.progressed = true;
        self.synced |= synced;
        self.pending += 1;
        if self.synced
            || self.pending >= HISTORY_PAGE
            || self.checkpoint.elapsed() >= CHECKPOINT_INTERVAL
        {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.pending != 0 {
            let remote = &self.core.remote;
            if let Some(file) = remote.lock().file.as_ref() {
                if let Err(err) = state::save(&remote.dir, file) {
                    log::warn!("remote sync checkpoint save failed: {err:#}");
                }
            }
            self.pending = 0;
            self.checkpoint = Instant::now();
            remote.emit(self.core);
        }
        if std::mem::take(&mut self.reload) {
            self.core.events.emit(CoreEvent::ClipboardReloaded);
        }
    }
}

impl Drop for StreamProgress<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// 本机入库和文件读写失败要从上一个成功的游标重试；无法识别的帧或只实时转发的条目不阻塞后续同步。
fn receive_error(core: &CoreInner, header: &EventHeader, err: anyhow::Error) -> Option<End> {
    let local_failure = err.is::<AppError>()
        || err.is::<sqlx::Error>()
        || err.is::<std::io::Error>()
        || err.is::<tokio::task::JoinError>();
    if local_failure && header.seq.is_some() {
        log::warn!("remote sync will retry entry {}: {err:#}", header.entry_id);
        return Some(End::Retry {
            status: storage_error(core),
            wait: None,
        });
    }
    log::warn!("remote sync skips entry {}: {err:#}", header.entry_id);
    None
}

async fn handle_frame(
    core: &Arc<CoreInner>,
    run: &Arc<Run>,
    policy: &RemotePolicy,
    (header, body): (Vec<u8>, Vec<u8>),
    progress: &mut StreamProgress<'_>,
) -> Option<End> {
    let header: EventHeader = match serde_json::from_slice(&header) {
        Ok(header) => header,
        Err(err) => {
            log::debug!("remote sync skips an unreadable frame: {err}");
            return None;
        }
    };
    match header.event.as_str() {
        "entry" => {
            if !progress.progressed && header.seq.is_some_and(|seq| seq <= progress.after) {
                // 服务端已重置，旧游标大于当前最大序号。即使首条失败，重连也不能沿用旧游标。
                core.remote.update_file(|file| file.cursor = 0);
            }
            // 在数据库提交与返回之间被取消时，也要让已有列表重新读取。
            let reload = progress.reload;
            progress.reload |= matches!(header.kind.as_str(), entries::ITEM | entries::META);
            match receive_entry(core, run, policy, &header, &body).await {
                Ok(changed) => progress.reload = reload || changed,
                Err(err) => {
                    if let Some(end) = receive_error(core, &header, err) {
                        return Some(end);
                    }
                    progress.reload = reload;
                }
            }
            // 补齐按序号从小到大发，实时条目要等 `synced` 之后才来：带序号的条目处理完就推进游标，
            // 补齐被打断（睡眠、断网、退出）时从这里接着补。
            match header.seq {
                Some(seq) => progress.advance(seq, false),
                None => {
                    progress.flush();
                    if header.live {
                        core.remote
                            .update_view(core, |view| view.last_sync_at = Some(Utc::now()));
                    }
                }
            }
        }
        "synced" => {
            progress.advance(header.seq.unwrap_or_default(), true);
            if settings_active(&core.settings.snapshot().sync.remote, policy) {
                run.settings_pass.store(false, Ordering::Release);
            }
            after_catch_up(core, run, policy).await;
        }
        "pairRequest" => answer_pairing(core, run, &header).await,
        "devices" => {
            if let Err(err) = refresh_devices(core, run).await {
                log::warn!("remote sync device refresh failed: {err}");
            }
            if header.invitation_id.is_some() {
                let _request = run.invitation.lock().await;
                finish_invitation(core, &header);
            }
        }
        "revoked" => return Some(End::Revoked),
        _ => {}
    }
    None
}

fn history_active(remote: &RemoteSync, policy: &RemotePolicy) -> bool {
    remote.full_history && policy.history
}

fn meta_active(remote: &RemoteSync, policy: &RemotePolicy) -> bool {
    remote.full_history && policy.history && policy.meta
}

fn settings_active(remote: &RemoteSync, policy: &RemotePolicy) -> bool {
    remote.settings && policy.settings
}

/// 收到的记录按远程同步的设置入库：图片上限是服务器的上限与（自选档时）用户设的上限。
fn receive_options(remote: &RemoteSync, policy: &RemotePolicy) -> ReceiveOptions {
    let max_image_bytes = if policy.image_compress.is_some() {
        policy.image_max_bytes
    } else {
        policy.image_max_bytes.min(remote.max_image_bytes())
    };
    ReceiveOptions {
        text: remote.text,
        image: remote.image && policy.images != RemoteImages::Off,
        write_clipboard: remote.write_clipboard,
        max_image_bytes,
        allow_jpeg: false,
        allow_webp: true,
        captured_at: None,
        remote_key: None,
    }
}

/// 解开一个条目并按类型处理；返回本机记录是否有变化（列表要刷新）。
async fn receive_entry(
    core: &Arc<CoreInner>,
    run: &Arc<Run>,
    policy: &RemotePolicy,
    header: &EventHeader,
    body: &[u8],
) -> anyhow::Result<bool> {
    let plain = run
        .keys
        .open_entry(&header.entry_id, &header.kind, &header.hlc, body)?;
    if let Some((hlc, _)) = parse_hlc(&header.hlc) {
        core.remote.lock().clock.observe(hlc);
    }
    let remote = core.settings.snapshot().sync.remote;
    match header.kind.as_str() {
        entries::ITEM => {
            if header.from == run.device_id {
                if policy.history {
                    let pool = core.db.pool().await;
                    entries::note_own_item(&pool, &run.keys, &plain, &header.hlc).await?;
                }
                return Ok(false);
            }
            let history = history_active(&remote, policy);
            let incoming = Incoming {
                hlc: &header.hlc,
                from: &header.from,
                live: header.live,
                since: if history {
                    None
                } else {
                    core.remote.joined_at()
                },
            };
            entries::receive_item(
                core,
                &run.keys,
                core.sync.echo(),
                &incoming,
                &plain,
                receive_options(&remote, policy),
                core.remote.device_platform(&header.from),
                policy.history,
                meta_active(&remote, policy),
            )
            .await
        }
        entries::META if meta_active(&remote, policy) => {
            let (json, _) = unpack(&plain)?;
            let entry: MetaEntry = serde_json::from_slice(json).context("invalid meta entry")?;
            entries::apply_meta(core, &run.keys, &header.hlc, entry).await
        }
        remote_settings::KIND if settings_active(&remote, policy) => {
            let (json, _) = unpack(&plain)?;
            let entry: SettingsEntry =
                serde_json::from_slice(json).context("invalid settings entry")?;
            remote_settings::apply_incoming(core, &header.entry_id, &header.hlc, entry).await?;
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// 补齐结束：上传设置差异（新加入的设备这时已经采用了组里的值）；同步全部历史时重发待发的元数据改动，
/// 并上传服务器还没收下的记录（第一次是整个历史，之后是断网、退出时没发出去的）。
async fn after_catch_up(core: &Arc<CoreInner>, run: &Arc<Run>, policy: &RemotePolicy) {
    let remote = core.settings.snapshot().sync.remote;
    if settings_active(&remote, policy) {
        if let Err(err) = upload_settings(core, run).await {
            log::warn!("remote sync settings upload failed: {err:#}");
        }
    }
    if history_active(&remote, policy) {
        let _ = run.uploads.send(Upload::History).await;
    }
}

/// 设置变了：登记新的设备名；补齐过之后上传变了的设置叶子。
async fn settings_nudged(core: &Arc<CoreInner>, run: &Arc<Run>, policy: &RemotePolicy) {
    if let Err(err) = publish_name(core, run).await {
        log::warn!("remote sync device name update failed: {err}");
    }
    let caught_up = core
        .remote
        .lock()
        .file
        .as_ref()
        .is_some_and(|file| file.caught_up);
    if caught_up && settings_active(&core.settings.snapshot().sync.remote, policy) {
        if let Err(err) = upload_settings(core, run).await {
            log::warn!("remote sync settings upload failed: {err:#}");
        }
    }
}

/// 上传和上次同步的值不同的设置叶子（含发出后服务器还没收下的）。
async fn upload_settings(core: &Arc<CoreInner>, run: &Arc<Run>) -> anyhow::Result<()> {
    let pool = core.db.pool().await;
    let settings = core.settings.snapshot();
    for (entry_id, entry) in remote_settings::changed_leaves(&pool, &run.keys, &settings).await? {
        let hlc = core.remote.tick(&run.device_id);
        remote_settings::record(
            &pool,
            &entry_id,
            &entry.path,
            &entry.value,
            &hlc,
            crate::db::remote::PENDING,
        )
        .await?;
        let plain = super::crypto::pack(&serde_json::to_vec(&entry)?, &[])?;
        let body = run
            .keys
            .seal_entry(&entry_id, remote_settings::KIND, &hlc, &plain)?;
        let frame = Outgoing {
            entry_id,
            item_key: None,
            kind: remote_settings::KIND,
            class: "none",
            hlc,
            live_since: Some(Instant::now()),
            skip: Vec::new(),
            body,
        };
        run.uploads
            .send(Upload::Frame(frame))
            .await
            .map_err(|_| anyhow!("upload task stopped"))?;
    }
    Ok(())
}

/// 设备名和服务器上登记的不同时更新。
async fn publish_name(core: &CoreInner, run: &Run) -> std::result::Result<(), ApiError> {
    let name = effective_device_name(&core.settings.snapshot().sync.lan);
    let published = core
        .remote
        .lock()
        .file
        .as_ref()
        .and_then(|file| file.device_name.clone());
    if published.as_deref() == Some(name.as_str()) {
        return Ok(());
    }
    let info = run
        .keys
        .seal_device(&run.device_id, &device_info(core, &name))
        .map_err(|err| ApiError::Invalid(format!("{err:#}")))?;
    run.client.update_self(&info).await?;
    core.remote
        .update_file(|file| file.device_name = Some(name));
    Ok(())
}

/// 重新拉设备列表。只有旧服务器没有邀请标识时才用新增设备推断配对成功。
async fn refresh_devices(core: &CoreInner, run: &Run) -> std::result::Result<(), ApiError> {
    let rows = run.client.devices().await?;
    let mut devices: Vec<RemoteDeviceView> = rows
        .into_iter()
        .map(|row| {
            let info = run.keys.open_device(&row.device_id, &row.info).ok();
            let is_self = row.device_id == run.device_id;
            RemoteDeviceView {
                name: info
                    .as_ref()
                    .map_or_else(|| row.device_id.clone(), |info| info.name.clone()),
                platform: info.map_or_else(current_platform, |info| info.platform),
                online: row.online || is_self,
                last_seen_at: row
                    .last_seen_at
                    .and_then(|time| DateTime::parse_from_rfc3339(&time).ok())
                    .map(|time| time.with_timezone(&Utc)),
                is_self,
                id: row.device_id,
            }
        })
        .collect();
    devices.sort_by(|a, b| b.is_self.cmp(&a.is_self).then_with(|| a.name.cmp(&b.name)));
    core.remote.remember_names(core, &devices);
    let mut legacy_joined = None;
    core.remote.update_view(core, |view| {
        if !view.devices.is_empty()
            && view
                .pairing
                .as_ref()
                .is_some_and(|invitation| invitation.id.is_none())
        {
            if let Some(joined) = devices
                .iter()
                .find(|device| !view.devices.iter().any(|known| known.id == device.id))
            {
                view.pairing = None;
                legacy_joined = Some(joined.id.clone());
            }
        }
        view.devices = devices;
    });
    if let Some(id) = legacy_joined {
        core.events.emit(CoreEvent::RemotePairingEnded {
            device_id: Some(id),
        });
    }
    Ok(())
}

/// 同 ID 的设备重新配对不会新增设备行，按服务器返回的邀请标识确认结果，忽略迟到或他人的邀请通知。
fn finish_invitation(core: &CoreInner, header: &EventHeader) {
    let Some(id) = header.invitation_id.as_ref() else {
        return;
    };
    let device_id = match header.invitation_status.as_deref() {
        Some("consumed") if header.device_id.is_some() => header.device_id.clone(),
        Some("replaced") => None,
        _ => return,
    };
    {
        let mut inner = core.remote.lock();
        if inner.view.pairing.as_ref().and_then(|p| p.id.as_ref()) != Some(id) {
            return;
        }
        inner.view.pairing = None;
    }
    core.remote.emit(core);
    core.events
        .emit(CoreEvent::RemotePairingEnded { device_id });
}

/// 有设备用本机申请的配对码加入：本机正显示一个有效的码时自动应答（REMOTE.md §4.4）。
/// 本机不知道码对不对，码不对时加入方解不开密封的内容。
async fn answer_pairing(core: &CoreInner, run: &Run, header: &EventHeader) {
    let Some(code) = core.remote.active_code(header.invitation_id.as_deref()) else {
        log::info!("remote sync ignores a pairing request without an active code");
        return;
    };
    let answered = async {
        let joiner_message = from_hex(&header.spake)?;
        let (member, message) = pairing::start_member(&code);
        let shared = member
            .finish(&joiner_message)
            .map_err(|err| anyhow!("spake2 failed: {err}"))?;
        let key = pairing::pairing_key(&shared, &header.session);
        let secret = random_key();
        let grant = JoinGrant {
            group_key: run.keys.group_base64(),
            join_secret: to_hex(&secret),
        };
        let answer = PairingAnswer {
            spake: to_hex(&message),
            sealed: pairing::seal_grant(&key, &header.session, &grant)?,
            join_proof: pairing::join_proof(&secret),
        };
        run.client
            .answer_pairing(&header.session, &answer)
            .await
            .map_err(|err| anyhow!("{err}"))
    }
    .await;
    if let Err(err) = answered {
        log::warn!("remote sync pairing answer failed: {err:#}");
    }
}

/// 上传任务：串行准备、发送，历史页之间给排队的实时内容优先权。先处理开始时已入队的任务，
/// 后来的任务留到下一轮，持续复制也不会让历史上传饿死。
async fn upload_loop(core: Weak<CoreInner>, run: Arc<Run>, mut rx: mpsc::Receiver<Upload>) {
    let mut policy_rx = run.policy.subscribe();
    if policy_rx.wait_for(Option::is_some).await.is_err() {
        return;
    }
    let mut history: Option<HistoryUpload> = None;
    loop {
        let first = if history.is_none() {
            let Some(job) = rx.recv().await else {
                return;
            };
            Some(job)
        } else {
            None
        };
        let Some(core) = core.upgrade() else {
            return;
        };
        let Some(policy) = run.policy.borrow().clone() else {
            return;
        };

        let mut batch = Batch::default();
        let waiting = rx.len();
        let queued = std::iter::from_fn(|| rx.try_recv().ok()).take(waiting);
        for job in first.into_iter().chain(queued) {
            let frame = match job {
                Upload::Frame(frame) => frame,
                Upload::Capture {
                    item,
                    hlc,
                    at,
                    skip,
                } => {
                    if !core.remote.accepts(&core, &item) {
                        continue;
                    }
                    match entries::item_frame(
                        &core,
                        &run.keys,
                        &policy,
                        &item,
                        hlc,
                        at,
                        skip,
                        policy.history,
                    )
                    .await
                    {
                        Ok(Some(frame)) => frame,
                        Ok(None) => continue,
                        Err(err) => {
                            log::warn!("remote sync skips a record: {err:#}");
                            continue;
                        }
                    }
                }
                Upload::History => {
                    let meta = meta_active(&core.settings.snapshot().sync.remote, &policy);
                    if meta {
                        let pool = core.db.pool().await;
                        match entries::pending_meta(&pool, &run.keys).await {
                            Ok(pending) => {
                                for frame in pending {
                                    if !batch.push(&core, &run, frame).await {
                                        return;
                                    }
                                }
                            }
                            Err(err) => log::warn!("remote sync pending metadata skipped: {err:#}"),
                        }
                    }
                    if history.is_none() {
                        match HistoryUpload::start(&core, meta).await {
                            Ok(upload) => history = Some(upload),
                            Err(err) => {
                                log::warn!("remote sync history upload failed to start: {err:#}")
                            }
                        }
                    }
                    continue;
                }
            };
            if !batch.push(&core, &run, frame).await {
                return;
            }
        }
        if !batch.flush(&core, &run).await {
            return;
        }
        if let Some(upload) = history.as_mut() {
            match upload.next_page(&core, &run, &policy).await {
                Ok(false) => {}
                Ok(true) => history = None,
                Err(err) => {
                    log::warn!("remote sync history upload stopped: {err:#}");
                    core.remote
                        .update_view(&core, |view| view.history_upload = None);
                    history = None;
                }
            }
        }
    }
}

/// 只保留一个请求的密文。自部署允许超过请求目标大小的单张图片，单独发完再处理下一条。
#[derive(Default)]
struct Batch {
    frames: Vec<Outgoing>,
    bytes: usize,
}

impl Batch {
    async fn push(&mut self, core: &CoreInner, run: &Run, frame: Outgoing) -> bool {
        // 两个长度字段共 8 字节。重试时 live 可能从 true 变成 false，多预留 1 字节。
        let size = frame.body.len() + frame.header().len() + 9;
        if self.bytes + size > MAX_REQUEST_BYTES && !self.flush(core, run).await {
            return false;
        }
        self.bytes += size;
        self.frames.push(frame);
        if self.bytes >= MAX_REQUEST_BYTES
            || self.frames.len() >= run.max_batch_frames.load(Ordering::Acquire)
        {
            return self.flush(core, run).await;
        }
        true
    }

    async fn flush(&mut self, core: &CoreInner, run: &Run) -> bool {
        let keep_running = post(core, run, &self.frames).await;
        self.frames.clear();
        self.bytes = 0;
        keep_running
    }
}

/// 每次重试都按最新的设置和数据库记录核对同步范围。读库失败时整批等待，不确认尚未发出的帧。
async fn prepare_batch<'a>(
    core: &CoreInner,
    batch: &'a [Outgoing],
) -> anyhow::Result<(Vec<u8>, Vec<&'a Outgoing>)> {
    let mut body = Vec::new();
    let mut sent = Vec::new();
    for frame in batch {
        if !entries::allow_send(core, frame).await? {
            continue;
        }
        match encode_frame(&mut body, &frame.header(), &frame.body) {
            Ok(()) => sent.push(frame),
            Err(err) => log::warn!("remote sync skips an entry: {err:#}"),
        }
    }
    Ok((body, sent))
}

/// 临时出错时退避重试，请求本身不合法时丢掉这批。凭据或版本错误时停止上传。
async fn post(core: &CoreInner, run: &Run, mut remaining: &[Outgoing]) -> bool {
    let mut backoff = BACKOFF_MIN;
    while !remaining.is_empty() {
        // 重连可能改变服务端限额，按每次尝试时的最新上限切分。
        let limit = run.max_batch_frames.load(Ordering::Acquire);
        let (batch, rest) = remaining.split_at(remaining.len().min(limit));
        let (body, sent) = match prepare_batch(core, batch).await {
            Ok(prepared) => prepared,
            Err(err) => {
                log::warn!("remote sync will retry checking upload eligibility: {err:#}");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(BACKOFF_MAX);
                continue;
            }
        };
        if sent.is_empty() {
            remaining = rest;
            continue;
        }
        log::debug!("remote sync uploads {} entries", sent.len());
        let err = match run.client.upload(body, sent.len()).await {
            Ok(results) => {
                core.remote.upload_results(core, &sent, &results).await;
                remaining = rest;
                backoff = BACKOFF_MIN;
                continue;
            }
            Err(err) => err,
        };
        log::warn!("remote sync upload failed: {err}");
        let wait = match &err {
            ApiError::Server { code, .. }
                if matches!(
                    code.as_str(),
                    "unauthorized" | "serverToken" | "incompatible"
                ) =>
            {
                return false;
            }
            ApiError::Server {
                status,
                retry_after,
                ..
            } if status.as_u16() == 429 || status.is_server_error() => {
                retry_after.unwrap_or(backoff)
            }
            ApiError::Server { .. } => {
                remaining = rest;
                continue;
            }
            ApiError::Network(_) | ApiError::Invalid(_) => backoff,
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => backoff = (backoff * 2).min(BACKOFF_MAX),
            () = run.connected.notified() => backoff = BACKOFF_MIN,
        }
    }
    true
}

/// 同步全部历史时上传服务器还没收下的记录，按页进行。
struct HistoryUpload {
    ids: Vec<String>,
    next: usize,
}

impl HistoryUpload {
    async fn start(core: &CoreInner, meta: bool) -> anyhow::Result<Self> {
        let remote = core.settings.snapshot().sync.remote;
        let pool = core.db.pool().await;
        let ids = crate::db::remote::history_item_ids(
            &pool,
            remote.text,
            remote.image,
            meta,
            remote.only_favorites_or_grouped,
        )
        .await?;
        if !ids.is_empty() {
            core.remote.update_view(core, |view| {
                view.history_upload = Some((0, ids.len() as u64));
            });
        }
        Ok(Self { ids, next: 0 })
    }

    /// 准备并上传下一页（最多 [`HISTORY_PAGE`] 条、约一个请求的体积，页与页之间排队的实时内容先发）；
    /// 返回是否结束（传完，或「同步全部历史」已经关掉）。
    async fn next_page(
        &mut self,
        core: &Arc<CoreInner>,
        run: &Run,
        policy: &RemotePolicy,
    ) -> anyhow::Result<bool> {
        let remote = core.settings.snapshot().sync.remote;
        if !history_active(&remote, policy) {
            core.remote
                .update_view(core, |view| view.history_upload = None);
            return Ok(true);
        }
        let meta = meta_active(&remote, policy);
        let pool = core.db.pool().await;
        let page_end = (self.next + HISTORY_PAGE).min(self.ids.len());
        let mut batch = Batch::default();
        let mut bytes = 0;
        while self.next < page_end && bytes < MAX_REQUEST_BYTES {
            let id = &self.ids[self.next];
            self.next += 1;
            let Some(item) = crate::db::items::find_item_by_id(&pool, id).await? else {
                continue;
            };
            if !engine::is_syncable_types(&item, remote.text, remote.image)
                || !engine::in_scope(&item, remote.only_favorites_or_grouped)
            {
                continue;
            }
            let tick = || core.remote.tick(&run.device_id);
            match entries::history_frames(core, &run.keys, policy, &item, meta, tick).await {
                Ok(item_frames) => {
                    for frame in item_frames {
                        bytes += frame.body.len();
                        if !batch.push(core, run, frame).await {
                            return Err(anyhow!("upload stopped"));
                        }
                    }
                }
                Err(err) => log::warn!("remote sync skips a history record: {err:#}"),
            }
        }
        if !batch.flush(core, run).await {
            return Err(anyhow!("upload stopped"));
        }

        let total = self.ids.len() as u64;
        let done = self.next == self.ids.len();
        let next = self.next as u64;
        core.remote.update_view(core, |view| {
            view.history_upload = (!done).then_some((next, total));
        });
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{block_on, Fixture};

    /// 已配置但没有启动网络任务的同步组，所有状态都在临时目录中。
    fn configured() -> (Fixture, Core) {
        let fixture = Fixture::new();
        fixture.write_settings(r#"{"sync":{"remote":{"enabled":true,"fullHistory":true}}}"#);
        let file = RemoteFile {
            server: ServerConfig::SelfHost {
                url: "http://127.0.0.1:9".into(),
                token: "test".into(),
            },
            device_id: "me".into(),
            device_token: "test-token".into(),
            group_id: "test-group".into(),
            group_key: GroupKeys::new([7; 32]).group_base64(),
            cursor: 0,
            caught_up: false,
            device_name: None,
            joined_at: Utc::now(),
            device_names: BTreeMap::new(),
        };
        state::save(&fixture.paths.sync_dir(), &file).unwrap();
        let core = fixture.start();
        fixture.take_events();
        (fixture, core)
    }

    #[test]
    fn expanding_history_replays_skipped_content_without_resetting_official_sync() {
        let base = RemoteSync {
            full_history: true,
            max_image_mb: 1,
            ..Default::default()
        };
        let change = |next: RemoteSync| Reconfigure::for_change(&base, &next, true);
        let raised = RemoteSync {
            max_image_mb: 20,
            ..base.clone()
        };
        assert_eq!(
            Reconfigure::for_change(&base, &raised, false),
            Reconfigure::Continue
        );
        assert_eq!(change(raised), Reconfigure::Replay);
        for restricted in [
            RemoteSync {
                image: false,
                ..base.clone()
            },
            RemoteSync {
                text: false,
                ..base.clone()
            },
            RemoteSync {
                full_history: false,
                ..base.clone()
            },
        ] {
            assert_eq!(
                Reconfigure::for_change(&restricted, &base, true),
                Reconfigure::Replay
            );
            assert_eq!(change(restricted), Reconfigure::Restart);
        }
        assert_eq!(
            change(RemoteSync {
                only_favorites_or_grouped: true,
                ..base.clone()
            }),
            Reconfigure::Restart
        );
    }

    #[test]
    fn catch_up_coalesces_progress_and_flushes_on_cancel() {
        let (fixture, core) = configured();
        let file = || state::load(&fixture.paths.sync_dir()).unwrap();
        let end = HISTORY_PAGE as u64;
        {
            let mut progress = StreamProgress::new(&core.0, 0);
            for seq in 1..=end {
                progress.reload = true;
                progress.advance(seq, false);
            }
            assert_eq!(file().cursor, end);
            let events = fixture.take_events();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, CoreEvent::ClipboardReloaded))
                    .count(),
                1
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, CoreEvent::RemoteSyncChanged))
                    .count(),
                1
            );
            progress.advance(end + 1, false);
            assert_eq!(core.0.remote.stream_position(false), (end + 1, false));
            assert_eq!(file().cursor, end);
        }
        assert_eq!(file().cursor, end + 1);
        assert!(!file().caught_up);
        let mut progress = StreamProgress::new(&core.0, end + 1);
        progress.advance(end + 1, true);
        assert!(file().caught_up);
        progress.advance(end + 2, false);
        assert_eq!(file().cursor, end + 2);
        drop(progress);
        block_on(core.shutdown()).unwrap();
    }

    /// 只供读写本机状态的测试使用，不启动事件流和上传任务。
    fn isolated_run(core: &Core) -> Arc<Run> {
        let file = core.0.remote.lock().file.clone().unwrap();
        Arc::new(Run {
            client: Client::new(&file.server, None, &core.0.info.version).unwrap(),
            keys: GroupKeys::from_base64(&file.group_key).unwrap(),
            device_id: file.device_id,
            uploads: mpsc::channel(1).0,
            nudge: Notify::new(),
            connected: Notify::new(),
            policy: watch::channel(None).0,
            max_batch_frames: AtomicUsize::new(UPLOAD_QUEUE),
            invitation: tokio::sync::Mutex::new(()),
            settings_pass: AtomicBool::new(true),
        })
    }

    #[test]
    fn failed_database_write_keeps_cursor_for_replay() {
        let (fixture, core) = configured();
        let run = isolated_run(&core);
        let policy = RemotePolicy::from(super::super::client::PolicyWire {
            history: true,
            meta: true,
            ..Default::default()
        });
        let frame = entries::meta_frame(
            &run.keys,
            &MetaEntry {
                item_key: "text:sample".into(),
                field: entries::NOTE.into(),
                value: json!("test-note"),
            },
            "0000000000000001-peer".into(),
        )
        .unwrap();
        let header = json!({
            "type":"entry", "seq":1, "entryId":frame.entry_id, "kind":frame.kind, "hlc":frame.hlc,
        })
        .to_string()
        .into_bytes();
        let inner = core.0.clone();
        block_on(core.hop(async move {
            let pool = inner.db.pool().await;
            sqlx::query(
                "CREATE TRIGGER reject_sync BEFORE INSERT ON remote_sync_state \
                 BEGIN SELECT RAISE(ABORT, 'write failure'); END",
            )
            .execute(&pool)
            .await
            .unwrap();
            inner.remote.update_file(|file| file.cursor = 99);
            let mut progress = StreamProgress::new(&inner, 99);
            let first = (header.clone(), frame.body.clone());
            let end = handle_frame(&inner, &run, &policy, first, &mut progress).await;
            assert!(matches!(end, Some(End::Retry { .. })));
            assert_eq!(inner.remote.stream_position(false).0, 0);
            drop(progress);

            sqlx::query("DROP TRIGGER reject_sync")
                .execute(&pool)
                .await
                .unwrap();
            let mut progress = StreamProgress::new(&inner, 0);
            let retry = (header, frame.body);
            let end = handle_frame(&inner, &run, &policy, retry, &mut progress).await;
            assert!(end.is_none());
            assert!(crate::db::remote::get(&pool, &frame.entry_id)
                .await?
                .is_some());
            Ok(())
        }))
        .unwrap();
        assert_eq!(state::load(&fixture.paths.sync_dir()).unwrap().cursor, 1);
        block_on(core.shutdown()).unwrap();
    }

    #[test]
    fn batch_obeys_both_limits_and_does_not_post_empty_requests() {
        let (_fixture, core) = configured();
        let run = isolated_run(&core);
        // 设置已关闭，发出前应全部过滤掉；即使没有服务器也不会尝试网络请求。
        block_on(core.update_settings(json!({"sync":{"remote":{"settings":false}}}))).unwrap();
        let frame = |size| Outgoing {
            entry_id: "test".into(),
            item_key: None,
            kind: remote_settings::KIND,
            class: "none",
            hlc: "0000000000000001-peer".into(),
            live_since: None,
            skip: Vec::new(),
            body: vec![0; size],
        };
        let mut batch = Batch::default();
        let push = |batch: &mut Batch, size| {
            assert!(block_on(batch.push(&core.0, &run, frame(size))));
        };
        push(&mut batch, MAX_REQUEST_BYTES / 2);
        push(&mut batch, MAX_REQUEST_BYTES / 2);
        assert_eq!(batch.frames.len(), 1);
        push(&mut batch, MAX_REQUEST_BYTES + 1);
        assert!(batch.frames.is_empty());
        run.max_batch_frames.store(2, Ordering::Release);
        push(&mut batch, 1);
        push(&mut batch, 1);
        assert!(batch.frames.is_empty());
        block_on(core.shutdown()).unwrap();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn locked_credentials_leave_the_group_available_for_a_retry() {
        use std::os::windows::fs::OpenOptionsExt;
        let (fixture, core) = configured();
        block_on(core.update_settings(json!({"general":{"offlineMode":true}}))).unwrap();
        let path = fixture.paths.sync_dir().join("remote.json");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(block_on(core.leave_remote_group()).is_err());
        assert!(core.remote_sync_state().server.is_some());
        drop(lock);
        let tmp = path.with_extension("json.tmp");
        std::fs::copy(&path, &tmp).unwrap();
        assert!(!block_on(core.leave_remote_group()).unwrap());
        assert!(!path.exists() && !tmp.exists());
        assert!(core.remote_sync_state().server.is_none());
        block_on(core.shutdown()).unwrap();
    }

    #[test]
    fn only_the_matching_invitation_can_be_consumed_or_replaced() {
        let (fixture, core) = configured();
        let code = RemotePairingCode {
            code: "12345678".into(),
            expires_at: Utc::now() + chrono::Duration::minutes(5),
        };
        let remote = &core.0.remote;
        for status in ["consumed", "replaced"] {
            remote.lock().view.pairing = Some(Invitation {
                code: code.clone(),
                id: Some("new".into()),
            });
            let mut event = EventHeader {
                invitation_id: Some("old".into()),
                invitation_status: Some(status.into()),
                device_id: Some("same-id".into()),
                ..Default::default()
            };
            finish_invitation(&core.0, &event);
            assert!(fixture.take_events().is_empty());
            assert!(remote.active_code(Some("old")).is_none());
            assert_eq!(remote.active_code(Some("new")), Some(code.code.clone()));
            event.invitation_id = Some("new".into());
            finish_invitation(&core.0, &event);
            assert!(core.remote_sync_state().pairing.is_none());
            let expected = (status == "consumed").then_some("same-id");
            assert!(fixture.take_events().iter().any(|e| matches!(e,
                CoreEvent::RemotePairingEnded {device_id} if device_id.as_deref() == expected
            )));
        }
        block_on(core.shutdown()).unwrap();
    }
}
