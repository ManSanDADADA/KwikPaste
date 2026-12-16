//! 「同步」页：顶部在局域网同步和远程同步之间切换；这里是远程同步那一块和顶部的切换。
//!
//! 远程同步走官方服务器或用户自部署的服务器（同一个服务端程序）。状态来自 core 的
//! `remote_sync_state`，`RemoteSyncChanged` 时刷新；服务器令牌、组密钥都在 core 的本机状态文件里，
//! 这里只在建组 / 加入时把输入框里的地址和令牌交给 core。

mod setup;

use std::{cell::Cell, rc::Rc, time::Duration};

use chrono::{DateTime, Local, Utc};
use gpui::{
    AnyElement, App, Context, Hsla, IntoElement, ParentElement as _, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};
use kwikpaste_core::settings::{RemoteImageQuality, Settings, SettingsDelta};
use kwikpaste_core::sync::{
    RemoteDeviceView, RemoteImages, RemotePolicy, RemoteServer, RemoteServerView, RemoteStatus,
    RemoteSyncState,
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
    editing_name: bool,
    managing: Option<String>,
    busy: Option<Operation>,
    /// 申请发出后用户可能先离页；返回时必须立即撤销，而不是在后台留下有效码。
    discard_invite: bool,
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
            "sync.remote.deviceName" => self.editing_name = true,
            "sync.remote.text"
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
        let controls = Self {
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
            editing_name: false,
            managing: None,
            busy: None,
            discard_invite: false,
        };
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
        if self.remote.managing.take().is_some() || self.remote.editing_name {
            self.remote.editing_name = false;
        } else if self.remote.busy == Some(Operation::Invite)
            || self
                .remote
                .state
                .as_ref()
                .is_some_and(|s| s.pairing.is_some())
        {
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
        let connected = state.status == RemoteStatus::Connected && !offline;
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
        let pairing = state
            .pairing
            .as_ref()
            .filter(|code| !self.remote.discard_invite && code.expires_at > Utc::now());
        let bar = sync_ui::actions()
            .pb(space(3.))
            .when(pairing.is_none(), |bar| {
                bar.child(
                    Button::new("remote-add-device", key("devices.add"))
                        .primary()
                        .with_icon(IconName::Plus)
                        .loading(self.remote.busy == Some(Operation::Invite))
                        .disabled(busy || !connected)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.request_remote_code(window, cx)),
                        ),
                )
            })
            .child(info_line(
                IconName::KeyRound,
                key("server.encrypted"),
                tokens,
            ));
        rows.push(bar.into_any_element());
        if let Some(pairing) = pairing {
            let time = remaining_time(pairing.expires_at, Utc::now());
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
                        key("pairing.validity"),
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
                    &[("time", &local_time(until))],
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
                if self.remote.editing_name {
                    IconName::Close
                } else {
                    IconName::Pencil
                },
                key("devices.editName"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.remote.managing = None;
                this.remote.editing_name = !this.remote.editing_name;
                if this.remote.editing_name {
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
            let name =
                div()
                    .flex()
                    .flex_col()
                    .child(local_row)
                    .when(self.remote.editing_name, |row| {
                        let label =
                            i18n::t("preferences:schema.settings.sync.lan.deviceName.title");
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
                    &[("time", &local_date_time(time))],
                );
                description.push_str(&format!(" · {last}"));
            }
            let open = self.remote.managing.as_deref() == Some(&device.id);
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
                this.remote.editing_name = false;
                this.remote.managing = (!open).then(|| id.clone());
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
        if peers == 0 && state.pairing.is_none() {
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
        let title = if connected && !state.devices.is_empty() {
            i18n::t_args(
                "preferences:remoteSync.devices.titleCount",
                &[("count", &(peers + 1).to_string())],
            )
        } else {
            key("devices.title")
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
            let mut names = Vec::new();
            for (enabled, key_name) in [
                (remote.text, "setup.text"),
                (remote.image && scope.images, "setup.image"),
                (remote.settings && scope.settings, "setup.settings"),
                (remote.full_history && scope.history, "setup.history"),
            ] {
                if enabled {
                    names.push(key(key_name).to_string());
                }
            }
            let summary = if names.is_empty() {
                key("setup.none")
            } else {
                names.join(" · ").into()
            };
            Button::new("remote-scope", summary)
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
            let label = schema_title(name);
            let owner = cx.entity().downgrade();
            let switch = Switch::new(path)
                .accessibility_label(label.clone())
                .checked(checked)
                .disabled(self.remote.busy.is_some())
                .on_change(move |checked, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        if path == "sync.remote.fullHistory" && checked {
                            this.confirm_full_history(scope.meta, window, cx);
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
                None if !scope.meta => key("setup.upload"),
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

    /// 同步历史包含删除操作，不和普通开关一样直接生效。
    fn confirm_full_history(&self, meta: bool, window: &mut Window, cx: &mut Context<Self>) {
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(key("history.confirm"))
                .content(if meta {
                    key("history.impact")
                } else {
                    key("setup.upload")
                })
                .ok_text(key("history.enable")),
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.unwrap_or(false) {
                let _ = this.update(cx, |this, cx| {
                    this.update("sync.remote.fullHistory", json!(true), cx)
                });
            }
        })
        .detach();
    }

    /// 离开远程同步（切到局域网、换页、关窗）时作废正在显示或正在申请的配对码。
    pub(super) fn abandon_remote_code(&mut self, cx: &mut Context<Self>) {
        self.remote.discard_invite = true;
        self.remote.managing = None;
        self.remote.editing_name = false;
        if self.remote.busy == Some(Operation::Invite)
            || self
                .remote
                .state
                .as_mut()
                .and_then(|s| s.pairing.take())
                .is_none()
        {
            return;
        }
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |_, _| {
            if let Err(error) = core.cancel_remote_pairing().await {
                log::warn!("cancel remote pairing code failed: {error:#}");
            }
        })
        .detach();
    }

    /// 即使窗口已经关闭，申请任务也需等服务器返回后撤销本机的邀请。
    fn request_remote_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        if self.remote.busy.is_some() {
            return;
        }
        self.remote.discard_invite = false;
        self.remote.busy = Some(Operation::Invite);
        cx.notify();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = core.request_remote_pairing_code().await;
            let cancel = this
                .update(cx, |this, cx| {
                    this.remote.busy = None;
                    this.remote.state = Some(core.remote_sync_state());
                    let discard = this.remote.discard_invite;
                    if discard && let Some(state) = this.remote.state.as_mut() {
                        state.pairing = None;
                    }
                    cx.notify();
                    discard
                })
                .unwrap_or(true);
            let expiry = match result {
                Ok(_) if cancel => {
                    if let Err(error) = core.cancel_remote_pairing().await {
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
        self.run_remote(window, cx, SharedString::default(), async move |core| {
            core.cancel_remote_pairing().await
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
        self.confirm_remote(
            title,
            key("devices.removeConfirmContent"),
            key("devices.remove"),
            key("devices.removed"),
            window,
            cx,
            async move |core| core.remove_remote_device(device.id).await,
        );
    }

    fn leave_remote_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_remote(
            key("server.leaveConfirmTitle"),
            key("server.leaveConfirmContent"),
            key("server.leave"),
            key("server.left"),
            window,
            cx,
            async move |core| core.leave_remote_group().await,
        );
    }

    /// 先确认再执行一个远程同步操作。
    #[allow(clippy::too_many_arguments)]
    fn confirm_remote(
        &mut self,
        title: SharedString,
        content: SharedString,
        ok: SharedString,
        success: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl AsyncFnOnce(kwikpaste_core::Core) -> kwikpaste_core::Result<()> + 'static,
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
                    this.run_remote(window, cx, success, action);
                });
            })
            .detach();
    }

    /// 在后台执行一个远程同步操作：执行期间按钮不可点，成功时（有文案才）提示，失败时提示原因。
    fn run_remote(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        success: SharedString,
        action: impl AsyncFnOnce(kwikpaste_core::Core) -> kwikpaste_core::Result<()> + 'static,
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
                    this.remote.managing = None;
                    this.remote.state = Some(core.remote_sync_state());
                    match result {
                        Ok(()) if !success.is_empty() => {
                            toast::show(Toast::success(success), window, cx);
                        }
                        Ok(()) => {}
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
                        &[("time", &local_time(time))],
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
                &[("time", &local_time(*until))],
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

fn local_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%H:%M").to_string()
}

fn local_date_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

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
