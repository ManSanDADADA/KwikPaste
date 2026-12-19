//! 更新器的宿主：建 [`Updater`]、开始后台调度，实现安装交接要的 [`HandoffHost`]。
//!
//! 交接的每一步由更新器在 core 的 runtime 上按顺序 await；这里把请求转进主线程，各占一个事件循环
//! `UpdaterUi` 把更新状态送进 GPUI 更新窗，把公告交给原生对话框。
//! 链接只有在更新器收到 action 结果之后才打开。
//!
//! 开发构建（`target\…` 里的 exe）判定为 `InstallKind::Unmanaged`、`AppEnv::Dev`：不检查、不下载、
//! 不安装，也不上报统计、不拉公告，只记下检查时间。

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use async_channel::Sender;
use futures::channel::oneshot;
use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, AsyncApp, Bounds, Context, DisplayId,
    Entity, Global, ImageSource, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, Task, Window, WindowBounds,
    WindowOptions, div, img, prelude::FluentBuilder as _, pulsating_between, px, relative, size,
};
use kwikpaste_ui::theme::TextSize;
use kwikpaste_ui::{Button, KpStyled as _, theme};
use kwikpaste_updater::extensions::{ExtensionManager, ExtensionStatus};
use kwikpaste_updater::{
    AnnouncementOutcome, AnnouncementPrompt, DownloadProgress, HandoffHost, HostFuture,
    UpdateMetadata, UpdateStatus, Updater, UpdaterUi,
};

use super::panel::{PanelCommand, Trigger, TriggerSource};
use super::{hotkey, instance, tray};
use crate::{
    core_host,
    i18n::{self, t, t_args},
};

/// 交接要求的退出码；`main` 在 GPUI 的循环结束后据此退出。
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// 更新窗「正在检查」进度条一次呼吸的时长。
const CHECKING_PULSE: Duration = Duration::from_secs(2);
const UPDATE_WINDOW_COMPACT_HEIGHT: f32 = 230.;
const UPDATE_WINDOW_NOTES_HEIGHT: f32 = 360.;
const RELEASE_NOTES_BLOCK_HEIGHT: f32 = 160.;
const RELEASE_NOTES_SEPARATOR: &str = "<hr>";

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateWindowHeight {
    Compact,
    Notes,
}

/// 取当前语言对应的发布说明，并把 Markdown 压平成更新窗可读的纯文字。
fn usable_release_notes(body: Option<&str>, language: i18n::Language) -> Option<String> {
    let body = body?.trim();
    let selected = body
        .split_once(RELEASE_NOTES_SEPARATOR)
        .map_or(body, |(english, chinese)| match language {
            i18n::Language::EnUs => english,
            i18n::Language::ZhCn => chinese,
        })
        .trim();
    if selected.is_empty() {
        return None;
    }

    let flattened = flatten_release_notes(selected);
    if flattened.is_empty() || is_placeholder_release_notes(&flattened) {
        return None;
    }
    Some(flattened)
}

/// 将发布流水线生成的 Markdown 列表变成不依赖渲染器的纯文字行。
fn flatten_release_notes(markdown: &str) -> String {
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = Vec::new();
    for source in normalized.lines() {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            continue;
        }

        let indent = &source[..source.len() - source.trim_start().len()];
        let mut content = source.trim_start();
        let heading = content.starts_with('#');
        if heading {
            content = content.trim_start_matches('#').trim_start();
        }
        let bullet = content
            .strip_prefix("- ")
            .or_else(|| content.strip_prefix("* "))
            .map(|line| format!("{indent}• {}", line.trim_start()));
        let content = bullet.as_deref().unwrap_or(content);
        let content = strip_markdown_links(content)
            .replace("**", "")
            .replace('`', "");
        let content = if heading && bullet.is_none() {
            content.trim_start().to_owned()
        } else {
            content
        };
        if !content.trim().is_empty() {
            lines.push(content);
        }
    }
    lines.join("\n")
}

fn strip_markdown_links(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        output.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            output.push_str(&rest[open..]);
            return output;
        };
        let close_index = open + close + 1;
        let after_close = &rest[close_index + 1..];
        let Some(url) = after_close.strip_prefix('(') else {
            output.push_str(&rest[open..=close_index]);
            rest = after_close;
            continue;
        };
        let Some(end) = url.find(')') else {
            output.push_str(&rest[open..]);
            return output;
        };
        output.push_str(&rest[open + 1..close_index]);
        rest = &url[end + 1..];
    }
    output.push_str(rest);
    output
}

fn is_placeholder_release_notes(notes: &str) -> bool {
    let normalized = notes
        .trim()
        .trim_matches(|character: char| {
            character.is_ascii_punctuation() || character.is_whitespace()
        })
        .to_ascii_lowercase();
    normalized == "sample notes"
}

fn update_window_height(status: &UpdateStatus, language: i18n::Language) -> UpdateWindowHeight {
    let usable = status.update.as_ref().is_some_and(|update| {
        !update.downloaded && usable_release_notes(update.body.as_deref(), language).is_some()
    });
    if usable {
        UpdateWindowHeight::Notes
    } else {
        UpdateWindowHeight::Compact
    }
}

fn update_window_height_px(height: UpdateWindowHeight) -> f32 {
    match height {
        UpdateWindowHeight::Compact => UPDATE_WINDOW_COMPACT_HEIGHT,
        UpdateWindowHeight::Notes => UPDATE_WINDOW_NOTES_HEIGHT,
    }
}

/// 运行中的更新器，UI 的更新窗、偏好页经 [`updater`] 取用。
pub struct UpdaterHost(Updater);

impl Global for UpdaterHost {}

