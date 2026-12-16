//! 局域网同步。首页保留本机和已配对设备，附近设备、配对码、地址按需展开。

use chrono::Local;
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, SharedString, Styled as _, Window, div, prelude::FluentBuilder as _,
};
use kwikpaste_core::sync::{DEFAULT_PORT, LanDeviceView, LanNearbyView, LanSyncState, PairTarget};
use kwikpaste_ui::{
    Button, ConfirmSpec, IconName, Input, KpStyled as _, NumberInput, TextInput, confirm,
    theme::{self, SemanticTokens, TextSize, space},
    toast::{self, Toast},
};
use std::{cell::Cell, rc::Rc};

use super::{
    CONTROL_WIDTH, Preferences, format_socket_address, platform_label, row_label, section_block,
    setting_row, sync_ui,
};
use crate::{core_host, i18n};

#[derive(Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Closed,
    Name,
    Addresses,
    PairingCode,
    Nearby,
    Device(String),
    ImageSize,
}

/// 配对与重连使用同一份表单。附近设备按发现时的 ID 配对，不用可能已过时的地址。
struct ConnectionForm {
    nearby: Option<LanNearbyView>,
    address: Option<TextInput>,
    code: Option<TextInput>,
    error: Option<SharedString>,
    pending: Option<gpui::Task<()>>,
    reveal: Rc<Cell<bool>>,
}

#[derive(Default)]
pub(super) struct LanUi {
    panel: Panel,
    form: Option<ConnectionForm>,
}

impl LanUi {
    /// 退出页面时不再留着配对码、提交任务，以及手动填写的地址。
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// 被动配对成功时服务会马上换码，不自动展示新码，也不打断其它操作。
    pub(super) fn paired(&mut self) {
        if self.panel == Panel::PairingCode {
            self.clear();
        }
    }

    /// 搜索可定位到配对码的显示按钮，但不能直接暴露配对码或擅自打开同步。
    fn reveal(&mut self, target: &'static str, images: bool) -> &'static str {
        self.clear();
        self.panel = match target {
            "sync.lan.deviceName" => Panel::Name,
            "sync.lan.addresses" => Panel::Addresses,
            "sync.lan.nearby" => Panel::Nearby,
            "sync.lan.maxImageMb" if !images => return "sync.lan.image",
            "sync.lan.maxImageMb" => Panel::ImageSize,
            _ => Panel::Closed,
        };
        target
    }
}

fn key(name: &str) -> SharedString {
    i18n::t(&format!("preferences:lanSync.{name}"))
}

fn title(name: &str) -> SharedString {
    i18n::t(&format!(
        "preferences:schema.settings.sync.lan.{name}.title"
    ))
}

/// 只有运行中的服务才使用在线数量；启动中的状态和失败分别标色。
fn status(
    enabled: bool,
    state: Option<&LanSyncState>,
    tokens: &SemanticTokens,
) -> (SharedString, Hsla) {
    if !enabled {
        return (key("off"), tokens.text.secondary);
    }
    if let Some(state) = state {
        if state.running {
            if state.addresses.is_empty() && !state.devices.iter().any(|device| device.online) {
                return (key("thisDevice.noAddress"), tokens.status.warning.text);
            }
            let count = state.devices.iter().filter(|device| device.online).count();
            return (
                i18n::t_count("preferences:lanSync.ready", count as i64, &[]),
                tokens.status.success.text,
            );
        }
        if let Some(error) = &state.error {
            return (error.clone().into(), tokens.status.danger.text);
        }
    }
    (key("starting"), tokens.text.secondary)
}

/// 动作栏下面展开的内容共用一条内缩分隔线，长地址、提示和操作在窄窗中自动换行。
fn panel_body(tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(space(2.))
        .py(space(3.))
        .border_t_1()
        .border_color(tokens.border.divider)
        .kp_text(TextSize::Sm)
}

impl Preferences {
    /// 新的搜索命中替换原先展开的面板。上限只在图片同步可用时才有独立输入框。
    pub(super) fn reveal_lan_target(
        &mut self,
        target: &'static str,
        cx: &mut Context<Self>,
    ) -> &'static str {
        let target = self.lan_ui.reveal(target, self.settings.sync.lan.image);
        cx.notify();
        target
    }

