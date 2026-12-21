//! 「同步」页：顶部在局域网同步和远程同步之间切换；这里是远程同步那一块和顶部的切换。
//!
//! 远程同步走官方服务器或用户自部署的服务器（同一个服务端程序）。状态来自 core 的
//! `remote_sync_state`，`RemoteSyncChanged` 时刷新；服务器令牌、组密钥都在 core 的本机状态文件里，
//! 这里只在建组 / 加入时把输入框里的地址和令牌交给 core。

mod setup;

use std::{cell::Cell, rc::Rc, time::Duration};

use chrono::{DateTime, Utc};
use gpui::{
    AnyElement, App, Context, Hsla, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};
use kwikpaste_core::settings::{RemoteImageQuality, RemoteSync, Settings, SettingsDelta};
use kwikpaste_core::sync::{
    RemoteDeviceView, RemoteImages, RemotePairingCode, RemotePolicy, RemoteServer,
    RemoteServerView, RemoteStatus, RemoteSyncState,
};
use kwikpaste_ui::{
    Button, ConfirmSpec, Icon, IconName, Input, KpStyled as _, NumberInput, NumberInputState,
    Switch, TextInput,
    theme::{self, SemanticTokens, TextSize, space},
    toast::{self, Toast},
};
use serde_json::json;

use super::{
    CONTROL_WIDTH, Preferences, choices, note_row, platform_label, section_block, setting_row,
    sync_ui, text,
};
use crate::{core_host, i18n};

/// 同步页顶部切换的两块。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SyncView {
    #[default]
    Lan,
    Remote,
}

/// 还没加入同步组时选的服务器。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ServerChoice {
    #[default]
    Official,
    SelfHost,
}

/// 连接测试只读；创建和加入会立即启用同步，和设备管理操作互斥。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Check,
    Submit,
    Invite,
    Manage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InviteAction {
    Add,
    PairAgain(u32),
    Disabled(&'static str),
}

/// 满员时仍可更新组内设备的凭据，最终以服务器在加入时校验的设备 ID 为准。
fn invite_action(
    settings: &Settings,
    status: &RemoteStatus,
    device_count: usize,
    limit: Option<u32>,
) -> InviteAction {
    if settings.general.offline_mode {
        return InviteAction::Disabled("devices.addOffline");
    }
    if !settings.sync.remote.enabled {
        return InviteAction::Disabled("devices.addPaused");
    }
    if *status != RemoteStatus::Connected {
        return InviteAction::Disabled("devices.addDisconnected");
    }
    match limit {
        Some(0 | 1) => InviteAction::Disabled("devices.single"),
        Some(max) if device_count >= max as usize => InviteAction::PairAgain(max),
        _ => InviteAction::Add,
    }
}

/// 设备区同一时间只展开一处：本机改名，或某台设备的操作。
#[derive(Clone, PartialEq, Eq)]
enum DevicePanel {
    Name,
    Device(String),
}

/// 缺少地址时定位到地址框，不跳到相隔数行的连接测试按钮。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupField {
    Url,
    Check,
    Submit,
}

/// 预览、实际设置和搜索使用相同的服务端能力，不覆盖设备上保存的选项。
#[derive(Clone, Copy)]
struct Scope {
    images: bool,
    settings: bool,
    custom_images: bool,
    meta: bool,
    history: bool,
}

impl Scope {
    fn new(self_host: bool, policy: Option<&RemotePolicy>) -> Self {
        let images = policy.is_none_or(|p| p.images != RemoteImages::Off);
        Self {
            images,
            settings: policy.is_none_or(|p| p.settings),
            custom_images: self_host && images && policy.is_none_or(|p| p.image_compress.is_none()),
            meta: policy.is_none_or(|p| p.meta),
            history: self_host && policy.is_none_or(|p| p.history),
        }
    }

    /// 建组前即使收起设置，也要看得出本机会发哪些内容。筛选本身不是一种内容。
    fn summary(self, remote: &RemoteSync) -> SharedString {
        let image = remote.image && self.images;
        let items = remote.text || image;
        let mut names = Vec::new();
        for (enabled, key_name) in [
            (remote.text, "setup.text"),
            (image, "setup.image"),
            (items && remote.only_favorites_or_grouped, "setup.filtered"),
            (
                items && remote.full_history && self.history,
                "setup.history",
            ),
            (remote.settings && self.settings, "setup.settings"),
        ] {
            if enabled {
                names.push(key(key_name).to_string());
            }
        }
        if names.is_empty() {
            return key("setup.none");
        }
        names.join(" · ").into()
    }

    /// 没有任何可发送的记录类型时，不提示用户即将上传历史。
    fn upload_note(self, remote: &RemoteSync) -> SharedString {
        if !self.history || !remote.full_history || !(remote.text || self.images && remote.image) {
            return key("setup.noUpload");
        }
        history_impact(false, remote.only_favorites_or_grouped)
    }

    /// 开启历史或扩大已连接同步组的历史范围会补传已有记录。
    fn confirms_history(
        self,
        remote: &RemoteSync,
        configured: bool,
        path: &str,
        checked: bool,
    ) -> bool {
        self.history
            && match path {
                "sync.remote.fullHistory" => checked,
                "sync.remote.onlyFavoritesOrGrouped" => {
                    configured && remote.full_history && !checked
                }
                _ => false,
            }
    }
}

/// 开启历史、扩大范围前按用户确认后的范围说明影响。
fn history_impact(meta: bool, filtered: bool) -> SharedString {
    key(match (meta, filtered) {
        (true, true) => "history.filteredImpact",
        (true, false) => "history.impact",
        (false, true) => "setup.uploadFiltered",
        (false, false) => "setup.upload",
    })
}

