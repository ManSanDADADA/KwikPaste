//! 微信输入法同步那一页的设置：配对状态、同组设备和三个收发开关。
//!
//! 状态来自 core 的 `wetype_state`（扩展进程上报的快照），`WeTypeChanged` 时整页重绘。

use gpui::{
    AnyElement, Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div,
};
use kwikpaste_core::WeTypeState;
use kwikpaste_ui::{
    Button, DialogSpec, Input, KpStyled as _, TextInput, form_dialog,
    theme::{self, TextSize, space},
    toast::{self, Toast},
};

use super::{Preferences, note_row, section_block, setting_row};
use crate::{core_host, i18n};

impl Preferences {
    /// 配对进度和设备状态一起展示，收发选项独立成组。
    pub(super) fn render_wetype(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tokens = theme::semantic(cx);
        let state = core_host::core(cx)
            .map(|core| core.wetype_state())
            .unwrap_or_default();
        let entity = cx.entity().downgrade();
        let mut rows = Vec::new();

        if !state.running {
            rows.push(note_row(
                true,
                i18n::t("preferences:extensions.wetype.starting"),
                tokens.text.muted,
                tokens,
            ));
        } else if state.paired {
            let unpair = {
                let entity = entity.clone();
                Button::new(
                    "wetype-unpair",
                    i18n::t("preferences:extensions.wetype.unpair"),
                )
                .on_click(move |_, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| this.unpair_wetype(window, cx));
                    }
                })
            };
            rows.push(setting_row(
                true,
                i18n::t("preferences:extensions.wetype.paired"),
                i18n::t_args(
                    "preferences:extensions.wetype.pairedDescription",
                    &[("name", &state.self_name)],
                ),
                Some(unpair.into_any_element()),
                tokens,
            ));
            // 设备组里也有本机自己，列表只显示其它设备。
            let names: Vec<&str> = state
                .devices
                .iter()
                .map(|d| d.name.as_str())
                .filter(|name| *name != state.self_name)
                .collect();
            if !names.is_empty() {
                rows.push(setting_row(
                    false,
                    i18n::t("preferences:extensions.wetype.devices"),
                    names
                        .join(&i18n::t("preferences:extensions.wetype.deviceSeparator"))
                        .into(),
                    None,
                    tokens,
                ));
            }
        } else {
            let pair = Button::new("wetype-pair", i18n::t("preferences:extensions.wetype.pair"))
                .on_click(move |_, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| this.open_wetype_pair_dialog(window, cx));
                    }
                });
            rows.push(setting_row(
                true,
                i18n::t("preferences:extensions.wetype.notPaired"),
                i18n::t("preferences:extensions.wetype.notPairedDescription"),
                Some(pair.into_any_element()),
                tokens,
            ));
        }
        if state.paired
            && core_host::core(cx).is_some_and(|core| core.wetype_official_client_active())
        {
            rows.push(note_row(
                false,
                i18n::t("preferences:extensions.wetype.coexist"),
                tokens.text.muted,
                tokens,
            ));
        }
        if let Some(error) = state.error.as_deref().filter(|_| state.running) {
            let (text, transient) = error_text(error);
            let color = if transient {
                tokens.text.muted
            } else {
                tokens.status.danger.solid
            };
            rows.push(note_row(false, text, color, tokens));
        }

        let pairing = section_block(
            Some(i18n::t("preferences:extensions.wetype.pairingGroup")),
            None,
            vec![self.target_row(
                "extensions.wetype.pair",
                div().flex().flex_col().children(rows).into_any_element(),
                cx,
            )],
            tokens,
        );
        let mut transfers = Vec::new();
        let options = &self.settings.extensions.wetype;
        for (path, key, checked) in [
            ("extensions.wetype.sendText", "sendText", options.send_text),
            (
                "extensions.wetype.sendImage",
                "sendImage",
                options.send_image,
            ),
            (
                "extensions.wetype.sendSensitive",
                "sendSensitive",
                options.send_sensitive,
            ),
            (
                "extensions.wetype.writeClipboard",
                "writeClipboard",
                options.write_clipboard,
            ),
        ] {
            let title = i18n::t(&format!("preferences:extensions.wetype.{key}"));
            let row = setting_row(
                transfers.is_empty(),
                title.clone(),
                match key {
                    "sendSensitive" => {
                        i18n::t("preferences:extensions.wetype.sendSensitiveDescription")
                    }
                    _ => SharedString::default(),
                },
                Some(self.render_lan_switch(path, checked, title, cx)),
                tokens,
            );
            transfers.push(self.target_row(path, row, cx));
        }
        vec![
            pairing,
            section_block(
                Some(i18n::t("preferences:schema.sections.lanContent.title")),
                None,
                transfers,
                tokens,
            ),
        ]
    }

    /// 输入手机上显示的 6 位配对码；配对最多等 90 秒，结果用 toast 告知。
    fn open_wetype_pair_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let code = TextInput::new(
            i18n::t("preferences:extensions.wetype.codePlaceholder"),
            window,
            cx,
        );
        let content = code.clone();
        let answer = form_dialog(
            DialogSpec::new(i18n::t("preferences:extensions.wetype.pairTitle"))
                .ok_text(i18n::t("preferences:extensions.wetype.pair"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| {
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(div().kp_text(TextSize::Sm).child(i18n::t(
                        "preferences:extensions.wetype.notPairedDescription",
                    )))
                    .child(Input::new(&content))
                    .into_any_element()
            },
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let value = cx
                    .update(|_, cx| code.value(cx).trim().to_owned())
                    .unwrap_or_default();
                let result = core.wetype_pair(value).await;
                let _ = entity.update_in(cx, |_, window, cx| {
                    let toast = match result {
                        Ok(()) => {
                            Toast::success(i18n::t("preferences:extensions.wetype.pairedToast"))
                        }
                        Err(error) => Toast::error(error_text(&error.to_string()).0),
                    };
                    toast::show(toast, window, cx);
                });
            })
            .detach();
    }

    /// 只清除本机身份；SDK 退不出设备组，提示用户到手机上移除这台电脑。
    fn unpair_wetype(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let WeTypeState { self_name, .. } = core.wetype_state();
        let answer = form_dialog(
            DialogSpec::new(i18n::t("preferences:extensions.wetype.unpairTitle"))
                .ok_text(i18n::t("preferences:extensions.wetype.unpair"))
                .cancel_text(i18n::t("common:actions.cancel"))
                .danger(),
            move |_, _| {
                div()
                    .kp_text(TextSize::Sm)
                    .child(i18n::t_args(
                        "preferences:extensions.wetype.unpairContent",
                        &[("name", &self_name)],
                    ))
                    .into_any_element()
            },
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                if let Err(error) = core.wetype_unpair().await {
                    let _ = entity.update_in(cx, |_, window, cx| {
                        toast::show(Toast::error(error_text(&error.to_string()).0), window, cx);
                    });
                }
            })
            .detach();
    }
}