    /// Esc 先离开手动输入，再收起所在面板，最后才交给设置窗口。
    pub(super) fn close_lan_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.lan_ui.panel == Panel::Closed {
            return false;
        }
        if self.lan_ui.form.take().is_none() {
            self.lan_ui.clear();
        }
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    /// 同一时间只展开一处，关闭表单会释放输入和未完成操作的视图回调。
    fn toggle_lan_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        let closing = self.lan_ui.panel == panel;
        self.lan_ui.clear();
        if !closing {
            self.lan_ui.panel = panel;
        }
        match self.lan_ui.panel {
            Panel::Name => self.lan_name.focus(window, cx),
            Panel::ImageSize => self.lan_max_image.focus(window, cx),
            _ => window.focus(&self.focus, cx),
        }
        cx.notify();
    }

    /// 首卡始终可用，只有已启动时才允许发起配对。收发选项可在启动之前预设。
    pub(super) fn render_lan_sync(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let enabled = self.settings.sync.lan.enabled;
        let state = self.lan_state.as_ref();
        let (summary, color) = status(enabled, state, tokens);
        let running = state.filter(|state| enabled && state.running);
        let name = state.map_or_else(
            || key("thisDevice.title"),
            |state| state.device_name.clone().into(),
        );
        let editing = self.lan_ui.panel == Panel::Name;
        let edit = Button::icon(
            "lan-edit-name",
            if editing {
                IconName::Check
            } else {
                IconName::Pencil
            },
            if editing {
                i18n::t("common:actions.save")
            } else {
                key("rename")
            },
        )
        .small()
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_lan_panel(Panel::Name, window, cx);
        }));
        let edit = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space(1.))
            .kp_text(TextSize::Xs)
            .text_color(tokens.text.secondary)
            .child(i18n::t("preferences:remoteSync.devices.self"))
            .child(edit);
        let switch = self.render_lan_switch("sync.lan.enabled", enabled, title("enabled"), cx);
        let mut rows = vec![sync_ui::identity(
            IconName::Monitor,
            name,
            Some(edit.into_any_element()),
            summary,
            color,
            self.target_row("sync.lan.enabled", switch, cx),
            tokens,
        )];
        if editing {
            rows.push(
                self.target_row(
                    "sync.lan.deviceName",
                    setting_row(
                        false,
                        title("deviceName"),
                        i18n::t("preferences:remoteSync.deviceNameDescription"),
                        Some(
                            Input::new(&self.lan_name)
                                .accessibility_label(title("deviceName"))
                                .width(CONTROL_WIDTH)
                                .into_any_element(),
                        ),
                        tokens,
                    ),
                    cx,
                ),
            );
        }
        if let Some(state) = running {
            rows.push(self.lan_actions(cx));
            match self.lan_ui.panel {
                Panel::Nearby => rows.push(self.lan_nearby(state, cx)),
                Panel::PairingCode => rows.push(self.lan_code(state, cx)),
                Panel::Addresses => rows.push(lan_addresses(state, tokens)),
                _ => {}
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(space(6.))
            .min_w_0()
            .child(section_block(None, None, rows, tokens))
            .when_some(running, |page, state| {
                page.child(self.lan_devices(state, cx))
            })
            .child(self.lan_content(cx))
            .into_any_element()
    }

    /// 发起配对和让另一台设备配对是相反的方向；本机地址不占用常驻空间。
    fn lan_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let nearby = self.lan_ui.panel == Panel::Nearby;
        let code = self.lan_ui.panel == Panel::PairingCode;
        let addresses = self.lan_ui.panel == Panel::Addresses;
        let add = Button::new("lan-add", key(if nearby { "collapse" } else { "add" }))
            .primary()
            .with_icon(if nearby {
                IconName::Close
            } else {
                IconName::Plus
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_lan_panel(Panel::Nearby, window, cx);
            }));
        let show = Button::new(
            "lan-code-toggle",
            key(if code {
                "pairingCode.hide"
            } else {
                "pairingCode.show"
            }),
        )
        .with_icon(if code {
            IconName::EyeOff
        } else {
            IconName::KeyRound
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_lan_panel(Panel::PairingCode, window, cx);
        }));
        let address = Button::new("lan-addresses", key("thisDevice.addresses"))
            .small()
            .ghost()
            .with_icon(if addresses {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_lan_panel(Panel::Addresses, window, cx);
            }));
        sync_ui::actions()
            .pb(space(3.5))
            .child(self.target_row("sync.lan.nearby", add.into_any_element(), cx))
            .child(self.target_row("sync.lan.pairingCode", show.into_any_element(), cx))
            .child(div().flex_1())
            .child(self.target_row("sync.lan.addresses", address.into_any_element(), cx))
            .into_any_element()
    }

    /// 局域网配对码按剩余尝试次数管理，与远程码的有效期不同。
    fn lan_code(&self, state: &LanSyncState, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let code = state
            .pairing_code
            .as_deref()
            .filter(|code| !code.is_empty());
        let refresh = Button::new("lan-code-refresh", key("pairingCode.refresh"))
            .small()
            .with_icon(IconName::RotateCw)
            .on_click(cx.listener(|_, _, window, cx| {
                let Some(core) = core_host::core(cx).cloned() else {
                    return;
                };
                cx.spawn_in(window, async move |this, cx| {
                    let result = core.refresh_lan_pairing_code().await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        match result {
                            Ok(state) => this.lan_state = Some(state),
                            Err(error) => toast::show(Toast::error(error.to_string()), window, cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }));
        panel_body(tokens)
            .child(
                div()
                    .text_color(if code.is_some() {
                        tokens.text.secondary
                    } else {
                        tokens.status.warning.text
                    })
                    .child(if code.is_some() {
                        i18n::t_count(
                            "preferences:lanSync.pairingCode.hint",
                            i64::from(state.pairing_attempts_left),
                            &[("name", &state.device_name)],
                        )
                    } else {
                        key("pairingCode.exhausted")
                    }),
            )
            .child(
                sync_ui::actions()
                    .when_some(code, |row, code| row.child(sync_ui::code(code, tokens)))
                    .child(refresh),
            )
            .into_any_element()
    }

    /// 附近列表只在主动添加时显示。手动配对入口始终可达；没有结果时补充排查建议。
    fn lan_nearby(&self, state: &LanSyncState, cx: &mut Context<Self>) -> AnyElement {
        if let Some(form) = &self.lan_ui.form {
            return self.lan_form(form, cx);
        }
        let tokens = theme::semantic(cx);
        let mut body = panel_body(tokens).child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(key("nearby.title")),
        );
        if state.nearby.is_empty() {
            body = body.child(
                div()
                    .text_color(tokens.text.secondary)
                    .child(key("nearby.empty")),
            );
            #[cfg(target_os = "windows")]
            {
                body = body.child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .child(key("firewallHint")),
                );
            }
        }
        for (index, device) in state.nearby.iter().enumerate() {
            let details = format!("{} · {}", platform_label(device.platform), device.address);
            let nearby = device.clone();
            let button = Button::new(
                format!("lan-pair-{}", device.id),
                key(if device.compatible {
                    "nearby.pair"
                } else {
                    "nearby.incompatible"
                }),
            )
            .disabled(!device.compatible)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_lan_form(Some(nearby.clone()), None, window, cx);
            }));
            body = body.child(sync_ui::device(
                index == 0,
                device.platform,
                device.name.clone().into(),
                details.into(),
                None,
                Some(button.into_any_element()),
                tokens,
            ));
        }
        let manual = Button::new("lan-manual-pair", key("nearby.manual"))
            .link()
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_lan_form(None, None, window, cx);
            }));
        body.child(
            sync_ui::actions()
                .justify_between()
                .child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .child(key("nearby.hint")),
                )
                .child(manual),
        )
        .into_any_element()
    }

    /// 已配对设备的地址和取消配对收进更多操作。上次在线时间不代表最近同步时间。
    fn lan_devices(&self, state: &LanSyncState, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let mut rows = Vec::new();
        for device in &state.devices {
            let id = device.id.clone();
            let open = matches!(&self.lan_ui.panel, Panel::Device(selected) if *selected == id);
            let more = Button::icon(
                format!("lan-more-{id}"),
                if open {
                    IconName::Close
                } else {
                    IconName::Ellipsis
                },
                i18n::t_args(
                    "preferences:lanSync.devices.manage",
                    &[("name", &device.name)],
                ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_lan_panel(Panel::Device(id.clone()), window, cx);
            }));
            let mut detail = platform_label(device.platform).to_owned();
            if !device.online
                && let Some(time) = device.last_seen_at
            {
                let seen = i18n::t_args(
                    "preferences:lanSync.devices.lastSeen",
                    &[(
                        "time",
                        &time.with_timezone(&Local).format("%m-%d %H:%M").to_string(),
                    )],
                );
                detail.push_str(" · ");
                detail.push_str(&seen);
            }
            rows.push(sync_ui::device(
                rows.is_empty(),
                device.platform,
                device.name.clone().into(),
                detail.into(),
                Some(device.online),
                Some(more.into_any_element()),
                tokens,
            ));
            if open {
                rows.push(self.lan_device_actions(device, cx));
            }
        }
        if rows.is_empty() {
            rows.push(setting_row(
                true,
                key("devices.empty"),
                key("devices.emptyHint"),
                None,
                tokens,
            ));
        }
        let heading = i18n::t_args(
            "preferences:lanSync.devices.titleCount",
            &[("count", &state.devices.len().to_string())],
        );
        self.target_row(
            "sync.lan.devices",
            section_block(Some(heading), None, rows, tokens),
            cx,
        )
    }

    /// 仅离线设备需要重新指定地址。发现列表中的按地址配对需要配对码，这里不需要。
    fn lan_device_actions(&self, device: &LanDeviceView, cx: &mut Context<Self>) -> AnyElement {
        if let Some(form) = &self.lan_ui.form {
            return self.lan_form(form, cx);
        }
        let tokens = theme::semantic(cx);
        let reconnect = device.clone();
        let remove = device.clone();
        let actions =
            sync_ui::actions()
                .justify_end()
                .when(!device.online, |row| {
                    row.child(Button::new("lan-connect", key("connect.manual")).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_lan_form(None, Some(&reconnect), window, cx);
                        }),
                    ))
                })
                .child(
                    Button::new(format!("lan-remove-{}", device.id), key("devices.remove"))
                        .danger_outline()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_lan_device(&remove, window, cx);
                        })),
                );
        panel_body(tokens)
            .child(
                sync_ui::actions()
                    .when_some(device.address.as_ref(), |row, address| {
                        row.child(
                            div()
                                .min_w_0()
                                .kp_mono()
                                .text_color(tokens.text.secondary)
                                .child(address.clone()),
                        )
                    })
                    .child(actions.ml_auto()),
            )
            .into_any_element()
    }

    /// 取消配对之前明确设备和对已接收记录的影响。
    fn remove_lan_device(
        &self,
        device: &LanDeviceView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let id = device.id.clone();
        let title = i18n::t_args(
            "preferences:lanSync.devices.removeConfirmTitle",
            &[("name", &device.name)],
        );
        let answer = confirm(
            ConfirmSpec::new(title)
                .content(key("devices.removeConfirmContent"))
                .ok_text(key("devices.remove"))
                .danger(),
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if !answer.await.unwrap_or(false) {
                return;
            }
            let result = core.remove_lan_device(id.clone()).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let toast = match result {
                    Ok(()) => {
                        if this.lan_ui.panel == Panel::Device(id) {
                            this.lan_ui.clear();
                        }
                        Toast::success(key("devices.removed"))
                    }
                    Err(error) => Toast::error(error.to_string()),
                };
                toast::show(toast, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 只创建本次操作需要的输入框。保留实体直到成功或主动取消，失败后可原地纠错。
    fn open_lan_form(
        &mut self,
        nearby: Option<LanNearbyView>,
        reconnect: Option<&LanDeviceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let address = nearby.is_none().then(|| {
            let placeholder = if reconnect.is_some() {
                "connect.addressPlaceholder"
            } else {
                "pairModal.addressPlaceholder"
            };
            let address = TextInput::new(key(placeholder), window, cx);
            if let Some(last) = reconnect.and_then(|device| device.address.as_ref()) {
                address.set_value(last.clone(), window, cx);
            }
            address
        });
        let code = reconnect
            .is_none()
            .then(|| TextInput::new(key("pairModal.code"), window, cx));
        if let Some(input) = address.as_ref().or(code.as_ref()) {
            input.focus(window, cx);
            input.select_all(window, cx);
        }
        self.lan_ui.form = Some(ConnectionForm {
            nearby,
            address,
            code,
            error: None,
            pending: None,
            reveal: Rc::new(Cell::new(true)),
        });
        cx.notify();
    }

    /// 提交时让 core 校验地址和配对码，窗口中不复刻协议的校验与本地化逻辑。
    fn submit_lan_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self
            .lan_ui
            .form
            .as_mut()
            .filter(|form| form.pending.is_none())
        else {
            return;
        };
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let address = form
            .address
            .as_ref()
            .map(|input| input.value(cx).trim().to_owned());
        if address.as_deref() == Some("") {
            form.error = Some(key("pairModal.addressRequired"));
            form.reveal.set(true);
            cx.notify();
            return;
        }
        let code = form.code.as_ref().map(|input| input.value(cx).to_string());
        let nearby = form.nearby.as_ref().map(|device| device.id.clone());
        form.error = None;
        form.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let (result, success) = if let Some(code) = code {
                let target = nearby.map_or_else(
                    || PairTarget::Address(address.unwrap_or_default()),
                    PairTarget::Device,
                );
                (
                    core.pair_lan_device(target, code).await,
                    "preferences:lanSync.pairedByOther",
                )
            } else {
                (
                    core.connect_lan_device(address.unwrap_or_default()).await,
                    "preferences:lanSync.connect.success",
                )
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(name) => {
                        this.lan_ui.clear();
                        window.focus(&this.focus, cx);
                        toast::show(
                            Toast::success(i18n::t_args(success, &[("name", &name)])),
                            window,
                            cx,
                        );
                    }
                    Err(error) => {
                        if let Some(form) = &mut this.lan_ui.form {
                            form.pending = None;
                            form.error = Some(error.to_string().into());
                            form.reveal.set(true);
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 同一面板处理发现配对、地址配对与重连。手动地址框按回车进入配对码框。
    fn lan_form(&self, form: &ConnectionForm, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let pending = form.pending.is_some();
        let (title, hint, submit) = if form.code.is_some() {
            let title = form.nearby.as_ref().map_or_else(
                || key("pairModal.manualTitle"),
                |device| {
                    i18n::t_args(
                        "preferences:lanSync.pairModal.title",
                        &[("name", &device.name)],
                    )
                },
            );
            (title, key("pairModal.codeHint"), key("pairModal.ok"))
        } else {
            (key("connect.title"), key("connect.hint"), key("connect.ok"))
        };
        let buttons = sync_ui::actions()
            .justify_end()
            .child(
                Button::new("lan-form-cancel", i18n::t("common:actions.cancel"))
                    .disabled(pending)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_lan_panel(window, cx);
                    })),
            )
            .child(
                Button::new("lan-form-submit", submit)
                    .primary()
                    .loading(pending)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_lan_form(window, cx);
                    })),
            );
        let panel = panel_body(tokens)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified()
                    || !event.keystroke.key.eq_ignore_ascii_case("enter")
                {
                    return;
                }
                let Some(form) = &this.lan_ui.form else {
                    return;
                };
                let address = form
                    .address
                    .as_ref()
                    .filter(|input| input.is_focused(window, cx));
                let code = form
                    .code
                    .as_ref()
                    .filter(|input| input.is_focused(window, cx));
                if address
                    .or(code)
                    .is_none_or(|input| input.composing(window, cx))
                {
                    return;
                }
                cx.stop_propagation();
                if let (Some(_), Some(code)) = (address, &form.code) {
                    code.focus(window, cx);
                } else {
                    this.submit_lan_form(window, cx);
                }
            }))
            .child(div().child(row_label(title, hint, tokens)))
            .when_some(form.address.as_ref(), |panel, address| {
                panel.child(
                    Input::new(address)
                        .accessibility_label(key("pairModal.address"))
                        .disabled(pending),
                )
            })
            .when_some(form.code.as_ref(), |panel, code| {
                panel.child(
                    Input::new(code)
                        .accessibility_label(key("pairModal.code"))
                        .disabled(pending),
                )
            })
            .when_some(form.error.as_ref(), |panel, error| {
                panel.child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.status.danger.text)
                        .child(error.clone()),
                )
            })
            .child(buttons);
        sync_ui::reveal_once(panel, &self.scroll, &form.reveal).into_any_element()
    }

    /// 关闭图片只隐藏上限，不重置数值；接收行为独立于发送内容。
    fn lan_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let lan = &self.settings.sync.lan;
        let expanded = self.lan_ui.panel == Panel::ImageSize;
        let mut rows = Vec::new();
        for (path, label, checked) in [
            ("sync.lan.text", "text", lan.text),
            ("sync.lan.image", "image", lan.image),
            (
                "sync.lan.writeClipboard",
                "writeClipboard",
                lan.write_clipboard,
            ),
        ] {
            let description = if label == "writeClipboard" {
                i18n::t("preferences:schema.settings.sync.lan.writeClipboard.description")
            } else {
                SharedString::default()
            };
            let switch = self.render_lan_switch(path, checked, title(label), cx);
            let control = if label == "image" && checked {
                let limit = i18n::t_args(
                    "preferences:lanSync.limit",
                    &[("size", &lan.max_image_mb.to_string())],
                );
                sync_ui::actions()
                    .gap(space(3.))
                    .child(
                        Button::new("lan-image-limit", limit)
                            .small()
                            .ghost()
                            .with_icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_lan_panel(Panel::ImageSize, window, cx);
                            })),
                    )
                    .child(switch)
                    .into_any_element()
            } else {
                switch
            };
            rows.push(self.target_row(
                path,
                setting_row(
                    rows.is_empty(),
                    title(label),
                    description,
                    Some(control),
                    tokens,
                ),
                cx,
            ));
            if label == "image" && checked && expanded {
                let number = NumberInput::new(&self.lan_max_image)
                    .suffix("MB")
                    .width(CONTROL_WIDTH)
                    .accessibility_label(title("maxImageMb"));
                rows.push(self.target_row(
                    "sync.lan.maxImageMb",
                    setting_row(
                        false,
                        title("maxImageMb"),
                        i18n::t("preferences:schema.settings.sync.lan.maxImageMb.description"),
                        Some(number.into_any_element()),
                        tokens,
                    ),
                    cx,
                ));
            }
        }
        section_block(
            Some(i18n::t("preferences:schema.sections.lanContent.title")),
            None,
            rows,
            tokens,
        )
    }
}

