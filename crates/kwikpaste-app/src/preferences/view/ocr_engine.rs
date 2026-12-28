//! Windows 的截图只使用 PP-OCRv6，历史识别和 macOS 的截图还可以选系统引擎。已下载的档位在两页共用。
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    radians, rems,
};
pub(super) use kwikpaste_core::extensions::OCR_TIERS as TIERS;
use kwikpaste_core::extensions::OcrTarget;
use kwikpaste_ui::{
    Button, Icon, IconName, KpStyled as _, Tag, TagColor,
    theme::{self, SemanticTokens, TextSize, space},
};
use kwikpaste_updater::extensions::{ExtensionStatus, OperationState};

use super::extensions::{
    Action, CatalogNotice, reveal_expanded, shared_catalog_error, status_text,
};
use super::{Preferences, image_text, text};
use crate::i18n;

const RECOMMENDED: &str = "ocr-tiny";
pub(super) const MODELS: &str = "ocr.models";
const COMPARISON: &str = "ocr.performance";

/// 安装状态由两页共享，选中状态只看当前用途。系统引擎无需模型文件。
struct Selector<'a> {
    target: OcrTarget,
    tiers: Vec<(&'static str, &'a ExtensionStatus)>,
    active: Option<&'static str>,
    other_active: Option<&'static str>,
    notice: Option<CatalogNotice>,
    catalog_failed: bool,
    busy: bool,
}

#[derive(Debug, PartialEq)]
enum Control {
    Current,
    Switch,
    Download { size: u64, retry: bool },
    RetryCatalog,
    Busy,
    NotDownloaded,
    Unavailable,
}

impl<'a> Selector<'a> {
    /// 能用系统引擎的用途默认回退到它，否则未选或文件不可用时不能默认选中推荐档。
    fn new(target: OcrTarget, statuses: &'a [ExtensionStatus], offline: bool) -> Self {
        let tiers: Vec<_> = TIERS
            .into_iter()
            .filter_map(|id| statuses.iter().find(|s| s.id == id).map(|s| (id, s)))
            .collect();
        let failed = shared_catalog_error(statuses);
        let active = selected_model(statuses, target).or(target.allows_system().then_some("ocr"));
        let other = match target {
            OcrTarget::History => OcrTarget::Screenshot,
            OcrTarget::Screenshot => OcrTarget::History,
        };
        Self {
            target,
            active,
            other_active: selected_model(statuses, other),
            notice: model_notice(&tiers, offline, failed),
            catalog_failed: failed,
            busy: tiers.iter().any(|(_, status)| busy(status)),
            tiers,
        }
    }

    /// 目录不可用不影响本地切换。下载失败但仍有可用版本时，直接重试下载和选择。
    fn control(&self, id: &str, model: Option<&ExtensionStatus>) -> Control {
        if model.is_some_and(busy) {
            return Control::Busy;
        }
        if self.active == Some(id) {
            return Control::Current;
        }
        let Some(model) = model else {
            return Control::Switch;
        };
        if model.ocr_model_ready {
            return Control::Switch;
        }
        if self.notice.is_some() {
            return if model.installed.is_some() {
                Control::Unavailable
            } else {
                Control::NotDownloaded
            };
        }
        let retry = matches!(model.operation, OperationState::Error { .. });
        if let Some(catalog) = &model.catalog {
            return Control::Download {
                size: catalog.size,
                retry,
            };
        }
        if retry {
            return Control::RetryCatalog;
        }
        Control::Unavailable
    }
}

/// 首次下载时 core 会预选截图模型。未安装相应用途的扩展时，不把预选说成正在使用。
fn selected_model(statuses: &[ExtensionStatus], target: OcrTarget) -> Option<&'static str> {
    let extension = match target {
        OcrTarget::History => "ocr",
        OcrTarget::Screenshot => "screenshot",
    };
    if !statuses
        .iter()
        .any(|s| s.id == extension && s.installed.is_some())
    {
        return None;
    }
    TIERS.into_iter().find(|id| {
        statuses.iter().any(|s| {
            s.id == *id
                && s.ocr_model_ready
                && s.installed
                    .as_ref()
                    .is_some_and(|entry| entry.selected_for(target))
        })
    })
}

