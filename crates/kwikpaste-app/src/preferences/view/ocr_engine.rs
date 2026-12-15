//! 截图只使用 PP-OCRv6。历史识别还可以选系统引擎，已下载的档位在两页共用。
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Toggled, div,
    prelude::FluentBuilder as _, rems,
};
pub(super) use kwikpaste_core::extensions::OCR_TIERS as TIERS;
use kwikpaste_core::extensions::OcrTarget;
use kwikpaste_ui::{
    Button, KpStyled as _, Tag, TagColor,
    theme::{self, SemanticTokens, TextSize, space},
};
use kwikpaste_updater::extensions::{ExtensionStatus, OperationState};

use super::extensions::{Action, status_text};
use super::{Preferences, row_frame, text};
use crate::i18n;

/// 第一次选 PP-OCRv6 时推荐的档位。
const RECOMMENDED: &str = "ocr-tiny";
/// 三项实测数据，定宽排开，各行上下对齐方便比较；窗口窄时自动换行。
const STATS: [&str; 3] = ["errors", "speed", "memory"];
const STAT_WIDTH: f32 = 6.;

/// 一个选项此刻的样子；`action` 为空时整行不可点。
struct Choice {
    key: &'static str,
    checked: bool,
    removable: Option<&'static str>,
    recommended: bool,
    trailing: Option<SharedString>,
    action: Option<(String, Action)>,
}