/// 当前的更新器；没建起来时为 `None`。
#[allow(
    dead_code,
    reason = "UI 接线用的接口：更新窗与偏好页经它检查、下载、安装"
)]
pub fn updater(cx: &App) -> Option<&Updater> {
    cx.try_global::<UpdaterHost>().map(|host| &host.0)
}

/// 扩展页沿用更新器宿主，不另建运行时或调度器。
pub fn extensions(cx: &App) -> Option<&ExtensionManager> {
    updater(cx).map(Updater::extensions)
}

/// 后台回调经现有 UI 队列送入 GPUI；扩展页可观察此实体并读取最新快照。
pub struct ExtensionState(pub Vec<ExtensionStatus>);

pub struct ExtensionStateHost(pub Entity<ExtensionState>);

impl Global for ExtensionStateHost {}

/// 应用更新状态经 UI 队列共享，面板观察此实体以实时显示或移除徽标。
pub struct UpdateState(pub UpdateStatus);

pub struct UpdateStateHost(pub Entity<UpdateState>);

impl Global for UpdateStateHost {}

impl UpdateState {
    pub fn pending_update(&self) -> Option<&UpdateMetadata> {
        self.0
            .update
            .as_ref()
            .filter(|_| self.0.supported && self.0.install_kind.is_managed())
    }
}

/// 当前可自更新的候选版本；检查失败或关闭更新窗不会清除它。
pub fn pending_update(cx: &App) -> Option<&UpdateMetadata> {
    cx.try_global::<UpdateStateHost>()?
        .0
        .read(cx)
        .pending_update()
}

/// 面板徽标直接展示待更新状态，不重新发起检查；下载、安装状态仍从更新器取得。
pub fn open_pending_update(window: &Window, cx: &mut App) {
    let Some(status) = updater(cx).map(Updater::status) else {
        return;
    };
    if status.supported && status.install_kind.is_managed() && status.update.is_some() {
        // 面板置顶，不收起会压在更新窗上；与打开偏好设置时一样按点击外部处理。
        super::request(
            cx,
            PanelCommand::Hide(Trigger::now(TriggerSource::OutsideClick)),
        );
        open_update_window(status, window.display(cx).map(|display| display.id()), cx);
    }
}

/// 交接退出时要求的退出码（没有交接时为 0）。
pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::SeqCst)
}

/// 建更新器并开始调度。失败只记日志：更新器不可用不影响应用运行。
pub fn start(cx: &mut App) {
    let Some(core) = core_host::core(cx).cloned() else {
        return;
    };
    let (requests, receiver) = async_channel::unbounded();
    let (ui_requests, ui_receiver) = async_channel::unbounded();
    cx.set_global(UiBus {
        requests: ui_requests.clone(),
    });
    cx.set_global(HandoffRequests(requests.clone()));
    let host = Arc::new(Handoff { requests });
    let handoff_record = kwikpaste_updater::take_handoff(core.paths());

    let created = match Updater::new(
        core,
        Arc::new(Ui {
            requests: ui_requests.clone(),
        }),
        host,
    ) {
        Ok(created) => created,
        Err(err) => {
            log::error!("the updater is unavailable: {err}");
            return;
        }
    };
    if let Some(record) = handoff_record {
        created.record_handoff(record);
    }
    let extension_state = cx.new(|_| ExtensionState(created.extensions().status()));
    cx.set_global(ExtensionStateHost(extension_state));
    let update_state = cx.new(|_| UpdateState(created.status()));
    cx.set_global(UpdateStateHost(update_state));
    created.start();
    cx.set_global(UpdaterHost(created));
    cx.on_window_closed(|cx, closed_id| {
        if cx
            .try_global::<UpdateWindowHost>()
            .is_some_and(|host| host.handle.window_id() == closed_id)
        {
            let _ = cx.remove_global::<UpdateWindowHost>();
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        if let Some(updater) = updater(cx) {
            updater.stop();
        }
        async {}
    })
    .detach();

    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(request) = receiver.recv().await {
            cx.update(|cx| serve(request, cx));
        }
    })
    .detach();

    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(request) = ui_receiver.recv().await {
            cx.update(|cx| serve_ui(request, cx));
        }
    })
    .detach();
}

/// 偏好设置「检查更新」的结果，显示在那一行里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualCheck {
    Checking,
    Latest,
    Failed,
    /// 有新版本：已打开更新窗，行里不再另外提示。
    Opened,
}

/// 手动检查更新（偏好设置的「检查更新」）：已是最新或检查失败只把结果交回偏好页，有新版本才打开更新窗。
/// 更新窗开着（正在下载、安装或展示新版本）时照旧在窗里检查，不打断，返回 `None`。
pub fn check_now(window: &Window, cx: &mut App) -> Option<Task<ManualCheck>> {
    let Some(updater) = updater(cx).cloned() else {
        log::warn!("the updater is unavailable; the manual update check was skipped");
        return None;
    };
    let display = window.display(cx).map(|display| display.id());
    if let Some(view) = cx
        .try_global::<UpdateWindowHost>()
        .map(|host| host.view.clone())
    {
        open_update_window(updater.status(), display, cx);
        view.update(cx, |view, cx| view.check(cx));
        return None;
    }

    Some(cx.spawn(async move |cx| match updater.check().await {
        Ok(status) if status.update.is_some() => {
            cx.update(|cx| open_update_window(status, display, cx));
            ManualCheck::Opened
        }
        Ok(_) => ManualCheck::Latest,
        Err(err) => {
            log::warn!("manual update check failed: {err:#}");
            ManualCheck::Failed
        }
    }))
}