/// 截图正要用系统识别，但「图片文字识别」扩展没有启用。
pub(super) fn screenshot_needs_system(statuses: &[ExtensionStatus]) -> bool {
    OcrTarget::Screenshot.allows_system()
        && selected_model(statuses, OcrTarget::Screenshot).is_none()
        && !statuses
            .iter()
            .any(|s| s.id == "ocr" && s.installed.as_ref().is_some_and(|entry| entry.enabled))
}

fn label(key: &str) -> SharedString {
    i18n::t(&format!("preferences:ocrEngine.{key}"))
}

fn model_key(id: &str) -> &str {
    id.strip_prefix("ocr-").unwrap_or("system")
}

fn model_name(id: &str) -> SharedString {
    label(&format!("{}.name", model_key(id)))
}

/// 仅提示这次卸载实际影响的用途：有系统引擎的回退到系统，否则必须另选模型。
pub(super) fn uninstall_content(id: &str, statuses: &[ExtensionStatus]) -> SharedString {
    let name = model_name(id);
    let mut lines = vec![i18n::t_args(
        "preferences:extensions.ocrModelUninstallContent",
        &[("name", &name)],
    )];
    if selected_model(statuses, OcrTarget::History) == Some(id) {
        lines.push(label("uninstallHistory"));
    }
    if selected_model(statuses, OcrTarget::Screenshot) == Some(id) {
        lines.push(label(if OcrTarget::Screenshot.allows_system() {
            "uninstallScreenshotSystem"
        } else {
            "uninstallScreenshot"
        }));
    }
    lines.join("\n").into()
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

    /// 两个用途共用选择器；重新进入页面或切换成功后都从当前模型摘要开始。
    pub(super) fn collapse_ocr_models(&mut self) {
        self.extensions_expanded.remove(MODELS);
        self.extensions_expanded.remove(COMPARISON);
    }

    /// 收起时只展示当前用途的实际选择，展开后才显示模型操作和性能对比。
    pub(super) fn render_ocr_engines(
        &self,
        target: OcrTarget,
        statuses: &[ExtensionStatus],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let selector = Selector::new(target, statuses, self.settings.general.offline_mode);
        let picker = self.extensions_expanded.get(MODELS);
        let compare = self.extensions_expanded.get(COMPARISON);
        let (title, description) = match target {
            OcrTarget::History => ("title", "description"),
            OcrTarget::Screenshot => ("screenshotTitle", "screenshotDescription"),
        };
        let (summary, toggle) = match (picker, selector.active) {
            (Some(_), _) => (label(description), "collapse"),
            (None, Some(id)) => (model_name(id), "switchModel"),
            (None, None) => (label("notSelected"), "chooseModel"),
        };
        let heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space(2.))
            .child(
                div()
                    .kp_text(TextSize::Sm)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(label(title)),
            )
            .when(picker.is_some() && selector.active.is_none(), |row| {
                row.child(Tag::new(label("notSelected")))
            })
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space(2.))
                    // 对比数据是在 Windows 上测的。
                    .when(picker.is_some() && cfg!(target_os = "windows"), |row| {
                        row.child(self.model_toggle(COMPARISON, label("compare"), cx))
                    })
                    .child(self.model_toggle(MODELS, label(toggle), cx)),
            );
        let column = div()
            .flex()
            .flex_col()
            .min_w_0()
            .py(space(3.))
            .gap(space(2.5))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space(0.5))
                    .child(self.target_row(MODELS, heading.into_any_element(), cx))
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.secondary)
                            .child(summary),
                    ),
            );
        let Some(pending) = picker else {
            return column.into_any_element();
        };

        let mut options = Vec::new();
        if target.allows_system() {
            options.push(self.render_model("ocr", None, &selector, cx));
        }
        for &(id, model) in &selector.tiers {
            options.push(self.render_model(id, Some(model), &selector, cx));
        }

        reveal_expanded(column, compare.unwrap_or(pending), &self.detail_scroll)
            .when_some(selector.notice, |column, notice| {
                let banner = self.catalog_banner(notice, cx);
                column.child(self.target_row("ocr.modelNotice", banner, cx))
            })
            .child(div().flex().flex_col().gap(space(1.5)).children(options))
            .when(compare.is_some(), |column| {
                column.child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.muted)
                        .child(label("footnote")),
                )
            })
            .into_any_element()
    }

    /// 模型列表和性能对比使用相同的展开按钮，收起列表时同时关闭对比。
    fn model_toggle(
        &self,
        id: &'static str,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let expanded = self.extensions_expanded.contains_key(id);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_expanded(expanded)
            .tab_index(0)
            .flex()
            .items_center()
            .gap(space(1.))
            .px(space(1.5))
            .h(space(6.))
            .rounded(theme::radius::SM)
            .cursor_pointer()
            .kp_text(TextSize::Xs)
            .text_color(tokens.accent.text)
            .hover(|style| style.bg(tokens.item.hover))
            .focus_visible(|style| style.bg(tokens.accent.subtle))
            .child(title)
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(space(3.5))
                    .when(expanded, |icon| icon.rotate(radians(std::f32::consts::PI))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if id == MODELS && expanded {
                    this.collapse_ocr_models();
                    cx.notify();
                } else {
                    this.toggle_extension_details(id, cx);
                }
            }))
            .into_any_element()
    }

    /// 说明区只读，下载、切换与卸载都在同一行内使用独立按钮，避免点到参数就开始下载。
    fn render_model(
        &self,
        id: &'static str,
        model: Option<&ExtensionStatus>,
        selector: &Selector<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let key = model_key(id);
        let name = model_name(id);
        let current = selector.active == Some(id);
        let usage = match selector.target {
            OcrTarget::History => "forScreenshot",
            OcrTarget::Screenshot => "forHistory",
        };
        let title = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(space(2.))
            .gap_y(space(1.))
            .child(
                div()
                    .min_w_0()
                    .kp_text(TextSize::Sm)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(name.clone()),
            )
            .when(id == RECOMMENDED && cfg!(target_os = "windows"), |line| {
                line.child(Tag::new(label("recommended")).color(TagColor::Primary))
            })
            .when(selector.other_active == Some(id), |line| {
                line.child(Tag::new(label(usage)))
            });
        let description = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .flex_basis(rems(11.5))
            .gap(space(0.5))
            .child(title)
            .child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .child(if id == "ocr" && cfg!(target_os = "macos") {
                        label("system.summaryMac")
                    } else {
                        label(&format!("{key}.summary"))
                    }),
            );
        let mut row = div()
            .id(SharedString::from(format!("ocr-model-{key}")))
            .role(Role::Group)
            .aria_label(name.clone())
            .when(current, |group| group.aria_description(label("current")))
            .flex()
            .flex_col()
            .min_w_0()
            .px(space(3.))
            .py(space(2.5))
            .rounded(theme::radius::MD)
            .border_1()
            .border_color(if current {
                tokens.accent.border
            } else {
                tokens.border.subtle
            })
            .when(current, |row| row.bg(tokens.accent.subtle))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space(2.))
                    .child(description)
                    .child(self.model_actions(id, model, selector, &name, cx)),
            )
            .when(self.extensions_expanded.contains_key(COMPARISON), |row| {
                row.child(performance(key, tokens))
            });
        match model.map(|status| &status.operation) {
            Some(OperationState::Downloading { progress }) => {
                if let Some(ratio) = progress.progress {
                    row = row.child(image_text::progress_bar(ratio as f32, tokens));
                }
            }
            Some(OperationState::Error { message }) if !selector.catalog_failed => {
                row = row.child(
                    div()
                        .mt(space(1.))
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.status.danger.text)
                        .child(message.clone()),
                );
            }
            _ => {}
        }
        self.target_row(key, row.into_any_element(), cx)
    }

    /// 操作区不嵌入选择热区，卸载有独立的读屏名称和确认步骤。
    fn model_actions(
        &self,
        id: &'static str,
        model: Option<&ExtensionStatus>,
        selector: &Selector<'_>,
        name: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let actions = div()
            .flex()
            .flex_wrap()
            .max_w_full()
            .ml_auto()
            .items_center()
            .justify_end()
            .gap(space(2.))
            .kp_text(TextSize::Xs)
            .text_color(tokens.text.muted);
        let button = |caption: SharedString, action: Action| {
            Button::new(format!("ocr-engine-{id}"), caption.clone())
                .small()
                .accessibility_label(format!("{name} · {caption}"))
                .disabled(
                    selector.busy
                        || (matches!(action, Action::RetryCatalog) && self.extensions_refreshing),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_extension_action(id.to_owned(), action, window, cx);
                }))
        };
        let select = Action::SelectOcr(selector.target);
        let primary = selector.active.is_none() && id == RECOMMENDED;
        let actions = match selector.control(id, model) {
            Control::Current => actions.child(
                div()
                    .flex()
                    .items_center()
                    .gap(space(1.))
                    .text_color(tokens.accent.text)
                    .child(Icon::new(IconName::Check).size(space(4.)))
                    .child(label("current")),
            ),
            Control::Switch => {
                actions.child(button(label("useModel"), select).when(primary, Button::primary))
            }
            Control::Download { size, retry } => {
                let size = text::format_bytes(size);
                let caption = label(if retry { "retryDownload" } else { "download" });
                let download = button(caption.clone(), select)
                    .with_icon(IconName::Download)
                    .accessibility_label(format!("{name} · {caption} · {size}"))
                    .when(primary, Button::primary);
                actions.child(size).child(download)
            }
            Control::RetryCatalog => actions.child(button(
                i18n::t("preferences:extensions.retry"),
                Action::RetryCatalog,
            )),
            Control::Busy => actions.children(model.and_then(status_text)),
            Control::NotDownloaded => actions.child(label("notDownloaded")),
            Control::Unavailable => actions.child(label("unavailable")),
        };
        actions
            .when(
                model.is_some_and(|status| status.installed.is_some()),
                |actions| {
                    let uninstall = i18n::t("preferences:extensions.uninstall");
                    actions.child(
                        Button::icon(
                            format!("ocr-remove-{id}"),
                            IconName::Trash2,
                            format!("{uninstall} · {name}"),
                        )
                        .small()
                        .disabled(selector.busy)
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
                },
            )
            .into_any_element()
    }
}