impl Preferences {
    /// 隔离的偏好页自测：只读调试目录里的扩展，依次经过真实的选择回调和状态推送。
    #[cfg(all(debug_assertions, target_os = "windows"))]
    pub(super) fn test_screenshot_models(&self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        use super::extensions::statuses;
        use std::time::Duration;
        let manager = crate::platform::updater::extensions(cx).cloned();
        cx.spawn_in(window, async move |this, cx| {
            let result: anyhow::Result<()> = async {
                let manager = manager.ok_or_else(|| anyhow::anyhow!("no extension manager"))?;
                manager.refresh().await?;
                manager.install("screenshot".into()).await?;
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                this.update_in(cx, |this, window, cx| {
                    this.open_extension_page("screenshot".into(), window, cx)
                })?;
                for id in TIERS.into_iter().chain([RECOMMENDED]) {
                    this.update_in(cx, |this, window, cx| {
                        this.run_extension_action(
                            id.into(),
                            Action::SelectOcr(OcrTarget::Screenshot),
                            window,
                            cx,
                        )
                    })?;
                    let mut matched = false;
                    for _ in 0..100 {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        matched = this.update_in(cx, |this, _, cx| {
                            let entries = statuses(cx);
                            let mut selected = entries.iter().filter(|s| {
                                s.ocr_model_ready
                                    && s.installed
                                        .as_ref()
                                        .is_some_and(|i| i.selected_for(OcrTarget::Screenshot))
                            });
                            this.open_extension(cx)
                                .is_some_and(|s| s.id == "screenshot")
                                && selected.next().is_some_and(|s| s.id == id)
                                && selected.next().is_none()
                        })?;
                        if matched {
                            break;
                        }
                    }
                    if !matched {
                        let state = this.update_in(cx, |this, _, cx| {
                            let statuses: Vec<_> = statuses(cx)
                                .into_iter()
                                .filter(|s| s.id == id || s.id == "screenshot")
                                .map(|s| (s.id, s.installed, s.operation))
                                .collect();
                            (this.extension_page.clone(), statuses)
                        })?;
                        anyhow::bail!("model selection timed out: {id}, state={state:?}");
                    }
                    log::info!("screenshot preferences selected {id}");
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                }
                Ok(())
            }
            .await;
            if let Err(err) = result {
                log::error!("screenshot preferences test failed: {err:#}");
                std::process::exit(1);
            }
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
    }

    /// 展示该用途可以选择的引擎，未安装的模型按需下载。
    pub(super) fn render_ocr_engines(
        &self,
        first: bool,
        target: OcrTarget,
        statuses: &[ExtensionStatus],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let tiers: Vec<(&'static str, &ExtensionStatus)> = TIERS
            .iter()
            .filter_map(|id| {
                statuses
                    .iter()
                    .find(|status| status.id == *id)
                    .map(|status| (*id, status))
            })
            .collect();
        let active = tiers
            .iter()
            .find(|(_, status)| {
                status.ocr_model_ready
                    && status
                        .installed
                        .as_ref()
                        .is_some_and(|entry| entry.selected_for(target))
            })
            .map(|(id, _)| *id);
        let any_busy = tiers.iter().any(|(_, status)| busy(status));

        let mut choices = Vec::new();
        if target == OcrTarget::History {
            choices.push(Choice {
                key: "system",
                checked: active.is_none(),
                recommended: false,
                trailing: None,
                removable: None,
                action: (active.is_some() && !any_busy)
                    .then(|| ("ocr".into(), Action::SelectOcr(target))),
            });
        }
        for (id, status) in &tiers {
            let checked = active == Some(*id);
            let (trailing, action) = if busy(status) {
                (status_text(status), None)
            } else if checked {
                (None, None)
            } else if status.ocr_model_ready {
                (
                    Some(i18n::t("preferences:ocrEngine.useModel")),
                    Some(Action::SelectOcr(target)),
                )
            } else if matches!(status.operation, OperationState::Error { .. }) {
                (
                    Some(i18n::t("preferences:extensions.retry")),
                    Some(Action::Refresh),
                )
            } else if let Some(catalog) = &status.catalog {
                (
                    Some(i18n::t_args(
                        "preferences:ocrEngine.download",
                        &[("size", &text::format_bytes(catalog.size))],
                    )),
                    Some(Action::SelectOcr(target)),
                )
            } else {
                (Some(i18n::t("preferences:ocrEngine.unavailable")), None)
            };
            choices.push(Choice {
                key: id.trim_start_matches("ocr-"),
                checked,
                recommended: *id == RECOMMENDED,
                removable: (status.installed.is_some() && !any_busy).then_some(*id),
                trailing,
                action: action
                    .filter(|_| !any_busy)
                    .map(|action| ((*id).to_owned(), action)),
            });
        }
        let error = tiers
            .iter()
            .find_map(|(_, status)| match &status.operation {
                OperationState::Error { message } => Some(SharedString::from(message.clone())),
                _ => None,
            });

        let options = choices
            .into_iter()
            .map(|choice| {
                let removable = choice.removable;
                div()
                    .flex()
                    .items_center()
                    .gap(space(2.))
                    .child(self.render_choice(choice, cx))
                    .when_some(removable, |row, id| {
                        row.child(
                            Button::new(
                                format!("ocr-remove-{id}"),
                                i18n::t("preferences:extensions.uninstall"),
                            )
                            .small()
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.run_extension_action(
                                        id.to_owned(),
                                        Action::RemoveModel,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        row_frame(first, tokens)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(space(3.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space(0.5))
                            .child(div().kp_text(TextSize::Sm).child(i18n::t(
                                if target == OcrTarget::Screenshot {
                                    "preferences:ocrEngine.screenshotTitle"
                                } else {
                                    "preferences:ocrEngine.title"
                                },
                            )))
                            .child(
                                div()
                                    .kp_text(TextSize::Xs)
                                    .text_color(tokens.text.muted)
                                    .child(i18n::t(if target == OcrTarget::Screenshot {
                                        "preferences:ocrEngine.screenshotDescription"
                                    } else {
                                        "preferences:ocrEngine.description"
                                    })),
                            ),
                    )
                    .child(div().flex().flex_col().gap(space(1.)).children(options))
                    .when_some(error, |column, error| {
                        column.child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.status.danger.solid)
                                .child(error),
                        )
                    })
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.muted)
                            .child(i18n::t("preferences:ocrEngine.footnote")),
                    ),
            )
            .into_any_element()
    }

    /// 单选行：圆点；名称（可带推荐标签）与下载提示或进度，一句定位，一行实测数据。
    fn render_choice(&self, choice: Choice, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let name = i18n::t(&format!("preferences:ocrEngine.{}.name", choice.key));
        let clickable = choice.action.is_some();
        let entity = cx.entity().downgrade();

        div()
            .id(SharedString::from(format!("ocr-engine-{}", choice.key)))
            .flex_1()
            .min_w_0()
            .role(Role::RadioButton)
            .aria_label(name.clone())
            .aria_toggled(if choice.checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .items_center()
            .gap(space(3.))
            .px(space(3.))
            .py(space(2.5))
            .rounded(theme::radius::MD)
            .border_1()
            .border_color(if choice.checked {
                tokens.accent.border
            } else {
                tokens.border.subtle
            })
            .when(choice.checked, |row| row.bg(tokens.accent.subtle))
            .when(clickable, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(tokens.item.hover))
            })
            .when_some(choice.action, |row, (id, action)| {
                row.on_click(move |_, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.run_extension_action(id.clone(), action, window, cx);
                        });
                    }
                })
            })
            .child(radio(choice.checked, tokens))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(space(1.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space(2.))
                            .child(div().kp_text(TextSize::Sm).child(name))
                            .when(choice.recommended, |line| {
                                line.child(
                                    Tag::new(i18n::t("preferences:ocrEngine.recommended"))
                                        .color(TagColor::Primary),
                                )
                            })
                            .child(div().flex_1())
                            .when_some(choice.trailing, |line, trailing| {
                                line.child(
                                    div()
                                        .flex_none()
                                        .kp_text(TextSize::Xs)
                                        .text_color(if clickable {
                                            tokens.accent.text
                                        } else {
                                            tokens.text.muted
                                        })
                                        .child(trailing),
                                )
                            }),
                    )
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.secondary)
                            .child(i18n::t(&format!(
                                "preferences:ocrEngine.{}.summary",
                                choice.key
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_y(space(0.5))
                            .children(STATS.map(|stat| {
                                div()
                                    .flex_none()
                                    .w(rems(STAT_WIDTH))
                                    .flex()
                                    .gap(space(1.))
                                    .kp_text(TextSize::Xs)
                                    .child(div().text_color(tokens.text.muted).child(i18n::t(
                                        &format!("preferences:ocrEngine.columns.{stat}"),
                                    )))
                                    .child(div().text_color(tokens.text.primary).child(i18n::t(
                                        &format!("preferences:ocrEngine.{}.{stat}", choice.key),
                                    )))
                            })),
                    ),
            )
            .into_any_element()
    }
}

pub(super) fn busy(status: &ExtensionStatus) -> bool {
    matches!(
        status.operation,
        OperationState::Downloading { .. } | OperationState::Installing
    )
}

/// 单选圆点：选中时是主色描边加实心圆心。
fn radio(checked: bool, tokens: &SemanticTokens) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(space(4.))
        .rounded_full()
        .border_1()
        .border_color(if checked {
            tokens.accent.solid
        } else {
            tokens.border.strong
        })
        .when(checked, |circle| {
            circle.child(div().size(space(2.)).rounded_full().bg(tokens.accent.solid))
        })
        .into_any_element()
}
