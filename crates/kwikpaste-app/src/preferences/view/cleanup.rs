//! 可能减少记录的设置先合并、预演、确认，最后才写入。手动清理与设置保存不能并发。

use super::*;
use kwikpaste_core::{clipboard::CleanupPreview, settings::History};
use serde_json::Value;

const HISTORY: &str = "clipboard.history";
const HISTORY_FIELDS: [(&str, &str); 5] = [
    ("history.retention", "clipboard.history.retention"),
    ("history.maxCount", "clipboard.history.maxCount"),
    ("localData.storageLimit", "clipboard.history.storageLimitMb"),
    (
        "localData.storageLimitAction",
        "clipboard.history.storageLimitAction",
    ),
    ("history.rules", "clipboard.history.rules"),
];

#[derive(Default)]
pub(super) struct Changes {
    pub(super) data_offset: gpui::Point<gpui::Pixels>,
    draft: Option<(History, Value)>,
    debounce: Option<gpui::Task<()>>,
    running: Option<&'static str>,
    failures: Vec<SaveFailure>,
    close_on_success: bool,
}

struct SaveFailure {
    patch: Value,
    message: SharedString,
    reveal: Rc<Cell<bool>>,
}

impl Changes {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn pending(&self) -> bool {
        self.busy() || self.draft.is_some()
    }

    pub(super) fn action_label(&self, id: &str, label: SharedString) -> SharedString {
        if self.running == Some(id) {
            i18n::t("preferences:maintenance.working")
        } else {
            label
        }
    }
}

/// 只比较 patch 中的叶子。一次重试可以包含多个字段，但不能覆盖用户随后作出的更改。
fn overlaps(a: &Value, b: &Value) -> bool {
    match (a.as_object(), b.as_object()) {
        (Some(left), Some(right)) => left
            .iter()
            .any(|(key, value)| right.get(key).is_some_and(|other| overlaps(value, other))),
        _ => true,
    }
}

/// 与落盘使用相同的深度合并语义，特别是保留时长的值与单位。
fn candidate_history(base: &History, patch: &Value) -> serde_json::Result<History> {
    let current = serde_json::to_value(base)?;
    serde_json::from_value(values::merge(
        current,
        patch["clipboard"]["history"].clone(),
    ))
}