/// 指标按列对齐，空间不足时以完整的「标签 + 数值」为单位换行。
fn performance(key: &str, tokens: &SemanticTokens) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .mt(space(1.5))
        .gap_y(space(1.))
        .children(["errors", "speed", "memory"].map(|stat| {
            div()
                .flex()
                .items_center()
                .gap(space(1.5))
                .flex_1()
                .flex_basis(rems(7.))
                .kp_text(TextSize::Xs)
                .child(
                    div()
                        .text_color(tokens.text.muted)
                        .child(label(&format!("columns.{stat}"))),
                )
                .child(
                    div()
                        .text_color(tokens.text.primary)
                        .child(label(&format!("{key}.{stat}"))),
                )
        }))
        .into_any_element()
}

/// 已下载的档位可继续切换。只有需要下载的模型才受离线和目录不可用影响。
fn model_notice(
    tiers: &[(&str, &ExtensionStatus)],
    offline: bool,
    failed: bool,
) -> Option<CatalogNotice> {
    if !tiers.iter().any(|(_, s)| !s.ocr_model_ready && !busy(s)) {
        return None;
    }
    if offline {
        return Some(CatalogNotice::Offline);
    }
    if failed {
        return Some(CatalogNotice::Failed);
    }
    tiers
        .iter()
        .all(|(_, s)| {
            !s.ocr_model_ready && s.catalog.is_none() && matches!(s.operation, OperationState::Idle)
        })
        .then_some(CatalogNotice::ModelsUnavailable)
}