/// 被移出后 core 保留服务器名供用户辨认，但凭据已经移除，只能重新建组或加入。
fn current_server(state: &RemoteSyncState) -> Option<&RemoteServerView> {
    state
        .server
        .as_ref()
        .filter(|_| state.status != RemoteStatus::Revoked)
}

/// 远程同步的输入控件与界面状态，随偏好窗口存活。
pub(super) struct RemoteControls {
    pub(super) state: Option<RemoteSyncState>,
    pub(super) view: SyncView,
    choice: ServerChoice,
    url: TextInput,
    token: TextInput,
    max_image: NumberInputState,
    joining: bool,
    code: TextInput,
    scope_open: bool,
    checked_policy: Option<RemotePolicy>,
    setup_error: Option<(SetupField, SharedString)>,
    reveal_error: Rc<Cell<bool>>,
    panel: Option<DevicePanel>,
    busy: Option<Operation>,
    /// 用户离开了远程同步页：显示着的码不再显示（core 撤销完成前状态里可能还有）。
    discard_invite: bool,
    /// 申请配对码途中按了 Esc：返回的码直接撤销，即使还停在这一页。
    invite_cancelled: bool,
}

impl RemoteControls {
    /// 搜索结果与同步范围共用条件；尚未建组时也能预先配置同步选项。
    pub(super) fn searchable_rows(&self) -> Vec<&'static str> {
        let Some(state) = self.state.as_ref() else {
            return vec![];
        };
        let mut result = vec![
            "sync.remote.server",
            "sync.remote.text",
            "sync.remote.onlyFavoritesOrGrouped",
            "sync.remote.writeClipboard",
        ];
        let scope = if let Some(server) = current_server(state) {
            result.extend(["sync.remote.deviceName", "sync.remote.devices"]);
            Scope::new(
                matches!(server, RemoteServerView::SelfHost { .. }),
                state.policy.as_ref(),
            )
        } else {
            result.extend(["sync.remote.create", "sync.remote.join"]);
            self.setup_scope()
        };
        if scope.images {
            result.push("sync.remote.image");
        }
        if scope.settings {
            result.push("sync.remote.settings");
        }
        if scope.custom_images {
            result.extend(["sync.remote.imageQuality", "sync.remote.maxImageMb"]);
        }
        if scope.history {
            result.push("sync.remote.fullHistory");
        }
        result
    }

    /// 搜索只切换表单和展开项，绝不提交网络请求。
    pub(super) fn reveal(&mut self, target: &str) {
        if self.busy.is_some() {
            return;
        }
        match target {
            "sync.remote.create" | "sync.remote.join" => {
                self.joining = target == "sync.remote.join";
                self.setup_error = None;
            }
            "sync.remote.deviceName" => self.panel = Some(DevicePanel::Name),
            "sync.remote.text"
            | "sync.remote.onlyFavoritesOrGrouped"
            | "sync.remote.writeClipboard"
            | "sync.remote.image"
            | "sync.remote.imageQuality"
            | "sync.remote.maxImageMb"
            | "sync.remote.settings"
            | "sync.remote.fullHistory" => self.scope_open = true,
            _ => {}
        }
    }

    fn setup_scope(&self) -> Scope {
        Scope::new(
            self.choice == ServerChoice::SelfHost,
            self.checked_policy.as_ref(),
        )
    }

    /// 本机申请、没有因离页作废的配对码，可能刚过期。
    fn own_pairing(&self) -> Option<&RemotePairingCode> {
        self.state
            .as_ref()?
            .pairing
            .as_ref()
            .filter(|_| !self.discard_invite)
    }

    /// 界面上显示着的配对码：连接卡片、设备空状态和 Esc 用同一个判断。
    fn visible_pairing(&self) -> Option<&RemotePairingCode> {
        self.own_pairing()
            .filter(|pairing| pairing.expires_at > Utc::now())
    }

    /// 被移出后表单停在原来的服务器上：自部署的地址填回去（令牌要重新输入），免得误在官方服务器上建组。
    fn prefill_revoked(&mut self, window: &mut Window, cx: &mut App) {
        let Some(RemoteServerView::SelfHost { url }) = self
            .state
            .as_ref()
            .filter(|state| state.status == RemoteStatus::Revoked)
            .and_then(|state| state.server.clone())
        else {
            return;
        };
        self.choice = ServerChoice::SelfHost;
        self.url.set_value(url, window, cx);
    }

    pub(super) fn new(
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) -> (Self, Vec<Subscription>) {
        let state = core_host::core(cx).map(|core| core.remote_sync_state());
        let url = TextInput::new(key("selfHost.urlPlaceholder"), window, cx);
        let token = TextInput::new_masked(key("selfHost.tokenPlaceholder"), window, cx);
        let code = TextInput::new(key("join.placeholder"), window, cx);
        let max_image = NumberInputState::new(
            u64::from(settings.sync.remote.max_image_mb),
            kwikpaste_core::settings::LAN_SYNC_MAX_IMAGE_MB_MIN.into(),
            kwikpaste_core::settings::LAN_SYNC_MAX_IMAGE_MB_MAX.into(),
            window,
            cx,
        );
        let mut subscriptions = vec![max_image.on_commit(window, cx, |this, value, _, cx| {
            this.update("sync.remote.maxImageMb", json!(value), cx);
        })];
        for input in [&url, &token] {
            subscriptions.push(input.on_change(cx, |this, _, cx| {
                this.remote.checked_policy = None;
                this.remote.setup_error = None;
                cx.notify();
            }));
        }
        subscriptions.push(code.on_change(cx, |this, _, cx| {
            if matches!(this.remote.setup_error, Some((SetupField::Submit, _))) {
                this.remote.setup_error = None;
                cx.notify();
            }
        }));
        // 已经加入同步组时打开页面，直接停在远程同步。
        let view = if state.as_ref().is_some_and(|state| state.server.is_some()) {
            SyncView::Remote
        } else {
            SyncView::Lan
        };
        let mut controls = Self {
            state,
            view,
            choice: ServerChoice::Official,
            url,
            token,
            max_image,
            joining: false,
            code,
            scope_open: false,
            checked_policy: None,
            setup_error: None,
            reveal_error: Rc::default(),
            panel: None,
            busy: None,
            discard_invite: false,
            invite_cancelled: false,
        };
        controls.prefill_revoked(window, cx);
        (controls, subscriptions)
    }

    pub(super) fn sync(
        &self,
        settings: &Settings,
        delta: &SettingsDelta,
        window: &mut Window,
        cx: &mut App,
    ) {
        if delta.touches("sync.remote.maxImageMb") {
            self.max_image
                .set_value(u64::from(settings.sync.remote.max_image_mb), window, cx);
        }
    }

    /// 关窗前提交正在编辑的图片上限：数字框只在失焦或回车时保存。
    pub(super) fn commit_if_focused(&self, window: &Window, cx: &mut App) {
        self.max_image.commit_if_focused(window, cx);
    }

    pub(super) fn relabel(&self, window: &mut Window, cx: &mut App) {
        self.code
            .set_placeholder(key("join.placeholder"), window, cx);
        self.url
            .set_placeholder(key("selfHost.urlPlaceholder"), window, cx);
        self.token
            .set_placeholder(key("selfHost.tokenPlaceholder"), window, cx);
    }
}