/// 开发自测：不请求网络，先开「正在检查」的紧凑窗，再以一个固定候选版本换成带说明的更新窗。
pub fn selftest_update_window(cx: &mut App) {
    let Some(updater) = updater(cx) else {
        return;
    };
    let mut status = updater.status();
    let primary = cx.primary_display().map(|display| display.id());
    let secondary = cx
        .displays()
        .into_iter()
        .map(|display| display.id())
        .find(|id| Some(*id) != primary);
    open_update_window(status.clone(), primary, cx);
    // 双屏时先模拟从另一屏再次点击，随后检查内容变高时是否仍留在那里。
    if secondary.is_some() {
        open_update_window(status.clone(), secondary, cx);
    }
    status.update = Some(UpdateMetadata {
        current_version: status.current_version.clone(),
        version: "9.9.9-selftest".to_owned(),
        date: Some("2026-10-03".to_owned()),
        body: Some(
            "- Added a longer self-test bullet so wrapped lines and scrolling are visible.\n- Updated the `native-updater` flow with [release details](https://example.invalid/details)\n- Added a third English bullet for the scroll preview.\n- Added a fourth English bullet for the scroll preview.\n- Added a fifth English bullet for the scroll preview.\n\n<hr>\n\n- 新增较长的自测说明，用于检查换行和滚动。\n- 更新 `native-updater` 流程，查看[发布详情](https://example.invalid/details)\n- 新增第三条中文自测说明。\n- 新增第四条中文自测说明。\n- 新增第五条中文自测说明。"
                .to_owned(),
        ),
        target: "selftest".to_owned(),
        download_url: "https://example.invalid/selftest".to_owned(),
        downloaded: false,
        release_notes_url: "https://example.invalid/selftest".to_owned(),
    });
    open_update_window(status, None, cx);
    let expected = secondary.or(primary);
    if let Some(handle) = cx.try_global::<UpdateWindowHost>().map(|host| host.handle) {
        let _ = handle.update(cx, |_, window, _| {
            window.on_next_frame(move |window, cx| {
                let actual = window.display(cx).map(|display| display.id());
                log::info!("update window selftest: primary={primary:?} expected={expected:?} actual={actual:?}");
            });
        });
    }
}

/// 自测更新流程展示真实检查结果；下载与安装仍由调用方驱动，确保 UI 和 updater 共用同一状态。
#[cfg(feature = "e2e-overrides")]
pub fn selftest_update_window_status(cx: &mut App, status: UpdateStatus) {
    open_update_window(status, None, cx);
}

/// 开发自测：展示公告按钮顺序，不打开真实链接。
pub fn selftest_announcement(cx: &mut App) {
    let prompt = AnnouncementPrompt {
        id: "selftest-announcement".to_owned(),
        important: true,
        title: "KwikPaste announcement".to_owned(),
        body: "This is a native announcement dialog self-test.".to_owned(),
        buttons: vec![
            kwikpaste_updater::AnnouncementButton {
                role: kwikpaste_updater::ButtonRole::Action,
                label: "Open details".to_owned(),
            },
            kwikpaste_updater::AnnouncementButton {
                role: kwikpaste_updater::ButtonRole::Close,
                label: "Later".to_owned(),
            },
        ],
    };
    // 原生模态框会泵消息，启动回调里调用会重入 GPUI 的 AppCell 并使进程崩溃。
    // 交给后台执行器，让对话框的消息循环不占着 App 的借用。
    cx.background_executor()
        .spawn(async move {
            log::info!(
                "announcement self-test result: {:?}",
                show_announcement(prompt)
            );
        })
        .detach();
}

/// 交接请求的入口，自测演练交接时用。
struct HandoffRequests(Sender<Request>);

impl Global for HandoffRequests {}

/// 自测（`--selftest-handoff=<code>`）：按更新器的顺序走一遍交接的宿主步骤（停输入、删托盘、
/// 释放单实例），停 2 秒让探针检查状态，再以 `code` 退出。走的是与 [`HandoffHost`] 完全相同的
/// 主线程通道；不下载、不安装、不启动任何程序。
pub fn rehearse_handoff(cx: &mut App, code: i32) {
    let Some(requests) = cx.try_global::<HandoffRequests>() else {
        log::warn!("the updater is not running; no handoff to rehearse");
        return;
    };
    let host = Handoff {
        requests: requests.0.clone(),
    };
    let pause = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            host.stop_input().await;
            host.remove_tray().await;
            host.release_single_instance().await;
            super::probe::handoff_rehearsed();
            pause.timer(std::time::Duration::from_secs(2)).await;
            host.exit(code);
        })
        .detach();
}

/// 交接请求，在主线程上执行。
enum Request {
    StopInput(oneshot::Sender<()>),
    RemoveTray(oneshot::Sender<()>),
    ReleaseSingleInstance(oneshot::Sender<()>),
    Exit(i32),
}

fn serve(request: Request, cx: &mut App) {
    match request {
        Request::StopInput(done) => {
            log::info!("update handoff: stopping input");
            hotkey::unregister_all(cx);
            super::request(cx, PanelCommand::Hide(Trigger::now(TriggerSource::Ui)));
            #[cfg(target_os = "windows")]
            {
                kwikpaste_os::win::keyboard::stop();
                kwikpaste_os::win::mouse::stop_outside_click();
            }
            let _ = done.send(());
        }
        Request::RemoveTray(done) => {
            log::info!("update handoff: removing the tray icon");
            tray::remove(cx);
            let _ = done.send(());
        }
        Request::ReleaseSingleInstance(done) => {
            log::info!("update handoff: releasing the single instance");
            instance::release(cx);
            let _ = done.send(());
        }
        Request::Exit(code) => {
            log::info!("update handoff: exiting with {code}");
            // The installer intentionally terminates this process after the handoff.  Tell the
            // external watchdog before releasing the app so that the termination is not treated
            // as an unclean crash and relaunched during replacement.
            crate::health::suppress_watchdog_restart();
            EXIT_CODE.store(code, Ordering::SeqCst);
            core_host::mark_shut_down();
            cx.quit();
        }
    }
}