pub(super) fn busy(status: &ExtensionStatus) -> bool {
    matches!(
        status.operation,
        OperationState::Downloading { .. } | OperationState::Installing
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kwikpaste_core::extensions::{InstalledExtension, OCR_PROTOCOL, SCREENSHOT_PROTOCOL};

    fn missing(id: &str) -> ExtensionStatus {
        ExtensionStatus {
            id: id.into(),
            catalog: None,
            installed: None,
            operation: OperationState::Idle,
            update_available: false,
            ocr_model_ready: false,
        }
    }

    #[test]
    fn offline_switches_are_local_and_selection_is_per_target() {
        let mut tiny = missing(RECOMMENDED);
        tiny.installed = Some(
            serde_json::from_value(serde_json::json!({
                "version": "1.0.0", "protocol": OCR_PROTOCOL, "enabled": true,
                "ocr_usage": { "history": false, "screenshot": true }
            }))
            .expect("有效的本地模型"),
        );
        tiny.ocr_model_ready = true;
        let mut capture = missing("screenshot");
        capture.installed = Some(InstalledExtension {
            version: "1.0.0".into(),
            protocol: SCREENSHOT_PROTOCOL,
            enabled: true,
            ocr_usage: None,
        });
        let mut statuses = [tiny, missing("ocr-small"), capture];
        let [tiny, small, _] = &statuses;
        let history = Selector::new(OcrTarget::History, &statuses, true);
        let screenshot = Selector::new(OcrTarget::Screenshot, &statuses, true);

        assert_eq!(history.control("ocr", None), Control::Current);
        assert_eq!(history.other_active, Some(RECOMMENDED));
        assert_eq!(history.control(RECOMMENDED, Some(tiny)), Control::Switch);
        assert_eq!(
            screenshot.control(RECOMMENDED, Some(tiny)),
            Control::Current
        );
        assert_eq!(
            screenshot.control("ocr-small", Some(small)),
            Control::NotDownloaded
        );
        let confirmation = uninstall_content(RECOMMENDED, &statuses);
        assert!(confirmation.contains(label("uninstallScreenshot").as_ref()));
        assert!(!confirmation.contains(label("uninstallHistory").as_ref()));
        assert_eq!(
            Selector::new(OcrTarget::History, &statuses[..2], true).other_active,
            None
        );

        statuses[0].ocr_model_ready = false;
        let screenshot = Selector::new(OcrTarget::Screenshot, &statuses, true);
        assert_eq!(screenshot.active, None);
        assert_eq!(
            screenshot.control(RECOMMENDED, Some(&statuses[0])),
            Control::Unavailable
        );
    }

    #[test]
    fn retry_uses_an_available_download_and_busy_models_lock_the_list() {
        let mut model = missing(RECOMMENDED);
        fn selector(model: &ExtensionStatus) -> Selector<'_> {
            Selector::new(OcrTarget::Screenshot, std::slice::from_ref(model), false)
        }
        model.operation = OperationState::Error {
            message: "test".into(),
        };
        assert_eq!(
            selector(&model).control(RECOMMENDED, Some(&model)),
            Control::RetryCatalog
        );
        model.catalog = Some(
            serde_json::from_value(serde_json::json!({
                "id": RECOMMENDED, "version": "1.0.0", "protocol": OCR_PROTOCOL, "size": 1024,
                "signature": "", "url": "https://example.invalid/ocr-tiny",
                "notesZh": "", "notesEn": ""
            }))
            .expect("有效的模型目录"),
        );
        assert_eq!(
            selector(&model).control(RECOMMENDED, Some(&model)),
            Control::Download {
                size: 1024,
                retry: true
            }
        );
        model.operation = OperationState::Installing;
        let selector = selector(&model);
        assert!(selector.busy);
        assert_eq!(selector.control(RECOMMENDED, Some(&model)), Control::Busy);
        assert_eq!(selector.active, None);
    }

    #[test]
    fn model_notices_distinguish_downloads_from_local_choices_and_individual_errors() {
        let mut model = missing(RECOMMENDED);
        let entries = [("ocr-tiny", &model)];
        assert_eq!(
            model_notice(&entries, false, false),
            Some(CatalogNotice::ModelsUnavailable)
        );
        assert_eq!(
            model_notice(&entries, true, true),
            Some(CatalogNotice::Offline)
        );

        model.operation = OperationState::Error {
            message: "test".into(),
        };
        let entries = [("ocr-tiny", &model)];
        assert_eq!(model_notice(&entries, false, false), None);
        assert_eq!(
            model_notice(&entries, false, true),
            Some(CatalogNotice::Failed)
        );

        model.ocr_model_ready = true;
        assert_eq!(model_notice(&[("ocr-tiny", &model)], true, true), None);
        assert_eq!(model_notice(&[], false, false), None);
    }
}