impl Preferences {
    /// 过期的本机邀请就地提示。刚被移出时把原来的服务器填回表单。
    pub(super) fn refresh_remote_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx) else {
            return;
        };
        let next = core.remote_sync_state();
        let expired = self
            .remote
            .own_pairing()
            .is_some_and(|pairing| next.pairing.is_none() && pairing.expires_at <= Utc::now());
        let revoked = next.status == RemoteStatus::Revoked
            && self
                .remote
                .state
                .as_ref()
                .is_none_or(|state| state.status != RemoteStatus::Revoked);
        self.remote.state = Some(next);
        if revoked {
            self.remote.prefill_revoked(window, cx);
        }
        if expired {
            toast::show(Toast::warning(key("pairing.expired")), window, cx);
        }
        cx.notify();
    }

    /// 重新配对不会新增设备，用 core 的邀请结果区分成功和被另一台设备换码。
    pub(super) fn remote_pairing_ended(
        &mut self,
        device_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remote.discard_invite || !self.remote_page_open() {
            return;
        }
        let notice = match device_id {
            Some(id) => {
                let name = core_host::core(cx)
                    .and_then(|core| {
                        core.remote_sync_state()
                            .devices
                            .into_iter()
                            .find(|d| d.id == id)
                    })
                    .map(|device| device.name);
                let message = name.map_or_else(
                    || key("pairing.paired"),
                    |name| {
                        i18n::t_args("preferences:remoteSync.pairing.joined", &[("name", &name)])
                    },
                );
                Toast::success(message)
            }
            None => Toast::warning(key("pairing.replaced")),
        };
        toast::show(notice, window, cx);
    }

    /// 远程同步页正显示着、开着同步：申请配对码返回时码才留下。
    fn remote_page_open(&self) -> bool {
        self.tab == super::TabId::Sync
            && self.remote.view == SyncView::Remote
            && self.search_query.trim().is_empty()
            && self.settings.sync.remote.enabled
            && !self.settings.general.offline_mode
    }

    /// 整个同步页：顶部切换，下面是局域网同步或远程同步。
    pub(super) fn set_sync_view(&mut self, view: SyncView, cx: &mut Context<Self>) {
        if view != self.remote.view {
            match view {
                SyncView::Lan => self.abandon_remote_code(cx),
                SyncView::Remote => self.lan_ui.clear(),
            }
        }
        self.remote.view = view;
        cx.notify();
    }

    pub(super) fn sync_tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        self.page_tabs(
            [
                ("sync-view-lan", key("views.lan")),
                ("sync-view-remote", key("views.remote")),
            ],
            usize::from(self.remote.view == SyncView::Remote),
            cx,
        )
    }

    pub(super) fn render_sync_page(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.remote.view {
            SyncView::Lan => self.render_lan_sync(cx),
            SyncView::Remote => self.render_remote_sync(cx),
        }
    }

    /// Esc 优先关闭当前设备操作、作废邀请或收起建组预览，最后才关闭偏好窗口。
    pub(super) fn close_remote_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.remote.panel.take().is_none() {
            if self.remote.busy == Some(Operation::Invite)
                || self.remote.visible_pairing().is_some()
            {
                self.remote.invite_cancelled = self.remote.busy == Some(Operation::Invite);
                self.abandon_remote_code(cx);
            } else if self.remote.scope_open
                && self
                    .remote
                    .state
                    .as_ref()
                    .and_then(current_server)
                    .is_none()
            {
                self.remote.scope_open = false;
            } else {
                return false;
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    /// 连接信息与配对操作置顶；退出同步组始终远离常用设置。
    fn render_remote_sync(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let page = div().flex().flex_col().min_w_0().gap(space(6.));
        let Some(state) = self.remote.state.as_ref() else {
            return self.target_row(
                "sync.remote.enabled",
                note_row(true, key("starting"), tokens.text.muted, tokens),
                cx,
            );
        };
        let Some(server) = current_server(state) else {
            return self.render_remote_setup(page, state.status == RemoteStatus::Revoked, cx);
        };
        let self_host = matches!(server, RemoteServerView::SelfHost { .. });
        let scope = Scope::new(self_host, state.policy.as_ref());
        let leave = Button::new("remote-leave", key("server.leave"))
            .danger_outline()
            .disabled(self.remote.busy.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.leave_remote_group(window, cx)));
        page.child(self.remote_connection(state, server, cx))
            .child(self.remote_devices(state, cx))
            .child(self.remote_options(scope, Some(state), cx))
            .child(sync_ui::actions().child(leave))
            .into_any_element()
    }

    /// 离线模式、暂停、连接失败和额度限制分别反馈；断开时不允许发起无人应答的邀请。
    fn remote_connection(
        &self,
        state: &RemoteSyncState,
        server: &RemoteServerView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let offline = self.settings.general.offline_mode;
        let busy = self.remote.busy.is_some();
        let (title, icon) = match server {
            RemoteServerView::Official => (key("server.official"), IconName::Globe),
            RemoteServerView::SelfHost { .. } => (key("server.selfHost"), IconName::Settings2),
        };
        let (status, color) = if offline {
            (key("status.offlineMode"), tokens.status.warning.text)
        } else {
            remote_status(state, tokens)
        };
        let owner = cx.entity().downgrade();
        let switch = Switch::new("sync.remote.enabled")
            .accessibility_label(schema_title("enabled"))
            .checked(self.settings.sync.remote.enabled)
            .disabled(busy)
            .on_change(move |checked, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if !checked {
                        this.abandon_remote_code(cx);
                    }
                    this.update("sync.remote.enabled", json!(checked), cx);
                });
            });
        let mut rows = vec![self.target_row(
            "sync.remote.enabled",
            sync_ui::identity(
                icon,
                title,
                None,
                status,
                color,
                switch.into_any_element(),
                tokens,
            ),
            cx,
        )];
        if let RemoteServerView::SelfHost { url } = server {
            rows.push(
                div()
                    .min_w_0()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .pb(space(2.))
                    .child(url.clone())
                    .into_any_element(),
            );
        }
        let pairing = self.remote.visible_pairing();
        let action = invite_action(
            &self.settings,
            &state.status,
            state.devices.len(),
            state.policy.as_ref().map(|policy| policy.max_devices),
        );
        let (label, icon) = match action {
            InviteAction::PairAgain(_) => (key("devices.pairAgain"), IconName::Link),
            _ => (key("devices.add"), IconName::Plus),
        };
        let info = match action {
            InviteAction::Add => info_line(IconName::KeyRound, key("server.encrypted"), tokens),
            InviteAction::Disabled(reason) => info_line(IconName::Info, key(reason), tokens),
            InviteAction::PairAgain(max) => info_line(
                IconName::Info,
                i18n::t_args(
                    "preferences:remoteSync.devices.full",
                    &[("max", &max.to_string())],
                ),
                tokens,
            ),
        };
        let bar = sync_ui::actions()
            .pb(space(3.))
            .when(pairing.is_none(), |bar| {
                bar.child(
                    Button::new("remote-add-device", label)
                        .primary()
                        .with_icon(icon)
                        .loading(self.remote.busy == Some(Operation::Invite))
                        .disabled(busy || matches!(action, InviteAction::Disabled(_)))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.request_remote_code(window, cx)),
                        ),
                )
            })
            .child(info);
        rows.push(bar.into_any_element());
        if state.status == RemoteStatus::ServerTokenInvalid {
            rows.push(note_row(
                false,
                key("status.serverTokenHint"),
                tokens.status.warning.text,
                tokens,
            ));
        }
        if let Some(pairing) = pairing {
            let time = remaining_time(pairing.expires_at, Utc::now());
            let validity = match server {
                RemoteServerView::Official => key("pairing.validity"),
                RemoteServerView::SelfHost { .. } => key("pairing.validitySelfHost"),
            };
            let cancel = Button::new("remote-code-cancel", key("pairing.cancel"))
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.cancel_remote_code(window, cx)));
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .py(space(3.))
                    .min_w_0()
                    .border_t_1()
                    .border_color(tokens.border.divider)
                    .child(div().flex().child(super::row_label(
                        key("pairing.instructions"),
                        validity,
                        tokens,
                    )))
                    .child(
                        sync_ui::actions()
                            .child(sync_ui::code(&pairing.code, tokens))
                            .child(
                                div()
                                    .kp_text(TextSize::Xs)
                                    .text_color(tokens.text.secondary)
                                    .child(i18n::t_args(
                                        "preferences:remoteSync.pairing.remaining",
                                        &[("time", &time)],
                                    )),
                            )
                            .child(div().ml_auto().child(cancel)),
                    )
                    .into_any_element(),
            );
        }
        if let Some(until) = state.image_quota_until {
            rows.push(note_row(
                false,
                i18n::t_args(
                    "preferences:remoteSync.status.imageQuota",
                    &[("time", &sync_ui::time_label(until, Utc::now()))],
                ),
                tokens.status.warning.text,
                tokens,
            ));
        }
        self.target_row(
            "sync.remote.server",
            section_block(None, None, rows, tokens),
            cx,
        )
    }

    /// 本机永远排在首位；只显示最后一次已知的其他设备，暂停时不把缓存误报为在线。
    fn remote_devices(&self, state: &RemoteSyncState, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let connected = state.status == RemoteStatus::Connected;
        let editing = self.remote.panel == Some(DevicePanel::Name);
        let mut rows = Vec::new();
        let local = state.devices.iter().find(|device| device.is_self);
        let platform = local
            .map(|device| device.platform)
            .or_else(|| self.lan_state.as_ref().map(|lan| lan.platform));
        if let Some(platform) = platform {
            let local_name = self
                .lan_state
                .as_ref()
                .map(|lan| lan.device_name.clone())
                .or_else(|| local.map(|device| device.name.clone()))
                .unwrap_or_default();
            let edit = Button::icon(
                "remote-edit-device",
                if editing {
                    IconName::Close
                } else {
                    IconName::Pencil
                },
                key("devices.editName"),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.remote.panel = (!editing).then_some(DevicePanel::Name);
                if !editing {
                    this.lan_name.focus(window, cx);
                }
                cx.notify();
            }));
            let local_row = sync_ui::device(
                true,
                platform,
                local_name.into(),
                format!("{} · {}", platform_label(platform), key("devices.self")).into(),
                None,
                Some(edit.into_any_element()),
                tokens,
            );
            let name = div()
                .flex()
                .flex_col()
                .child(local_row)
                .when(editing, |row| {
                    let label = i18n::t("preferences:schema.settings.sync.lan.deviceName.title");
                    row.child(setting_row(
                        false,
                        label.clone(),
                        key("deviceNameDescription"),
                        Some(
                            Input::new(&self.lan_name)
                                .width(CONTROL_WIDTH)
                                .accessibility_label(label)
                                .into_any_element(),
                        ),
                        tokens,
                    ))
                });
            rows.push(self.target_row("sync.remote.deviceName", name.into_any_element(), cx));
        }
        let mut peers = 0;
        for device in state.devices.iter().filter(|device| !device.is_self) {
            peers += 1;
            let mut description = platform_label(device.platform).to_owned();
            if !connected {
                description.push_str(&format!(" · {}", key("devices.unknown")));
            } else if !device.online
                && let Some(time) = device.last_seen_at
            {
                let last = i18n::t_args(
                    "preferences:lanSync.devices.lastSeen",
                    &[("time", &sync_ui::time_label(time, Utc::now()))],
                );
                description.push_str(&format!(" · {last}"));
            }
            let open =
                matches!(&self.remote.panel, Some(DevicePanel::Device(id)) if *id == device.id);
            let id = device.id.clone();
            let more = Button::icon(
                format!("remote-manage-{id}"),
                if open {
                    IconName::Close
                } else {
                    IconName::Ellipsis
                },
                i18n::t_args(
                    "preferences:remoteSync.devices.more",
                    &[("name", &device.name)],
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remote.panel = (!open).then(|| DevicePanel::Device(id.clone()));
                cx.notify();
            }));
            rows.push(sync_ui::device(
                rows.is_empty(),
                device.platform,
                device.name.clone().into(),
                description.into(),
                connected.then_some(device.online),
                Some(more.into_any_element()),
                tokens,
            ));
            if open {
                let device = device.clone();
                let remove = Button::new(
                    format!("remote-remove-{}", device.id),
                    key("devices.remove"),
                )
                .danger_outline()
                .small()
                .disabled(self.remote.busy.is_some() || !connected)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.remove_remote_device(device.clone(), window, cx)
                }));
                rows.push(
                    sync_ui::actions()
                        .justify_end()
                        .pb(space(3.))
                        .child(remove)
                        .into_any_element(),
                );
            }
        }
        if peers == 0
            && self.remote.visible_pairing().is_none()
            && state.policy.as_ref().is_none_or(|p| p.max_devices > 1)
        {
            let message = if connected && !state.devices.is_empty() {
                key("devices.alone")
            } else {
                key("devices.unavailable")
            };
            rows.push(note_row(
                rows.is_empty(),
                message,
                tokens.text.secondary,
                tokens,
            ));
        }
        let title = match state.policy.as_ref() {
            Some(policy) if connected && !state.devices.is_empty() => i18n::t_args(
                "preferences:remoteSync.devices.titleCount",
                &[
                    ("count", &(peers + 1).to_string()),
                    ("max", &policy.max_devices.to_string()),
                ],
            ),
            _ => key("devices.title"),
        };
        self.target_row(
            "sync.remote.devices",
            section_block(Some(title), None, rows, tokens),
            cx,
        )
    }

    /// 建组前和建组后共享设置行。图片子项随父开关收起，服务器强制转码时隐藏本地参数。
    fn remote_options(
        &self,
        scope: Scope,
        state: Option<&RemoteSyncState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let remote = &self.settings.sync.remote;
        let title = i18n::t("preferences:schema.sections.lanContent.title");
        let action = state.is_none().then(|| {
            Button::new("remote-scope", scope.summary(remote))
                .ghost()
                .small()
                .with_icon(if self.remote.scope_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.remote.scope_open = !this.remote.scope_open;
                    cx.notify();
                }))
                .into_any_element()
        });
        if state.is_none() && !self.remote.scope_open {
            return section_block(Some(title), action, vec![], tokens);
        }
        let policy = state
            .and_then(|state| state.policy.as_ref())
            .or(self.remote.checked_policy.as_ref());
        let official = state.map_or(self.remote.choice == ServerChoice::Official, |state| {
            matches!(state.server, Some(RemoteServerView::Official))
        });
        let text_info = if official && state.is_some() {
            let hours = policy.map_or(Some(24), |p| p.text_retention_hours);
            hours.map_or_else(SharedString::default, |hours| {
                i18n::t_args(
                    "preferences:remoteSync.official.textNote",
                    &[("hours", &hours.to_string())],
                )
            })
        } else {
            SharedString::default()
        };
        let toggle = |path: &'static str, name: &str, checked, description: SharedString| {
            let label = if name == "fullHistory" && remote.only_favorites_or_grouped {
                key("history.filteredTitle")
            } else {
                schema_title(name)
            };
            let configured = state.is_some();
            let owner = cx.entity().downgrade();
            let switch = Switch::new(path)
                .accessibility_label(label.clone())
                .checked(checked)
                .disabled(self.remote.busy.is_some())
                .on_change(move |checked, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        if scope.confirms_history(
                            &this.settings.sync.remote,
                            configured,
                            path,
                            checked,
                        ) {
                            this.confirm_history_change(path, checked, scope.meta, window, cx);
                        } else {
                            this.update(path, json!(checked), cx);
                        }
                    });
                });
            self.target_row(
                path,
                setting_row(
                    path == "sync.remote.text",
                    label,
                    description,
                    Some(switch.into_any_element()),
                    tokens,
                ),
                cx,
            )
        };
        let mut rows = vec![toggle("sync.remote.text", "text", remote.text, text_info)];
        if scope.images {
            let info = if official && state.is_some() {
                key("official.imageNote")
            } else {
                SharedString::default()
            };
            rows.push(toggle("sync.remote.image", "image", remote.image, info));
        }
        if scope.custom_images && remote.image {
            let max = NumberInput::new(&self.remote.max_image)
                .suffix("MB")
                .width(CONTROL_WIDTH)
                .disabled(self.remote.busy.is_some())
                .accessibility_label(schema_title("maxImageMb"));
            rows.push(self.target_row(
                "sync.remote.maxImageMb",
                setting_row(
                    false,
                    schema_title("maxImageMb"),
                    i18n::t("preferences:schema.settings.sync.lan.maxImageMb.description"),
                    Some(max.into_any_element()),
                    tokens,
                ),
                cx,
            ));
            let entity = cx.entity().downgrade();
            let quality = match remote.image_quality {
                RemoteImageQuality::Original => "original",
                RemoteImageQuality::High => "high",
                RemoteImageQuality::Saver => "saver",
            };
            let options = ["original", "high", "saver"]
                .into_iter()
                .map(|value| {
                    let path = format!(
                        "preferences:schema.settings.sync.remote.imageQuality.options.{value}"
                    );
                    (value.into(), i18n::t(&path))
                })
                .collect();
            let quality_choice = choices::segmented(
                "remote-image-quality",
                schema_title("imageQuality"),
                options,
                Some(quality),
                self.remote.busy.is_some(),
                Rc::new(move |value, _, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.update("sync.remote.imageQuality", json!(value), cx);
                    });
                }),
                cx,
            );
            rows.push(self.target_row(
                "sync.remote.imageQuality",
                setting_row(
                    false,
                    schema_title("imageQuality"),
                    i18n::t("preferences:schema.settings.sync.remote.imageQuality.description"),
                    Some(quality_choice),
                    tokens,
                ),
                cx,
            ));
        }
        rows.push(toggle(
            "sync.remote.onlyFavoritesOrGrouped",
            "onlyFavoritesOrGrouped",
            remote.only_favorites_or_grouped,
            i18n::t("preferences:schema.settings.sync.remote.onlyFavoritesOrGrouped.description"),
        ));
        if scope.settings {
            rows.push(toggle(
                "sync.remote.settings",
                "settings",
                remote.settings,
                i18n::t("preferences:schema.settings.sync.remote.settings.description"),
            ));
        }
        if scope.history {
            let info = match state.and_then(|state| state.history_upload) {
                Some((done, total)) => i18n::t_args(
                    "preferences:remoteSync.historyUploading",
                    &[("done", &done.to_string()), ("total", &total.to_string())],
                ),
                None if !scope.meta || remote.only_favorites_or_grouped => {
                    history_impact(scope.meta, remote.only_favorites_or_grouped)
                }
                None => i18n::t("preferences:schema.settings.sync.remote.fullHistory.description"),
            };
            rows.push(toggle(
                "sync.remote.fullHistory",
                "fullHistory",
                remote.full_history,
                info,
            ));
        }
        rows.push(toggle(
            "sync.remote.writeClipboard",
            "writeClipboard",
            remote.write_clipboard,
            i18n::t("preferences:schema.settings.sync.lan.writeClipboard.description"),
        ));
        section_block(Some(title), action, rows, tokens)
    }

    /// 开启历史同步或取消已有历史的筛选会触发补传，确认后才提交对应开关。
    fn confirm_history_change(
        &self,
        path: &'static str,
        checked: bool,
        meta: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filtered = checked && self.settings.sync.remote.only_favorites_or_grouped;
        let title = if !checked {
            key("history.expandConfirm")
        } else if filtered {
            key("history.filteredConfirm")
        } else {
            key("history.confirm")
        };
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(title)
                .content(history_impact(meta, filtered))
                .ok_text(key(if checked {
                    "history.enable"
                } else {
                    "history.expand"
                })),
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.unwrap_or(false) {
                let _ = this.update(cx, |this, cx| this.update(path, json!(checked), cx));
            }
        })
        .detach();
    }

    /// 离开远程同步（切到局域网、换页、关窗）时作废正在显示或正在申请的配对码。
    pub(super) fn abandon_remote_code(&mut self, cx: &mut Context<Self>) {
        self.remote.discard_invite = true;
        self.remote.panel = None;
        if self.remote.busy == Some(Operation::Invite) {
            return;
        }
        let Some(invitation) = self.remote.state.as_mut().and_then(|s| s.pairing.take()) else {
            return;
        };
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |_, _| {
            if let Err(error) = core.cancel_remote_invitation(invitation).await {
                log::warn!("cancel remote pairing code failed: {error:#}");
            }
        })
        .detach();
    }

    /// 即使窗口已经关闭，申请任务也需等服务器返回后撤销本机的邀请；离页后又回来了就留下，按过 Esc 不留。
    fn request_remote_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        if self.remote.busy.is_some() {
            return;
        }
        self.remote.discard_invite = false;
        self.remote.invite_cancelled = false;
        self.remote.busy = Some(Operation::Invite);
        cx.notify();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = core.request_remote_pairing_code().await;
            let cancel = this
                .update(cx, |this, cx| {
                    this.remote.busy = None;
                    this.remote.state = Some(core.remote_sync_state());
                    let discard = this.remote.invite_cancelled || !this.remote_page_open();
                    this.remote.discard_invite = discard;
                    if discard && let Some(state) = this.remote.state.as_mut() {
                        state.pairing = None;
                    }
                    cx.notify();
                    discard
                })
                .unwrap_or(true);
            let expiry = match result {
                Ok(invitation) if cancel => {
                    if let Err(error) = core.cancel_remote_invitation(invitation).await {
                        log::warn!("cancel remote pairing code failed: {error:#}");
                    }
                    return;
                }
                Ok(code) => code.expires_at,
                Err(error) => {
                    if !cancel {
                        let _ = handle.update(cx, |_, window, cx| {
                            toast::show(Toast::error(error.to_string()), window, cx)
                        });
                    }
                    return;
                }
            };
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let active = this
                    .update(cx, |this, cx| {
                        let current = this
                            .remote
                            .state
                            .as_ref()
                            .and_then(|state| state.pairing.as_ref());
                        if this.remote.discard_invite
                            || current.is_none_or(|pairing| pairing.expires_at != expiry)
                        {
                            return false;
                        }
                        cx.notify();
                        expiry > Utc::now()
                    })
                    .unwrap_or(false);
                if !active {
                    return;
                }
            }
        })
        .detach();
    }

    fn cancel_remote_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(invitation) = self.remote.own_pairing().cloned() else {
            return;
        };
        self.run_remote(window, cx, async move |core| {
            core.cancel_remote_invitation(invitation).await?;
            Ok(None)
        });
    }

    fn remove_remote_device(
        &mut self,
        device: RemoteDeviceView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = i18n::t_args(
            "preferences:remoteSync.devices.removeConfirmTitle",
            &[("name", &device.name)],
        );
        let removed = key("devices.removed");
        self.confirm_remote(
            title,
            key("devices.removeConfirmContent"),
            key("devices.remove"),
            window,
            cx,
            async move |core| {
                core.remove_remote_device(device.id).await?;
                Ok(Some(Toast::success(removed)))
            },
        );
    }

    fn leave_remote_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (left, left_locally) = (key("server.left"), key("server.leftLocally"));
        self.confirm_remote(
            key("server.leaveConfirmTitle"),
            key("server.leaveConfirmContent"),
            key("server.leave"),
            window,
            cx,
            async move |core| {
                Ok(Some(if core.leave_remote_group().await? {
                    Toast::success(left)
                } else {
                    Toast::warning(left_locally)
                }))
            },
        );
    }

    /// 先确认再执行一个远程同步操作。
    fn confirm_remote(
        &mut self,
        title: SharedString,
        content: SharedString,
        ok: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl AsyncFnOnce(kwikpaste_core::Core) -> kwikpaste_core::Result<Option<Toast>>
        + 'static,
    ) {
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(title)
                .content(content)
                .ok_text(ok)
                .danger(),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let _ = entity.update_in(cx, |this, window, cx| {
                    this.run_remote(window, cx, action);
                });
            })
            .detach();
    }

    /// 在后台执行一个远程同步操作：执行期间按钮不可点，成功时显示操作给出的提示，失败时提示原因。
    /// 结束后不在组里了（退出）时，设备区和建组预览都收起。
    fn run_remote(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl AsyncFnOnce(kwikpaste_core::Core) -> kwikpaste_core::Result<Option<Toast>>
        + 'static,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        if self.remote.busy.is_some() {
            return;
        }
        self.remote.busy = Some(Operation::Manage);
        cx.notify();
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let result = action(core.clone()).await;
                let _ = entity.update_in(cx, |this, window, cx| {
                    this.remote.busy = None;
                    this.remote.panel = None;
                    this.remote.state = Some(core.remote_sync_state());
                    if this
                        .remote
                        .state
                        .as_ref()
                        .and_then(current_server)
                        .is_none()
                    {
                        this.remote.scope_open = false;
                    }
                    match result {
                        Ok(Some(notice)) => toast::show(notice, window, cx),
                        Ok(None) => {}
                        Err(error) => toast::show(Toast::error(error.to_string()), window, cx),
                    }
                    cx.notify();
                });
            })
            .detach();
    }
}