/// [`HandoffHost`] 的实现：把每一步转进主线程并等它做完。
struct Handoff {
    requests: Sender<Request>,
}

impl Handoff {
    fn round_trip(
        &self,
        request: impl FnOnce(oneshot::Sender<()>) -> Request,
    ) -> HostFuture<'_, ()> {
        let (done, finished) = oneshot::channel();
        let request = request(done);
        Box::pin(async move {
            if self.requests.send(request).await.is_ok() {
                let _ = finished.await;
            }
        })
    }
}

impl HandoffHost for Handoff {
    fn stop_input(&self) -> HostFuture<'_, ()> {
        self.round_trip(Request::StopInput)
    }

    fn remove_tray(&self) -> HostFuture<'_, ()> {
        self.round_trip(Request::RemoveTray)
    }

    fn release_single_instance(&self) -> HostFuture<'_, ()> {
        self.round_trip(Request::ReleaseSingleInstance)
    }

    fn exit(&self, code: i32) {
        if self.requests.try_send(Request::Exit(code)).is_err() {
            log::error!("update handoff could not reach the main thread; exiting directly");
            std::process::exit(code);
        }
    }
}

/// 后台更新器和 GPUI 之间的 UI 适配。
#[derive(Clone)]
struct Ui {
    requests: Sender<UiRequest>,
}

enum UiRequest {
    SilentInstallAllowed(oneshot::Sender<bool>),
    SilentProgress {
        version: String,
        progress: Option<f32>,
    },
    Extensions(Vec<ExtensionStatus>),
    Update(Box<UpdateStatus>),
    Prompt(Box<UpdateStatus>),
    Progress(DownloadProgress),
}

impl UpdaterUi for Ui {
    fn silent_install_allowed(&self) -> HostFuture<'_, bool> {
        Box::pin(async move {
            let (reply, result) = oneshot::channel();
            if self
                .requests
                .send(UiRequest::SilentInstallAllowed(reply))
                .await
                .is_err()
            {
                return false;
            }
            result.await.unwrap_or(false)
        })
    }

    fn silent_progress(&self, version: &str, progress: Option<f32>) {
        let request = UiRequest::SilentProgress {
            version: version.to_owned(),
            progress,
        };
        if self.requests.try_send(request).is_err() {
            log::debug!("the update progress window is no longer available");
        }
    }

    fn extensions_changed(&self, status: Vec<ExtensionStatus>) {
        if self
            .requests
            .try_send(UiRequest::Extensions(status))
            .is_err()
        {
            log::debug!("the extension UI host is no longer available");
        }
    }

    fn update_available(&self, status: UpdateStatus) {
        if self
            .requests
            .try_send(UiRequest::Update(Box::new(status)))
            .is_err()
        {
            log::debug!("the updater window is no longer available");
        }
    }

    fn prompt_update(&self, status: UpdateStatus) {
        if self
            .requests
            .try_send(UiRequest::Prompt(Box::new(status)))
            .is_err()
        {
            log::debug!("the updater window is no longer available");
        }
    }

    /// 与全局触发同一个判断：前台全屏（设置开着时）或属于暂停列表的应用期间不弹，弹了也只会压在后面。
    fn prompt_allowed(&self) -> bool {
        #[cfg(target_os = "windows")]
        let paused = kwikpaste_os::win::trigger_pause::is_paused();
        #[cfg(target_os = "macos")]
        let paused = kwikpaste_os::mac::trigger_pause::is_paused();
        !paused
    }

    fn show_announcement(&self, prompt: AnnouncementPrompt) -> HostFuture<'_, AnnouncementOutcome> {
        let outcome = show_announcement(prompt);
        Box::pin(async move { outcome })
    }

    fn open_url(&self, url: &str) {
        if let Err(err) = kwikpaste_os::dialogs::open_url(url) {
            log::warn!("announcement link could not be opened: {err}");
        }
    }
}

fn show_announcement(prompt: AnnouncementPrompt) -> AnnouncementOutcome {
    let buttons: Vec<kwikpaste_os::dialogs::DialogButton> = prompt
        .buttons
        .iter()
        .map(|button| kwikpaste_os::dialogs::DialogButton::new(button.label.clone()))
        .collect();
    let selected = kwikpaste_os::dialogs::show(&prompt.title, &prompt.body, &buttons);
    let Some(index) = selected else {
        return AnnouncementOutcome::Closed;
    };
    prompt
        .buttons
        .get(index)
        .map_or(AnnouncementOutcome::Closed, |button| button.role.outcome())
}

struct UpdateWindowHost {
    handle: gpui::AnyWindowHandle,
    view: Entity<UpdateWindow>,
}

impl Global for UpdateWindowHost {}

fn serve_ui(request: UiRequest, cx: &mut App) {
    match request {
        UiRequest::SilentInstallAllowed(reply) => {
            let toast = crate::update_toast::native_id(cx);
            let _ =
                reply.send(!any_app_window_visible_except(toast) && !foreground_is_fullscreen());
        }
        UiRequest::SilentProgress { version, progress } => {
            crate::update_toast::set(&version, progress, cx);
        }
        UiRequest::Extensions(status) => {
            if let Some(state) = cx
                .try_global::<ExtensionStateHost>()
                .map(|host| host.0.clone())
            {
                state.update(cx, |state, cx| {
                    state.0 = status;
                    cx.notify();
                });
            }
        }
        UiRequest::Update(status) => {
            if let Some(state) = cx
                .try_global::<UpdateStateHost>()
                .map(|host| host.0.clone())
            {
                state.update(cx, |state, cx| {
                    state.0 = *status;
                    cx.notify();
                });
            }
        }
        UiRequest::Prompt(status) => {
            if status.supported && status.install_kind.is_managed() && status.update.is_some() {
                open_update_window(*status, None, cx);
            }
        }
        UiRequest::Progress(progress) => {
            if let Some((view, _handle)) = cx
                .try_global::<UpdateWindowHost>()
                .map(|host| (host.view.clone(), host.handle))
            {
                view.update(cx, |view, cx| {
                    view.progress = Some(progress);
                    cx.notify();
                });
            }
        }
    }
}

