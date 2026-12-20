//! 建组前先选择任务。测试连接只查询服务器策略，不会创建组或改变本机凭据。
use super::*;
use gpui::{InteractiveElement as _, KeyDownEvent, Role, StatefulInteractiveElement as _, Toggled};

impl RemoteControls {
    fn report_error(&mut self, field: SetupField, message: SharedString) {
        self.setup_error = Some((field, message));
        self.reveal_error.set(true);
    }
}

impl Preferences {
    /// 提交按钮和输入框可能相隔整个同步范围区。定位出错的那一行，不改变范围展开状态。
    fn setup_feedback(
        &self,
        field: SetupField,
        row: AnyElement,
        tokens: &SemanticTokens,
    ) -> AnyElement {
        let Some((target, message)) = &self.remote.setup_error else {
            return row;
        };
        if field != *target {
            return row;
        }
        let panel = div().flex().flex_col().min_w_0().child(row).child(
            div()
                .pb(space(3.))
                .kp_text(TextSize::Xs)
                .text_color(tokens.status.danger.text)
                .child(message.clone()),
        );
        sync_ui::reveal_once(panel, &self.scroll, &self.remote.reveal_error).into_any_element()
    }

    /// 任务卡整块可选，首次点击只选择路径，底部明确确认才开启同步。
    fn remote_task(&self, join: bool, cx: &mut Context<Self>) -> gpui::Div {
        let tokens = theme::semantic(cx);
        let selected = self.remote.joining == join;
        let (id, title, description, icon) = if join {
            (
                "sync.remote.join",
                key("setup.joinTitle"),
                key("setup.joinDescription"),
                IconName::Link,
            )
        } else {
            (
                "sync.remote.create",
                key("setup.createTitle"),
                key("setup.createDescription"),
                IconName::Plus,
            )
        };
        let option = div()
            .id(if join { "remote-join" } else { "remote-create" })
            .role(Role::RadioButton)
            .aria_label(title.clone())
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .aria_position_in_set(if join { 2 } else { 1 })
            .aria_size_of_set(2)
            .flex()
            .flex_col()
            .min_w_0()
            .gap(space(1.))
            .rounded(space(2.5))
            .border_1()
            .p(space(4.))
            .border_color(if selected {
                tokens.accent.solid
            } else {
                tokens.border.default
            })
            .bg(if selected {
                tokens.accent.subtle
            } else {
                tokens.surface.raised
            })
            .when(self.remote.busy.is_none(), |card| {
                card.cursor_pointer()
                    .tab_index(0)
                    .hover(|style| style.border_color(tokens.accent.text))
                    .focus_visible(|style| {
                        style.border_color(tokens.accent.text).bg(tokens.item.hover)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remote.reveal(id);
                        cx.notify();
                    }))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .mb(space(1.))
                    .child(
                        div()
                            .size(space(8.5))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::radius::LG)
                            .bg(tokens.accent.subtle)
                            .child(Icon::new(icon).size(space(5.)).color(tokens.accent.text)),
                    )
                    .child(
                        div()
                            .size(space(4.5))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(tokens.border.strong)
                            .when(selected, |bullet| {
                                bullet
                                    .bg(tokens.accent.solid)
                                    .border_color(tokens.accent.solid)
                                    .child(
                                        Icon::new(IconName::Check)
                                            .size(space(3.))
                                            .color(tokens.text.on_accent),
                                    )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(theme::px_rems(15.))
                    .line_height(space(5.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .child(description),
            );
        div()
            .flex_1()
            .flex_basis(rems(16.))
            .min_w_0()
            .child(self.target_row(id, option.into_any_element(), cx))
    }

    /// 任务、服务器和同步范围按操作顺序排列。被移除或离线时就近说明条件。
    pub(super) fn render_remote_setup(
        &self,
        page: gpui::Div,
        revoked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let offline = self.settings.general.offline_mode;
        let scope = self.remote.setup_scope();
        let remote = &self.settings.sync.remote;
        let joining = self.remote.joining;
        let mut page = page
            .when(revoked, |page| {
                page.child(note_row(
                    true,
                    key("status.revokedHint"),
                    tokens.status.warning.text,
                    tokens,
                ))
            })
            .when(offline, |page| {
                page.child(note_row(
                    true,
                    key("status.offlineMode"),
                    tokens.status.warning.text,
                    tokens,
                ))
            })
            .child(
                div()
                    .id("remote-tasks")
                    .role(Role::RadioGroup)
                    .aria_label(key("setup.action"))
                    .flex()
                    .flex_wrap()
                    .min_w_0()
                    .gap(space(3.))
                    .child(self.remote_task(false, cx))
                    .child(self.remote_task(true, cx)),
            )
            .child(self.setup_server(cx));
        if joining {
            let code = Input::new(&self.remote.code)
                .width(CONTROL_WIDTH)
                .disabled(self.remote.busy.is_some())
                .accessibility_label(key("join.placeholder"));
            let field = setting_row(
                true,
                key("join.title"),
                key("join.description"),
                Some(code.into_any_element()),
                tokens,
            );
            let fields = vec![self.setup_feedback(SetupField::Submit, field, tokens)];
            page = page.child(
                div()
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if !event.keystroke.modifiers.modified()
                            && event.keystroke.key.eq_ignore_ascii_case("enter")
                            && this.remote.code.is_focused(window, cx)
                            && !this.remote.code.composing(window, cx)
                        {
                            cx.stop_propagation();
                            this.submit_remote_setup(Operation::Submit, window, cx);
                        }
                    }))
                    .child(section_block(None, None, fields, tokens)),
            );
        }
        let note = if !scope.settings || !remote.settings {
            key("setup.settingsOff")
        } else if joining {
            key("setup.settingsJoin")
        } else {
            key("setup.settingsOn")
        };
        let upload = if scope.history && remote.full_history {
            key("setup.upload")
        } else {
            key("setup.noUpload")
        };
        let submit = Button::new(
            "remote-submit",
            if joining {
                key("setup.join")
            } else {
                key("setup.create")
            },
        )
        .primary()
        .disabled(self.remote.busy.is_some() || offline)
        .loading(self.remote.busy == Some(Operation::Submit))
        .on_click(cx.listener(|this, _, window, cx| {
            this.submit_remote_setup(Operation::Submit, window, cx)
        }));
        let footer = sync_ui::actions()
            .justify_between()
            .gap(space(3.))
            .child(
                div()
                    .flex_1()
                    .flex_basis(rems(12.))
                    .min_w_0()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .child(format!("{note} {upload}")),
            )
            .child(submit)
            .into_any_element();
        page.child(self.remote_options(scope, None, cx))
            .child(if joining {
                footer
            } else {
                self.setup_feedback(SetupField::Submit, footer, tokens)
            })
            .into_any_element()
    }

    /// 服务器选择留在当前表单中切换，网络检查返回的能力只适用于当前地址和令牌。
    fn setup_server(&self, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let owner = cx.entity().downgrade();
        let busy = self.remote.busy.is_some();
        let official = self.remote.choice == ServerChoice::Official;
        let choice = choices::segmented(
            "remote-server-choice",
            key("server.title"),
            vec![
                ("official".into(), key("server.official")),
                ("selfHost".into(), key("server.selfHost")),
            ],
            Some(if official { "official" } else { "selfHost" }),
            busy,
            Rc::new(move |value, _, cx| {
                let choice = if value == "selfHost" {
                    ServerChoice::SelfHost
                } else {
                    ServerChoice::Official
                };
                let _ = owner.update(cx, |this, cx| {
                    if this.remote.choice != choice {
                        this.remote.choice = choice;
                        this.remote.checked_policy = None;
                        this.remote.setup_error = None;
                        cx.notify();
                    }
                });
            }),
            cx,
        );
        let title = if self.remote.joining {
            key("server.same")
        } else {
            key("server.encrypted")
        };
        let mut rows = vec![setting_row(
            true,
            key("server.title"),
            title,
            Some(choice),
            tokens,
        )];
        if official {
            let text = i18n::t_args(
                "preferences:remoteSync.official.textNote",
                &[("hours", "24")],
            );
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .py(space(3.))
                    .border_t_1()
                    .border_color(tokens.border.divider)
                    .child(info_line(IconName::Type, text, tokens))
                    .child(info_line(
                        IconName::GroupImage,
                        key("official.imageNote"),
                        tokens,
                    ))
                    .into_any_element(),
            );
        } else {
            let guide = Button::new("remote-self-host-guide", key("selfHost.guideOpen"))
                .small()
                .link()
                .with_icon(IconName::ExternalLink)
                .on_click(|_, _, cx| cx.open_url(text::SYNC_SERVER_URL));
            rows.push(setting_row(
                false,
                key("selfHost.guide"),
                key("selfHost.hint"),
                Some(guide.into_any_element()),
                tokens,
            ));
            for (label, description, input, is_url) in [
                (
                    key("selfHost.url"),
                    SharedString::default(),
                    &self.remote.url,
                    true,
                ),
                (
                    key("selfHost.token"),
                    key("selfHost.tokenDescription"),
                    &self.remote.token,
                    false,
                ),
            ] {
                let control = Input::new(input)
                    .width(CONTROL_WIDTH)
                    .disabled(busy)
                    .accessibility_label(label.clone());
                let row = setting_row(
                    false,
                    label,
                    description,
                    Some(control.into_any_element()),
                    tokens,
                );
                rows.push(if is_url {
                    self.setup_feedback(SetupField::Url, row, tokens)
                } else {
                    row
                });
            }
            let check = Button::new("remote-test", key("selfHost.check"))
                .disabled(busy || self.settings.general.offline_mode)
                .loading(self.remote.busy == Some(Operation::Check))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.submit_remote_setup(Operation::Check, window, cx)
                }));
            let mut line = sync_ui::actions().justify_end().pb(space(3.));
            if self.remote.checked_policy.is_some() {
                line = line.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex_basis(rems(9.))
                        .kp_text(TextSize::Sm)
                        .text_color(tokens.status.success.text)
                        .child(key("selfHost.checked")),
                );
            }
            rows.push(self.setup_feedback(
                SetupField::Check,
                line.child(check).into_any_element(),
                tokens,
            ));
        }
        self.target_row(
            "sync.remote.server",
            section_block(None, None, rows, tokens),
            cx,
        )
    }

    /// 错误保留在原表单，不重置地址、令牌、配对码。只有确实入组后才清理临时凭据。
    fn submit_remote_setup(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        if self.remote.busy.is_some() || self.settings.general.offline_mode {
            return;
        }
        let server = match self.remote.choice {
            ServerChoice::Official => RemoteServer::Official,
            ServerChoice::SelfHost => {
                let url = self.remote.url.value(cx).trim().to_owned();
                if url.is_empty() {
                    self.remote
                        .report_error(SetupField::Url, key("selfHost.urlRequired"));
                    self.remote.url.focus(window, cx);
                    cx.notify();
                    return;
                }
                RemoteServer::SelfHost {
                    url,
                    token: self.remote.token.value(cx).trim().to_owned(),
                }
            }
        };
        let joining = self.remote.joining;
        let code = if operation == Operation::Submit && joining {
            let Some(digits) = normalized_code(&self.remote.code.value(cx)) else {
                self.remote
                    .report_error(SetupField::Submit, key("join.invalid"));
                self.remote.code.focus(window, cx);
                self.remote.code.select_all(window, cx);
                cx.notify();
                return;
            };
            Some(digits)
        } else {
            None
        };

        self.remote.setup_error = None;
        self.remote.busy = Some(operation);
        if operation == Operation::Check {
            self.remote.checked_policy = None;
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = if operation == Operation::Check {
                core.check_remote_server(server).await.map(Some)
            } else if let Some(code) = code {
                core.join_remote_group(server, code).await.map(|_| None)
            } else {
                core.create_remote_group(server).await.map(|_| None)
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.remote.busy = None;
                this.remote.state = Some(core.remote_sync_state());
                match result {
                    Ok(Some(policy)) => this.remote.checked_policy = Some(policy),
                    Ok(None) => {
                        this.remote.checked_policy = None;
                        this.remote.token.set_value("", window, cx);
                        this.remote.code.set_value("", window, cx);
                        this.remote.scope_open = false;
                        this.remote.joining = false;
                        if this.tab == super::super::TabId::Sync
                            && this.remote.view == SyncView::Remote
                        {
                            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                        }
                        let message = if joining {
                            key("join.joined")
                        } else {
                            key("setup.created")
                        };
                        toast::show(Toast::success(message), window, cx);
                    }
                    Err(error) => {
                        let field = if operation == Operation::Check {
                            SetupField::Check
                        } else {
                            SetupField::Submit
                        };
                        this.remote.report_error(field, error.to_string().into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// 和 core 一样允许整码粘贴、空格和连字符，不能把其他字符悄悄删除后再加入。
fn normalized_code(input: &str) -> Option<String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (digits.len() == 8 && digits.bytes().all(|c| c.is_ascii_digit())).then_some(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_code_accepts_grouped_paste_and_rejects_other_formats() {
        assert_eq!(normalized_code(" 0020 3456 ").as_deref(), Some("00203456"));
        assert_eq!(normalized_code("0020-3456").as_deref(), Some("00203456"));
        for code in ["", "123456", "12345678a", "123456789", "1234五678"] {
            assert!(normalized_code(code).is_none());
        }
    }
}