/// 剩余有效时间从绝对截止时间重算，切换窗口或休眠不会延长有效期。
fn remaining_time(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = ((expires_at - now).num_milliseconds().max(0) + 999) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn info_line(icon: IconName, text: SharedString, tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(space(2.))
        .child(
            Icon::new(icon)
                .size(rems(0.9375))
                .color(tokens.text.secondary),
        )
        .child(
            div()
                .min_w_0()
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .child(text),
        )
}

/// 状态行的文字和颜色。
fn remote_status(state: &RemoteSyncState, tokens: &SemanticTokens) -> (SharedString, Hsla) {
    match &state.status {
        RemoteStatus::NotConfigured | RemoteStatus::Paused => {
            (key("status.paused"), tokens.text.muted)
        }
        RemoteStatus::Connecting => (key("status.connecting"), tokens.text.muted),
        RemoteStatus::Connected => (
            state.last_sync_at.map_or_else(
                || key("status.connected"),
                |time| {
                    i18n::t_args(
                        "preferences:remoteSync.status.connectedAt",
                        &[("time", &sync_ui::time_label(time, Utc::now()))],
                    )
                },
            ),
            tokens.status.success.text,
        ),
        RemoteStatus::Offline { message } => (
            i18n::t_args(
                "preferences:remoteSync.status.offline",
                &[("reason", message)],
            ),
            tokens.status.danger.text,
        ),
        RemoteStatus::RateLimited { until } => (
            i18n::t_args(
                "preferences:remoteSync.status.rateLimited",
                &[("time", &sync_ui::time_label(*until, Utc::now()))],
            ),
            tokens.status.warning.text,
        ),
        RemoteStatus::Revoked => (key("status.revoked"), tokens.status.danger.text),
        RemoteStatus::ServerTokenInvalid => (key("status.serverToken"), tokens.status.danger.text),
        RemoteStatus::Incompatible { message } => {
            (message.clone().into(), tokens.status.danger.text)
        }
    }
}

fn key(name: &str) -> SharedString {
    i18n::t(&format!("preferences:remoteSync.{name}"))
}

fn schema_title(name: &str) -> SharedString {
    i18n::t(&format!(
        "preferences:schema.settings.sync.remote.{name}.title"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_group_accepts_existing_devices_only_while_connected() {
        let mut settings = Settings::default();
        settings.sync.remote.enabled = true;
        let connected = RemoteStatus::Connected;
        assert_eq!(
            invite_action(&settings, &connected, 1, Some(2)),
            InviteAction::Add
        );
        assert_eq!(
            invite_action(&settings, &connected, 2, Some(2)),
            InviteAction::PairAgain(2)
        );
        assert!(matches!(
            invite_action(&settings, &RemoteStatus::Connecting, 2, Some(2)),
            InviteAction::Disabled(_)
        ));
        settings.sync.remote.enabled = false;
        assert_eq!(
            invite_action(&settings, &connected, 2, Some(2)),
            InviteAction::Disabled("devices.addPaused")
        );
        settings.general.offline_mode = true;
        assert_eq!(
            invite_action(&settings, &connected, 2, Some(2)),
            InviteAction::Disabled("devices.addOffline")
        );
    }

    #[test]
    fn setup_summary_and_confirmations_respect_outgoing_history_filter() {
        let hosted = Scope::new(true, None);
        let official = Scope::new(false, None);
        let filter = "sync.remote.onlyFavoritesOrGrouped";
        let mut remote = RemoteSync {
            full_history: true,
            only_favorites_or_grouped: true,
            ..Default::default()
        };
        assert!(
            hosted
                .summary(&remote)
                .contains(key("setup.filtered").as_ref())
        );
        assert_eq!(hosted.upload_note(&remote), key("setup.uploadFiltered"));
        assert_eq!(official.upload_note(&remote), key("setup.noUpload"));
        assert!(!official.confirms_history(&remote, true, filter, false));
        assert!(hosted.confirms_history(&remote, true, filter, false));
        assert!(!hosted.confirms_history(&remote, false, filter, false));
        assert!(!hosted.confirms_history(&remote, true, filter, true));

        remote.text = false;
        remote.image = false;
        assert_eq!(hosted.summary(&remote), key("setup.settings"));
        assert_eq!(hosted.upload_note(&remote), key("setup.noUpload"));
        remote.settings = false;
        assert_eq!(hosted.summary(&remote), key("setup.none"));
        remote.full_history = false;
        assert!(!hosted.confirms_history(&remote, true, filter, false));
        assert!(hosted.confirms_history(&remote, false, "sync.remote.fullHistory", true));
    }

    #[test]
    fn countdown_rounds_up_and_never_goes_negative() {
        let now = Utc::now();
        for (ms, expected) in [
            (300000, "5:00"),
            (59999, "1:00"),
            (1, "0:01"),
            (-20, "0:00"),
        ] {
            assert_eq!(
                remaining_time(now + chrono::Duration::milliseconds(ms), now),
                expected
            );
        }
    }

    #[test]
    fn forced_compression_and_server_limits_override_local_controls() {
        let mut policy = RemotePolicy {
            history: false,
            meta: false,
            settings: false,
            text_retention_hours: None,
            images: RemoteImages::Live,
            image_max_bytes: 2048,
            max_entry_bytes: 4096,
            image_compress: Some(kwikpaste_core::sync::RemoteImageCompress {
                max_side: 512,
                quality: 80,
            }),
            max_devices: 2,
        };
        let scope = Scope::new(true, Some(&policy));
        assert!(scope.images);
        assert!(!scope.custom_images && !scope.settings && !scope.history);
        policy.image_compress = None;
        policy.history = true;
        assert!(Scope::new(true, Some(&policy)).custom_images);
        assert!(!Scope::new(false, Some(&policy)).history);
        policy.images = RemoteImages::Off;
        assert!(!Scope::new(true, Some(&policy)).custom_images);
    }
}