#[cfg(target_os = "macos")]
use kwikpaste_os::mac::trigger_pause::foreground_is_fullscreen;
#[cfg(target_os = "windows")]
use kwikpaste_os::win::trigger_pause::foreground_is_fullscreen;

#[cfg(target_os = "windows")]
pub(super) fn any_app_window_visible() -> bool {
    any_app_window_visible_except(None)
}

/// 枚举本进程的原生顶层窗口，覆盖 GPUI 窗口以及后台线程打开的系统对话框；`ignored`（HWND）不算。
#[cfg(target_os = "windows")]
fn any_app_window_visible_except(ignored: Option<isize>) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Search {
        ignored: Option<isize>,
        visible: bool,
    }

    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> i32 {
        // SAFETY: data 指向本次同步枚举期间存活的 Search。
        let search = unsafe { &mut *(data as *mut Search) };
        let mut process = 0;
        // SAFETY: EnumWindows 提供有效窗口，输出指针指向栈上的 u32。
        unsafe { GetWindowThreadProcessId(window, &mut process) };
        if process == std::process::id()
            && search.ignored != Some(window as isize)
            && unsafe { IsWindowVisible(window) } != 0
        {
            search.visible = true;
        }
        1
    }

    let mut search = Search {
        ignored,
        visible: false,
    };
    // SAFETY: 回调不保留指针，search 在同步枚举完成前一直有效。
    if unsafe { EnumWindows(Some(visit), (&mut search as *mut Search) as LPARAM) } == 0 {
        log::warn!(
            "could not enumerate application windows: {}",
            std::io::Error::last_os_error()
        );
        return true;
    }
    search.visible
}

/// 在主线程查询 NSApplication 的全部窗口，包含 NSAlert、面板及编辑器；状态栏图标自己的
/// `NSStatusBarWindow` 一直可见，不算，`ignored`（窗口号）也不算。
#[cfg(target_os = "macos")]
fn any_app_window_visible_except(ignored: Option<isize>) -> bool {
    use objc2::runtime::{AnyClass, NSObjectProtocol};

    let Some(main_thread) = objc2::MainThreadMarker::new() else {
        log::warn!("application visibility was queried off the main thread");
        return true;
    };
    let status_bar = AnyClass::get(c"NSStatusBarWindow");
    objc2_app_kit::NSApplication::sharedApplication(main_thread)
        .windows()
        .iter()
        .any(|window| {
            window.isVisible()
                && ignored != Some(window.windowNumber())
                && status_bar.is_none_or(|class| !window.isKindOfClass(class))
        })
}

/// 手动打开跟随发起窗口。异步结果改变窗高时，沿用更新窗此时所在的屏幕。
fn open_update_window(status: UpdateStatus, requested: Option<DisplayId>, cx: &mut App) {
    if let Some(view) = cx
        .try_global::<UpdateWindowHost>()
        .map(|host| host.view.clone())
    {
        let height_changed = view.update(cx, |view, cx| view.set_status(status, cx));
        show_update_window(view, requested, height_changed, cx);
        return;
    }

    let Some(updater) = updater(cx).cloned() else {
        return;
    };
    let Some(requests) = cx.try_global::<UiBus>().map(|bus| bus.requests.clone()) else {
        return;
    };
    let view = cx.new(|cx| {
        cx.observe_global::<super::material::WindowMaterial>(|_, cx| cx.notify())
            .detach();
        UpdateWindow::new(updater, status, requests)
    });
    show_update_window(view, requested, false, cx);
}

#[derive(Debug, PartialEq, Eq)]
enum UpdatePlacement {
    Raise,
    Center(Option<DisplayId>),
}

/// 同屏重复点击不挪动用户拖过的窗口。没有发起窗口时，只在首次打开时回退到主屏。
fn update_placement(
    requested: Option<DisplayId>,
    current: Option<DisplayId>,
    height_changed: bool,
) -> UpdatePlacement {
    if height_changed || requested.is_some() && requested != current {
        UpdatePlacement::Center(requested.or(current))
    } else {
        UpdatePlacement::Raise
    }
}

/// 跨屏或更换窗高时只替换原生窗口，保留正在检查、下载或安装的实体与回调。
fn show_update_window(
    view: Entity<UpdateWindow>,
    requested: Option<DisplayId>,
    height_changed: bool,
    cx: &mut App,
) {
    let previous = cx.try_global::<UpdateWindowHost>().map(|host| host.handle);
    let placement = previous.and_then(|handle| {
        handle
            .update(cx, |_, window, cx| {
                let current = window.display(cx).map(|display| display.id());
                let placement = update_placement(requested, current, height_changed);
                if placement == UpdatePlacement::Raise {
                    crate::preferences::view::bring_window_to_front(window, cx);
                }
                placement
            })
            .ok()
    });
    let UpdatePlacement::Center(display_id) =
        placement.unwrap_or(UpdatePlacement::Center(requested))
    else {
        return;
    };
    let height = view.read(cx).height;
    let window_size = size(
        px(520.),
        px(update_window_height_px(height)) + kwikpaste_ui::TITLE_BAR_HEIGHT,
    );
    // Windows 用 display_id 选择坐标对应的 DPI，和居中计算必须指向同一块屏幕。
    let options = WindowOptions {
        display_id,
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            window_size,
            cx,
        ))),
        titlebar: Some(kwikpaste_ui::titlebar_options(t("common:update.title"))),
        focus: false,
        ..Default::default()
    };
    match crate::platform::open_window(options, cx, |window, cx| {
        view.update(cx, |view, _| view.window_title.clear());
        crate::platform::reveal_after_first_frame(window, cx, |window, cx| {
            crate::preferences::view::bring_window_to_front(window, cx);
        });
        view
    }) {
        Ok((handle, view)) => {
            cx.set_global(UpdateWindowHost { handle, view });
            if let Some(previous) = previous {
                let _ = previous.update(cx, |_, window, _| window.remove_window());
            }
        }
        Err(err) => log::warn!("update window could not be opened: {err:#}"),
    }
}