/// 每个地址单独占一行，IPv6 保留网卡编号和端口。
fn lan_addresses(state: &LanSyncState, tokens: &SemanticTokens) -> AnyElement {
    let panel = panel_body(tokens);
    if state.addresses.is_empty() {
        return panel.child(key("thisDevice.noAddress")).into_any_element();
    }
    let port = state.port.unwrap_or(DEFAULT_PORT);
    panel
        .child(
            div()
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .child(key("thisDevice.addressHint")),
        )
        .children(
            state
                .addresses
                .iter()
                .map(|address| div().kp_mono().child(format_socket_address(address, port))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_pairing_hides_the_next_code_without_closing_other_panels() {
        let mut ui = LanUi {
            panel: Panel::PairingCode,
            ..Default::default()
        };
        ui.paired();
        assert!(ui.panel == Panel::Closed);
        ui.panel = Panel::Name;
        ui.paired();
        assert!(ui.panel == Panel::Name);
    }

    #[test]
    fn lan_search_reveals_inputs_without_disclosing_a_pairing_code() {
        let mut ui = LanUi {
            panel: Panel::PairingCode,
            ..Default::default()
        };
        assert_eq!(
            ui.reveal("sync.lan.pairingCode", true),
            "sync.lan.pairingCode"
        );
        assert!(ui.panel == Panel::Closed);
        ui.reveal("sync.lan.nearby", false);
        assert!(ui.panel == Panel::Nearby);
        ui.reveal("sync.lan.addresses", false);
        assert!(ui.panel == Panel::Addresses);
        assert_eq!(ui.reveal("sync.lan.maxImageMb", false), "sync.lan.image");
        assert!(ui.panel == Panel::Closed);
        assert_eq!(
            ui.reveal("sync.lan.maxImageMb", true),
            "sync.lan.maxImageMb"
        );
        assert!(ui.panel == Panel::ImageSize);
        ui.clear();
        assert!(ui.panel == Panel::Closed);
    }
}