fn cleanup_confirm(preview: &CleanupPreview, save: bool) -> ConfirmSpec {
    let title = if save {
        "preferences:cleanupConfirm.title"
    } else {
        "preferences:maintenance.confirmTitle"
    };
    let ok = if save {
        "preferences:cleanupConfirm.ok"
    } else {
        "preferences:schema.settings.history.cleanupStatus.controlLabel"
    };
    let breakdown = [
        ("preferences:cleanupConfirm.expired", preview.expired),
        ("preferences:cleanupConfirm.overCount", preview.over_count),
        (
            "preferences:cleanupConfirm.overStorage",
            preview.over_storage,
        ),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .map(|(key, count)| i18n::t_args(key, &[("count", &count.to_string())]).to_string())
    .collect::<Vec<_>>()
    .join(" · ");
    let freed = i18n::t_args(
        "preferences:cleanupConfirm.freed",
        &[("size", &text::format_bytes(preview.freed_bytes))],
    );
    let mut protected = i18n::t("preferences:cleanupConfirm.content").to_string();
    if preview.storage_blocked {
        protected.push('\n');
        protected.push_str(&i18n::t("preferences:cleanupStatus.storageBlocked"));
    }
    ConfirmSpec::new(i18n::t_count(title, preview.removed as i64, &[]))
        .content(format!("{breakdown}\n{freed}\n\n{protected}"))
        .ok_text(i18n::t(ok))
        .cancel_text(i18n::t("common:actions.cancel"))
        .danger()
}

fn error_label(label: &str, err: impl std::fmt::Display) -> SharedString {
    i18n::t_args(
        "commands:error",
        &[("label", &i18n::t(label)), ("message", &err.to_string())],
    )
}

/// 写盘失败只展示用户能采取的措施，配置路径和内部调用上下文留在日志。
fn save_error(error: kwikpaste_core::AppError) -> SharedString {
    log::warn!("preferences update failed: {error:#}");
    if let kwikpaste_core::AppError::Other(source) = &error
        && let Some(io) = source.downcast_ref::<std::io::Error>()
    {
        use std::io::ErrorKind;
        return i18n::t(match io.kind() {
            ErrorKind::PermissionDenied
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::IsADirectory => "preferences:saveError.permission",
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "preferences:saveError.full",
            _ => "preferences:saveError.write",
        });
    }
    error_label("commands:labels.saveSettings", error)
}

impl Preferences {
    /// 在设置行呈现最近实际删除记录的时间与数量，异常状态优先。
    pub(super) fn cleanup_description(&self, description: SharedString, cx: &App) -> SharedString {
        let Some(core) = core_host::core(cx) else {
            return description;
        };
        let status = core.cleanup_status();
        let line = if status.auto_cleanup_paused {
            i18n::t("preferences:maintenance.paused")
        } else if status
            .storage
            .is_some_and(|storage| storage.cleanup_blocked)
        {
            i18n::t("preferences:cleanupStatus.storageBlocked")
        } else if let Some(last) = status.last_run {
            let time = last.finished_at.with_timezone(&chrono::Local);
            let display = if time.date_naive() == chrono::Local::now().date_naive() {
                i18n::t_args(
                    "preferences:cleanupStatus.today",
                    &[("time", &time.format("%H:%M").to_string())],
                )
            } else {
                time.format("%Y-%m-%d %H:%M").to_string().into()
            };
            i18n::t_args(
                "preferences:cleanupStatus.lastRun",
                &[("time", &display), ("count", &last.removed.to_string())],
            )
        } else {
            i18n::t("preferences:cleanupStatus.never")
        };
        format!("{line}\n{description}").into()
    }

    /// 确认框关闭后统一处理清空或按类别清理的完成状态，期间不接受第二次清理。
    pub(super) fn clear_confirmed(
        &mut self,
        scope: Option<ClearScope>,
        favorites: bool,
        pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        if self.changes.pending() {
            return;
        }
        self.changes.running = Some(if scope.is_some() {
            "overview.clear"
        } else {
            "localData.clearHistory"
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = if let Some(scope) = scope {
                core.clear_items_in_scope(scope).await
            } else {
                core.clear_items(favorites, pinned).await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.changes.running = None;
                let toast = match result {
                    Ok(0) => empty_toast(),
                    Ok(count) => Toast::success(i18n::t_count(
                        "preferences:overview.clear.done",
                        count as i64,
                        &[],
                    )),
                    Err(error) => {
                        Toast::error(error_label("commands:labels.clearClipboardItems", error))
                    }
                };
                toast::show(toast, window, cx);
                this.refresh_storage_overview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 数字框按失焦提交。关窗事件本身不会分发失焦，先等编辑完成并取得必要的确认。
    pub(super) fn prepare_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.changes.busy() {
            return false;
        }
        let history = &self.settings.clipboard.history;
        let editing = [
            ("history.retention.value", history.retention.value),
            ("history.maxCount", history.max_count),
            ("localData.storageLimit", history.storage_limit_mb),
        ]
        .into_iter()
        .any(|(id, saved)| {
            self.number_inputs.get(id).is_some_and(|state| {
                state.is_focused(window, cx) && state.clamped(cx) != u64::from(saved)
            })
        });
        self.commit_focused_input(window, cx);
        if editing || self.changes.pending() {
            self.changes.close_on_success = true;
            return false;
        }
        self.abandon_remote_code(cx);
        true
    }

    /// 普通设置直接写入；历史设置的所有来源共用一条预演路径，包括规则排序、开关及删除。
    pub(super) fn apply_patch(&mut self, patch: Value, cx: &mut Context<Self>) {
        if self.tab == TabId::Appearance {
            self.design
                .remember(self.settings.json(), self.appearance_section, &patch);
        }
        let Some(core) = core_host::core(cx).cloned() else {
            let merged = values::merge(values::to_json(&self.settings), patch);
            if let Ok(settings) = serde_json::from_value(merged) {
                self.settings = values::Snapshot::new(settings);
            }
            cx.notify();
            return;
        };
        let history = values::get(&patch, HISTORY).is_some();
        if history
            && (self.changes.busy()
                || (self.changes.draft.is_none()
                    && !self.changes.close_on_success
                    && candidate_history(&self.settings.clipboard.history, &patch)
                        .is_ok_and(|next| next == self.settings.clipboard.history)))
        {
            return;
        }
        self.changes
            .failures
            .retain(|issue| !overlaps(&issue.patch, &patch));
        if history {
            let (base, merged) = match self.changes.draft.take() {
                Some((base, previous)) => (base, values::merge(previous, patch)),
                None => (self.settings.clipboard.history.clone(), patch),
            };
            self.changes.draft = Some((base, merged));
            let handle = self.window_handle;
            // 接收同一轮由回车、失焦、切换单位引起的提交，旧任务随覆盖取消。
            self.changes.debounce = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.preview_history(window, cx));
                });
            }));
            cx.notify();
            return;
        }
        let handle = self.window_handle;
        cx.spawn(
            async move |this, cx| match core.update_settings(patch.clone()).await {
                Ok(_) => {
                    let _ = this.update(cx, |this, cx| {
                        this.settings = values::Snapshot::new(core.settings());
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.sync_settings(&SettingsDelta::from_patch(&patch), window, cx);
                            this.show_save_failure(patch, save_error(error), window, cx);
                        });
                    });
                }
            },
        )
        .detach();
    }

    /// 从原始快照预演，不用当前显示值覆盖尚未提交的字段。
    fn preview_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((base, patch)) = self.changes.draft.take() else {
            return;
        };
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let candidate = match candidate_history(&base, &patch) {
            Ok(history) => history,
            Err(error) => {
                self.changes.close_on_success = false;
                self.show_save_failure(
                    patch,
                    error_label("commands:labels.previewHistoryCleanup", error),
                    window,
                    cx,
                );
                return;
            }
        };
        if candidate == base {
            self.finish_history(&patch, true, window, cx);
            return;
        }
        self.changes.running = Some(HISTORY);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let preview = match core.preview_cleanup(candidate.clone()).await {
                Ok(preview) => preview,
                Err(error) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.changes.running = None;
                        this.changes.close_on_success = false;
                        this.show_save_failure(
                            patch,
                            error_label("commands:labels.previewHistoryCleanup", error),
                            window,
                            cx,
                        );
                    });
                    return;
                }
            };
            if preview.removed > 0 {
                let Ok(answer) = this.update_in(cx, |_, window, cx| {
                    kwikpaste_ui::confirm(cleanup_confirm(&preview, true), window, cx)
                }) else {
                    return;
                };
                if !answer.await.unwrap_or(false) {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.finish_history(&patch, false, window, cx)
                    });
                    return;
                }
            }
            let result = core.apply_reviewed_history(base, candidate).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_history(&patch, matches!(result, Ok(true)), window, cx);
                if matches!(result, Ok(false)) {
                    toast::show(
                        Toast::error(i18n::t("preferences:maintenance.changed")),
                        window,
                        cx,
                    );
                }
                if let Err(error) = result {
                    this.show_save_failure(patch, save_error(error), window, cx);
                }
            });
        })
        .detach();
    }

    /// 取消时只复原参与本次预演的行，其他页面正在编辑的内容保持原样。
    fn finish_history(
        &mut self,
        patch: &Value,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.changes.running = None;
        let delta = SettingsDelta::from_patch(patch);
        self.sync_settings(&delta, window, cx);
        if std::mem::take(&mut self.changes.close_on_success) && saved {
            self.abandon_remote_code(cx);
            cx.defer_in(window, |_, window, _| window.remove_window());
        } else if !saved {
            if self.tab != TabId::Data || !self.search_query.is_empty() {
                let offset = if self.tab == TabId::Data {
                    self.scroll.offset()
                } else {
                    self.changes.data_offset
                };
                self.navigate_to(TabId::Data, None, window, cx);
                self.scroll.set_offset(offset);
            }
            if self.settings_detail.is_none()
                && let Some(&(id, _)) = HISTORY_FIELDS.iter().find(|(_, path)| delta.touches(path))
            {
                self.focus_target(id, false, window, cx);
            }
        }
        cx.notify();
    }

    /// 错误先在当前窗口提示，原行保留失败的输入，重试仍需通过完整的预演。
    fn show_save_failure(
        &mut self,
        patch: Value,
        message: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        toast::show(Toast::error(message.clone()), window, cx);
        self.changes
            .failures
            .retain(|issue| !overlaps(&issue.patch, &patch));
        self.changes.failures.push(SaveFailure {
            patch,
            message,
            reveal: Rc::new(Cell::new(true)),
        });
        cx.notify();
    }

    pub(super) fn with_save_feedback(
        &self,
        setting: &Setting,
        row: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(path) = setting.path else {
            return row;
        };
        self.with_patch_feedback(setting.id, path, row, cx)
    }

    /// 动态设置行和静态设置行共用错误呈现，按实际写入路径关联重试动作。
    pub(super) fn with_patch_feedback(
        &self,
        id: &'static str,
        path: &str,
        row: gpui::AnyElement,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(failure) = self
            .changes
            .failures
            .iter()
            .find(|issue| values::get(&issue.patch, path).is_some())
        else {
            return row;
        };
        let patch = failure.patch.clone();
        let tokens = theme::semantic(cx);
        let reveal = failure.reveal.clone();
        let scroll = if self.settings_detail == Some(id) {
            self.detail_scroll.clone()
        } else {
            self.scroll.clone()
        };
        div()
            .flex()
            .flex_col()
            .on_children_prepainted(move |bounds, window, _| {
                if reveal.replace(false)
                    && let [row, retry] = bounds.as_slice()
                    && row.intersects(&scroll.bounds())
                    && retry.bottom() > scroll.bounds().bottom()
                {
                    search::scroll_row_into_view(&scroll, *retry, None, window);
                }
            })
            .child(row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space(2.))
                    .pb(space(2.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.status.danger.text)
                            .child(failure.message.clone()),
                    )
                    .child(
                        Button::new(format!("retry-{id}"), i18n::t("common:actions.retry"))
                            .link()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_patch(patch.clone(), cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// 缓存只处理孤立文件和数据库空页。两种会移除历史的操作分别预演、确认、反馈。
    pub(super) fn clean_up(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.changes.pending() {
            return;
        }
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        self.changes.running = Some(id);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<Option<Toast>, SharedString> = async {
                let label = match id {
                    "localData.cleanCache" => "commands:labels.cleanCache",
                    "localData.missingFiles" => "preferences:maintenance.remove",
                    _ => "commands:labels.runHistoryCleanup",
                };
                let fail = |error| error_label(label, error);
                match id {
                    "localData.cleanCache" => {
                        let report = core.clean_resource_cache().await.map_err(fail)?;
                        let bytes = report.removed_bytes.saturating_add(report.compacted_bytes);
                        if report.removed_files == 0 && bytes == 0 {
                            return Ok(Some(empty_toast()));
                        }
                        Ok(Some(Toast::success(i18n::t_count(
                            "preferences:maintenance.cacheDone",
                            report.removed_files as i64,
                            &[("size", &text::format_bytes(bytes))],
                        ))))
                    }
                    "localData.missingFiles" => {
                        let preview = core.preview_missing_files().await.map_err(fail)?;
                        if preview.count() == 0 {
                            return Ok(Some(empty_toast()));
                        }
                        let Ok(answer) = this.update_in(cx, |_, window, cx| {
                            kwikpaste_ui::confirm(
                                ConfirmSpec::new(i18n::t_count(
                                    "preferences:maintenance.missingTitle",
                                    preview.count() as i64,
                                    &[],
                                ))
                                .content(i18n::t("preferences:maintenance.missingBody"))
                                .ok_text(i18n::t("preferences:maintenance.remove"))
                                .cancel_text(i18n::t("common:actions.cancel"))
                                .danger(),
                                window,
                                cx,
                            )
                        }) else {
                            return Ok(None);
                        };
                        if !answer.await.unwrap_or(false) {
                            return Ok(None);
                        }
                        let count = core.remove_missing_files(preview).await.map_err(fail)?;
                        if count == 0 {
                            return Ok(Some(empty_toast()));
                        }
                        Ok(Some(Toast::success(i18n::t_count(
                            "preferences:maintenance.missingDone",
                            count as i64,
                            &[],
                        ))))
                    }
                    "history.cleanupStatus" => {
                        let base = core.settings().clipboard.history;
                        let preview = core.preview_cleanup(base.clone()).await.map_err(fail)?;
                        if preview.removed == 0 {
                            let message = if preview.storage_blocked {
                                Toast::warning(i18n::t("preferences:cleanupStatus.storageBlocked"))
                            } else {
                                empty_toast()
                            };
                            return Ok(Some(message));
                        }
                        let Ok(answer) = this.update_in(cx, |_, window, cx| {
                            kwikpaste_ui::confirm(cleanup_confirm(&preview, false), window, cx)
                        }) else {
                            return Ok(None);
                        };
                        if !answer.await.unwrap_or(false) {
                            return Ok(None);
                        }
                        let Some(report) = core.run_reviewed_cleanup(base).await.map_err(fail)?
                        else {
                            return Err(i18n::t("preferences:maintenance.changed"));
                        };
                        if report.removed == 0 {
                            return Ok(Some(empty_toast()));
                        }
                        Ok(Some(Toast::success(i18n::t_count(
                            "preferences:maintenance.historyDone",
                            report.removed as i64,
                            &[("size", &text::format_bytes(report.freed_bytes))],
                        ))))
                    }
                    _ => Ok(None),
                }
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.changes.running = None;
                match result {
                    Ok(Some(message)) => toast::show(message, window, cx),
                    Err(message) => toast::show(Toast::error(message), window, cx),
                    Ok(None) => {}
                }
                this.refresh_storage_overview(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

fn empty_toast() -> Toast {
    Toast::info(i18n::t("preferences:maintenance.empty"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_history_edits_before_preview_without_resetting_other_limits() {
        let initial = History::default();
        let patch = values::merge(
            values::patch("clipboard.history.maxCount", json!(100)),
            json!({"clipboard":{"history":{"storageLimitMb":256,"storageLimitAction":"cleanup","retention":{"value":2,"unit":"days"}}}}),
        );
        let candidate = candidate_history(&initial, &patch).unwrap();
        assert_eq!(candidate.max_count, 100);
        assert_eq!(candidate.storage_limit_mb, 256);
        assert_eq!(
            candidate.storage_limit_action,
            kwikpaste_core::settings::StorageLimitAction::Cleanup
        );
        assert_eq!(candidate.retention.unit, RetentionUnit::Days);
        assert_eq!(candidate.retention.value, 2);
        assert_eq!(candidate.rules, initial.rules);
        assert!(overlaps(
            &patch,
            &values::patch("clipboard.history.retention.value", json!(3))
        ));
        assert!(!overlaps(
            &patch,
            &values::patch("clipboard.history.rules", json!([]))
        ));
    }
}