struct UpdateWindow {
    updater: Updater,
    requests: Sender<UiRequest>,
    status: UpdateStatus,
    progress: Option<DownloadProgress>,
    downloaded: Option<UpdateMetadata>,
    checking: bool,
    downloading: bool,
    installing: bool,
    error: Option<String>,
    notes_scroll: ScrollHandle,
    /// `error` 来自检查（而不是下载或安装）：标题换成「检查更新失败」，并提供「重新检查」。
    check_failed: bool,
    height: UpdateWindowHeight,
    /// 已经设到原生标题栏的标题；只在变化时再设，免得每帧都发 `SetWindowTextW`。
    window_title: String,
}

impl UpdateWindow {
    fn new(updater: Updater, status: UpdateStatus, requests: Sender<UiRequest>) -> Self {
        let height = update_window_height(&status, i18n::language());
        Self {
            updater,
            requests,
            status,
            progress: None,
            downloaded: None,
            checking: false,
            downloading: false,
            installing: false,
            error: None,
            notes_scroll: ScrollHandle::new(),
            check_failed: false,
            height,
            window_title: String::new(),
        }
    }

    fn set_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) -> bool {
        let previous_height = self.height;
        // 下载中途又收到同一版本的检查结果时保留进度，避免按钮回到“安装更新”被重复点下载。
        let same_version = self.status.update.as_ref().map(|update| &update.version)
            == status.update.as_ref().map(|update| &update.version);
        self.status = status;
        self.error = None;
        self.check_failed = false;
        if !same_version {
            self.progress = None;
            self.downloaded = None;
            self.downloading = false;
            self.installing = false;
        }
        self.height = update_window_height(&self.status, i18n::language());
        let height_changed = previous_height != self.height;
        if !height_changed {
            cx.notify();
        }
        height_changed
    }

    /// 手动检查：窗里显示「正在检查」，结果回来后换成新状态或检查失败。
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking || self.downloading || self.installing {
            return;
        }
        let updater = self.updater.clone();
        self.checking = true;
        self.error = None;
        self.check_failed = false;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = updater.check().await;
            if let Err(err) = view.update(cx, |view, cx| {
                view.checking = false;
                match result {
                    Ok(status) => {
                        if view.set_status(status, cx) {
                            let id = cx.entity_id();
                            cx.defer(move |cx| {
                                if let Some(host) = cx.try_global::<UpdateWindowHost>()
                                    && host.view.entity_id() == id
                                {
                                    show_update_window(host.view.clone(), None, true, cx);
                                }
                            });
                        }
                    }
                    Err(err) => {
                        log::warn!("manual update check failed: {err:#}");
                        view.error = Some(err.to_string());
                        view.check_failed = true;
                        cx.notify();
                    }
                }
            }) {
                log::debug!("the update window closed before the check completed: {err:#}");
            }
        })
        .detach();
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        if self.checking || self.downloading || self.installing {
            return;
        }
        let Some(update) = self.status.update.clone() else {
            return;
        };
        let version = update.version.clone();
        let updater = self.updater.clone();
        let requests = self.requests.clone();
        self.downloading = true;
        self.progress = Some(DownloadProgress {
            downloaded: 0,
            total: None,
            progress: Some(0.),
        });
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = updater
                .download(version, move |progress| {
                    let _ = requests.try_send(UiRequest::Progress(progress));
                })
                .await;
            if let Err(err) = view.update(cx, |view, cx| {
                view.downloading = false;
                match result {
                    Ok(metadata) => view.downloaded = Some(metadata),
                    Err(err) => view.error = Some(err.to_string()),
                }
                cx.notify();
            }) {
                log::debug!("the update window closed before download completed: {err:#}");
            }
        })
        .detach();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        let Some(update) = self.downloaded.as_ref().or(self.status.update.as_ref()) else {
            return;
        };
        if !update.downloaded && self.downloaded.is_none() {
            return;
        }
        let version = update.version.clone();
        let updater = self.updater.clone();
        self.installing = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = updater.install(version).await;
            if let Err(err) = view.update(cx, |view, cx| {
                view.installing = false;
                if let Err(err) = result {
                    view.error = Some(err.to_string());
                }
                cx.notify();
            }) {
                log::debug!("the update window closed before installation completed: {err:#}");
            }
        })
        .detach();
    }

    fn open_release_notes(&self) {
        let Some(update) = self.status.update.as_ref() else {
            return;
        };
        if let Err(err) = kwikpaste_os::dialogs::open_url(&update.release_notes_url) {
            log::warn!("update release notes could not be opened: {err}");
        }
    }
}