/// 扩展和 SDK 报的是英文技术错误：归成几类本地化提示，认不出的原样显示。
/// 第二项为真表示网络这类会自动重试的临时故障，界面用次要色而不是报错色。
fn error_text(raw: &str) -> (SharedString, bool) {
    let Some((kind, transient)) = error_kind(raw) else {
        return (raw.to_owned().into(), false);
    };
    let key = format!("preferences:extensions.wetype.errors.{kind}");
    (i18n::t_args(&key, &[("detail", raw)]), transient)
}

/// 按 wx-ime-sdk 与宿主的错误原文分类；JOIN 是协议命令 31。
fn error_kind(raw: &str) -> Option<(&'static str, bool)> {
    let has = |parts: &[&str]| parts.iter().any(|part| raw.contains(part));
    if has(&[
        "COS download exceeds limit",
        "unsupported clipboard message type",
        "clipboard source is not a group member",
    ]) {
        Some(("rejected", true))
    } else if has(&[
        "transport failed",
        "HTTP status",
        "timed out waiting",
        "outcome is unknown",
    ]) {
        Some(("network", true))
    } else if has(&[
        "command 31 rejected",
        "pairing code",
        "invalid protocol value",
    ]) {
        Some(("code", false))
    } else if has(&["pairing timed out"]) {
        Some(("timeout", false))
    } else if has(&[
        "process stopped",
        "process is not",
        "events disconnected",
        "queue unavailable",
    ]) {
        Some(("restarting", true))
    } else if has(&["already pending"]) {
        Some(("busy", false))
    } else if has(&["rejected with status"]) {
        Some(("service", false))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::error_kind;

    #[test]
    fn sdk_errors_map_to_localized_kinds() {
        assert_eq!(
            error_kind("control transport failed"),
            Some(("network", true))
        );
        assert_eq!(
            error_kind("command 31 rejected with status -2"),
            Some(("code", false))
        );
        assert_eq!(
            error_kind("command 36 rejected with status -2"),
            Some(("service", false))
        );
        assert_eq!(
            error_kind("WeType pairing timed out"),
            Some(("timeout", false))
        );
        assert_eq!(
            error_kind("invalid argument: COS download exceeds limit"),
            Some(("rejected", true))
        );
        assert_eq!(error_kind("identity state format invalid"), None);
    }
}