impl Render for UpdateWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        // 检查期间不展示上一次的结果，只留「取消」。
        let update = self.status.update.as_ref().filter(|_| !self.checking);
        let downloaded =
            self.downloaded.is_some() || update.is_some_and(|update| update.downloaded);
        let title = if self.checking {
            t("common:update.checking")
        } else if self.check_failed {
            t("common:update.checkErrorTitle")
        } else if self.error.is_some() {
            t("common:update.errorTitle")
        } else if self.downloading || self.installing {
            t("common:update.updatingTitle")
        } else if downloaded {
            t("common:update.downloadedTitle")
        } else if update.is_some() {
            t("common:update.available")
        } else {
            t("common:update.latestTitle")
        };
        let downloading_version = update.map_or_else(String::new, |update| update.version.clone());
        let description = if self.checking {
            t("common:update.checkingBody")
        } else if self.check_failed {
            // 检查失败的原因（哪个镜像、什么状态码）只对排查有用，已写进日志。
            t("common:update.checkError")
        } else if let Some(error) = self.error.as_deref() {
            t_args("common:update.error", &[("message", error)])
        } else if self.downloading {
            t_args(
                "common:update.downloading",
                &[("version", &downloading_version)],
            )
        } else if self.installing || downloaded {
            t("common:update.downloaded")
        } else if let Some(update) = update {
            t_args(
                "common:update.availableBody",
                &[
                    ("version", &update.version),
                    ("currentVersion", &self.status.current_version),
                ],
            )
        } else {
            t_args(
                "common:update.latest",
                &[("currentVersion", &self.status.current_version)],
            )
        };
        let progress = self
            .progress
            .and_then(|progress| progress.progress)
            .filter(|_| !self.checking);
        let progress_text = progress.map(|value| format!("{:.0}", value * 100.));
        let show_progress = self.checking || self.downloading || self.progress.is_some();
        let progress_value = if self.checking {
            1.
        } else {
            progress.unwrap_or(0.12).clamp(0., 1.) as f32
        };
        let progress_fill = div()
            .h_full()
            .w(relative(progress_value))
            .rounded_full()
            .bg(tokens.accent.solid);
        // 检查没有进度可报：整条进度条呼吸闪烁，表示还在等服务器。
        let progress_fill = if self.checking && !cx.reduce_motion() {
            progress_fill
                .with_animation(
                    "update-checking",
                    Animation::new(CHECKING_PULSE)
                        .repeat()
                        .with_easing(pulsating_between(0.35, 1.)),
                    |fill, delta| fill.opacity(delta),
                )
                .into_any_element()
        } else {
            progress_fill.into_any_element()
        };
        let release_notes = update
            .filter(|_| {
                !self.downloading && !self.installing && !downloaded && self.error.is_none()
            })
            .and_then(|update| usable_release_notes(update.body.as_deref(), i18n::language()));
        let show_release_notes = update.is_some() && self.error.is_none();
        let window_title = if self.downloading || self.installing {
            t("common:update.updatingTitle")
        } else {
            t("common:update.title")
        };
        if self.window_title != window_title.as_ref() {
            window.set_window_title(&window_title);
            self.window_title = window_title.to_string();
        }
        let body =
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .flex()
                .gap(px(20.))
                .p(px(20.))
                .child(div().flex_none().w(px(56.)).child(
                    img(ImageSource::Image(crate::clipboard::view::app_logo())).size(px(56.)),
                ))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .pb(px(64.))
                        .overflow_hidden()
                        .child(div().kp_text(TextSize::Lg).child(title))
                        .child(
                            div()
                                .kp_text(TextSize::Sm)
                                .text_color(tokens.text.secondary)
                                .child(description),
                        )
                        .when_some(release_notes, |element, notes| {
                            let lines = notes.lines().map(|line| {
                                div()
                                    .w_full()
                                    .kp_text(TextSize::Sm)
                                    .text_color(tokens.text.secondary)
                                    .child(line.to_owned())
                            });
                            element.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .gap(px(4.))
                                    .h(px(RELEASE_NOTES_BLOCK_HEIGHT))
                                    .max_h(px(RELEASE_NOTES_BLOCK_HEIGHT))
                                    .min_h_0()
                                    .overflow_hidden()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(tokens.border.subtle)
                                    .bg(tokens.fill.subtle)
                                    .p(px(8.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .kp_text(TextSize::Sm)
                                            .text_color(tokens.text.secondary)
                                            .child(t("common:update.notes")),
                                    )
                                    .child(
                                        div()
                                            .id("update-notes-scroll")
                                            .flex_none()
                                            .h(px(120.))
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .track_scroll(&self.notes_scroll)
                                            .child(div().flex().flex_col().children(lines)),
                                    ),
                            )
                        })
                        .when(show_release_notes, |element| {
                            // 纯文字链接，左边缘与说明文字对齐（链接按钮自带左右内边距，会缩进一截）。
                            let label = t("common:update.releaseNotes");
                            element.child(
                                div().flex().child(
                                    div()
                                        .id("update-release-notes")
                                        .role(gpui::Role::Link)
                                        .aria_label(label.clone())
                                        .kp_text(TextSize::Sm)
                                        .text_color(tokens.accent.solid)
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.text_color(tokens.accent.hover).underline()
                                        })
                                        .child(label)
                                        .on_click(
                                            cx.listener(|view, _, _, _| view.open_release_notes()),
                                        ),
                                ),
                            )
                        })
                        .when(show_progress, |element| {
                            element.child(
                                div()
                                    .mt(px(6.))
                                    .h(px(6.))
                                    .w_full()
                                    .overflow_hidden()
                                    .rounded_full()
                                    .bg(tokens.fill.default)
                                    .child(progress_fill),
                            )
                        })
                        .when_some(progress_text, |element, progress| {
                            element.child(
                                div()
                                    .kp_text(TextSize::Sm)
                                    .text_color(tokens.text.secondary)
                                    .child(t_args(
                                        "common:update.progress",
                                        &[("progress", &progress)],
                                    )),
                            )
                        }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(20.))
                        .right(px(20.))
                        .bottom(px(16.))
                        .flex()
                        .justify_between()
                        .gap(px(8.))
                        .child(div().flex_1())
                        .when(
                            update.is_some()
                                && !self.downloading
                                && !self.installing
                                && self.error.is_none(),
                            |element| {
                                element.child(
                                    Button::new("update-later", t("common:update.later"))
                                        .on_click(|_, window, _| window.remove_window()),
                                )
                            },
                        )
                        .when(self.checking || self.downloading, |element| {
                            element.child(
                                Button::new("update-cancel", t("common:update.cancel"))
                                    .on_click(|_, window, _| window.remove_window()),
                            )
                        })
                        .when(self.check_failed, |element| {
                            element.child(
                                Button::new("update-check-again", t("common:update.checkAgain"))
                                    .on_click(cx.listener(|view, _, _, cx| view.check(cx))),
                            )
                        })
                        .when(
                            update.is_some()
                                && !self.downloading
                                && !self.installing
                                && self.error.is_some(),
                            |element| {
                                element.child(
                                    Button::new("update-retry", t("common:update.retry")).on_click(
                                        cx.listener(|view, _, _, cx| {
                                            view.error = None;
                                            view.download(cx);
                                        }),
                                    ),
                                )
                            },
                        )
                        .when(
                            (update.is_none() && !self.checking) || self.error.is_some(),
                            |element| {
                                element.child(
                                    Button::new("update-ok", t("common:update.ok"))
                                        .primary()
                                        .on_click(|_, window, _| window.remove_window()),
                                )
                            },
                        )
                        .when(
                            update.is_some()
                                && !self.downloading
                                && !self.installing
                                && self.error.is_none()
                                && downloaded,
                            |element| {
                                element.child(
                                    Button::new("update-install", t("common:update.install"))
                                        .primary()
                                        .on_click(cx.listener(|view, _, _, cx| view.install(cx))),
                                )
                            },
                        )
                        .when(
                            update.is_some()
                                && !self.downloading
                                && !self.installing
                                && !downloaded
                                && self.error.is_none(),
                            |element| {
                                element.child(
                                    Button::new("update-download", t("common:update.download"))
                                        .primary()
                                        .on_click(cx.listener(|view, _, _, cx| view.download(cx))),
                                )
                            },
                        ),
                );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(super::material::preferences_surface(cx))
            .text_color(tokens.text.primary)
            .child(kwikpaste_ui::TitleBar::new().title(window_title))
            .child(body)
    }
}

struct UiBus {
    requests: Sender<UiRequest>,
}

impl Global for UiBus {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_update_follows_the_requesting_display_and_reuses_the_same_window() {
        let left = Some(DisplayId::new(10));
        let right = Some(DisplayId::new(20));
        assert_eq!(
            update_placement(left, right, false),
            UpdatePlacement::Center(left)
        );
        assert_eq!(
            update_placement(right, left, true),
            UpdatePlacement::Center(right)
        );
        assert_eq!(update_placement(left, left, false), UpdatePlacement::Raise);
        assert_eq!(
            update_placement(left, None, false),
            UpdatePlacement::Center(left)
        );
    }

    #[test]
    fn asynchronous_update_preserves_the_display_when_release_notes_change_height() {
        let left = Some(DisplayId::new(10));
        assert_eq!(
            update_placement(None, left, true),
            UpdatePlacement::Center(left)
        );
        assert_eq!(update_placement(None, left, false), UpdatePlacement::Raise);
        assert_eq!(
            update_placement(None, None, true),
            UpdatePlacement::Center(None)
        );
    }

    #[test]
    fn release_notes_choose_the_requested_language() {
        let notes = Some("- English\n\n<hr>\n\n- 中文");
        assert_eq!(
            usable_release_notes(notes, i18n::Language::EnUs).as_deref(),
            Some("• English")
        );
        assert_eq!(
            usable_release_notes(notes, i18n::Language::ZhCn).as_deref(),
            Some("• 中文")
        );
    }

    #[test]
    fn release_notes_handle_empty_and_missing_sections() {
        assert_eq!(usable_release_notes(None, i18n::Language::EnUs), None);
        assert_eq!(
            usable_release_notes(Some("  \n\r\n"), i18n::Language::EnUs),
            None
        );
        assert_eq!(
            usable_release_notes(Some("<hr>"), i18n::Language::EnUs),
            None
        );
        assert_eq!(
            usable_release_notes(Some("<hr>"), i18n::Language::ZhCn),
            None
        );
        assert_eq!(
            usable_release_notes(Some("- no separator"), i18n::Language::EnUs).as_deref(),
            Some("• no separator")
        );
        assert_eq!(
            usable_release_notes(Some("Sample notes"), i18n::Language::EnUs),
            None
        );
    }

    #[test]
    fn release_notes_flatten_markdown_without_panicking() {
        let notes = "# 标题\r\n  - **粗体** and `code`\r\n    * nested [链接](https://example.invalid)\r\n\r\n最后一行";
        assert_eq!(
            flatten_release_notes(notes),
            "标题\n  • 粗体 and code\n    • nested 链接\n最后一行"
        );
    }

    #[test]
    fn release_notes_keep_unicode_and_long_lines() {
        let long = "- ".to_owned() + &"很长的说明".repeat(256);
        let flattened = flatten_release_notes(&long);
        assert!(flattened.starts_with("• 很长的说明"));
        assert!(flattened.chars().count() > 256);
        assert_eq!(flatten_release_notes("* 项目 🚀"), "• 项目 🚀");
    }
}
