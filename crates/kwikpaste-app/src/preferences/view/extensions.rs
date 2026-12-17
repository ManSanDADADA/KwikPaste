//! 官方扩展：列表展示简介和操作，进入详情后启用并设置。
//! 状态由更新器宿主推送。

use std::{cell::Cell, rc::Rc};

use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, radians, rems,
};
use kwikpaste_core::extensions::OcrTarget;
use kwikpaste_ui::{
    Button, DialogSpec, Icon, IconName, KpStyled as _, Switch, Tag, TagColor, form_dialog,
    theme::{self, SemanticTokens, TextSize, space},
    toast::{self, Toast},
};
use kwikpaste_updater::extensions::{ExtensionStatus, OperationState};

use super::ocr_engine::{MODELS, TIERS, busy};
use super::{
    PrefIcon, Preferences, SECTION_INSET, section_block, section_body, section_header, setting_row,
    text,
};
use crate::{i18n, platform::updater};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Refresh,
    RetryCatalog,
    Install,
    Uninstall,
    SelectOcr(OcrTarget),
    RemoveModel,
    Enable(bool),
}

/// 读取可观察宿主的快照；宿主不可用时仍显示已知扩展的不可用卡片。
pub(super) fn statuses(cx: &App) -> Vec<ExtensionStatus> {
    if let Some(host) = cx.try_global::<updater::ExtensionStateHost>() {
        return host.0.read(cx).0.clone();
    }
    updater::extensions(cx).map_or_else(
        || {
            vec![ExtensionStatus {
                id: "ocr".to_owned(),
                catalog: None,
                installed: None,
                operation: OperationState::Idle,
                update_available: false,
                ocr_model_ready: false,
            }]
        },
        |manager| manager.status(),
    )
}

pub(super) fn installed(id: &str, cx: &App) -> bool {
    statuses(cx)
        .iter()
        .any(|status| status.id == id && status.installed.is_some())
}

pub(super) fn ocr_installed(cx: &App) -> bool {
    installed("ocr", cx)
}

/// 截图扩展已安装且启用：快捷键和它的设置行才出现。
pub(super) fn screenshot_enabled(cx: &App) -> bool {
    statuses(cx).iter().any(|status| {
        status.id == "screenshot"
            && status
                .installed
                .as_ref()
                .is_some_and(|installed| installed.enabled)
    })
}

/// 侧栏二级菜单的条目：已安装的扩展，顺序同列表页；PP-OCRv6 各档归在图片文字识别里。
pub(super) fn installed_pages(cx: &App) -> Vec<String> {
    statuses(cx)
        .into_iter()
        .filter(|status| status.installed.is_some() && !TIERS.contains(&status.id.as_str()))
        .map(|status| status.id)
        .collect()
}

pub(super) fn name(id: &str) -> SharedString {
    i18n::t(&format!("preferences:extensions.{id}.name"))
}

pub(super) fn icon(id: &str) -> PrefIcon {
    match id {
        "ocr" => PrefIcon::ScanText,
        "wetype" => PrefIcon::Smartphone,
        "translate" => PrefIcon::Languages,
        "screenshot" => PrefIcon::Crop,
        _ => PrefIcon::Puzzle,
    }
}

impl Preferences {
    /// 侧栏二级菜单当前打开的扩展；它被卸载后没有自己的页面，回到列表。
    pub(super) fn open_extension(&self, cx: &App) -> Option<ExtensionStatus> {
        let id = self.extension_page.as_deref()?;
        statuses(cx)
            .into_iter()
            .find(|status| status.id == id && status.installed.is_some())
    }

    pub(super) fn refresh_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.general.offline_mode || updater::extensions(cx).is_none() {
            return;
        }
        self.run_extension_action(String::new(), Action::Refresh, window, cx);
    }

    /// 卸载先确认；所有管理器操作都在窗口任务里执行，失败显示原始根因。
    pub(super) fn run_extension_action(
        &mut self,
        id: String,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = updater::extensions(cx).cloned() else {
            toast::show(
                Toast::error(i18n::t("preferences:extensions.unavailable")),
                window,
                cx,
            );
            return;
        };
        let refresh = matches!(action, Action::Refresh | Action::RetryCatalog);
        if refresh {
            if self.extensions_refreshing {
                return;
            }
            self.extensions_refreshing = true;
            cx.notify();
        }
        // 卸载都要确认；微信输入法同步和翻译在安装前先说明它们用的是非官方接口。
        let confirm = match action {
            Action::RemoveModel => Some((
                "ocrModelUninstallTitle".to_owned(),
                super::ocr_engine::uninstall_content(&id, &statuses(cx)),
                "uninstall",
                true,
            )),
            Action::Uninstall => Some((
                "uninstallTitle".to_owned(),
                i18n::t(&format!("preferences:extensions.{id}.uninstallContent")),
                "uninstall",
                true,
            )),
            Action::Install if matches!(id.as_str(), "wetype" | "translate") => Some((
                format!("{id}.installTitle"),
                i18n::t(&format!("preferences:extensions.{id}.installContent")),
                "install",
                false,
            )),
            _ => None,
        };
        let answer = confirm.map(|(title, content, ok, danger)| {
            let spec = DialogSpec::new(i18n::t(&format!("preferences:extensions.{title}")))
                .ok_text(i18n::t(&format!("preferences:extensions.{ok}")))
                .cancel_text(i18n::t("common:actions.cancel"));
            form_dialog(
                if danger { spec.danger() } else { spec },
                move |_, _| {
                    div()
                        .kp_text(TextSize::Sm)
                        .child(content.clone())
                        .into_any_element()
                },
                window,
                cx,
            )
        });
        let entity = cx.entity().downgrade();
        let picker = self.extensions_expanded.get(MODELS).cloned();
        window
            .spawn(cx, async move |cx| {
                if let Some(answer) = answer
                    && !answer.await.unwrap_or(false)
                {
                    return;
                }
                let result = match action {
                    Action::Refresh | Action::RetryCatalog => manager.refresh().await.map(|_| ()),
                    Action::Install => manager.install(id).await,
                    Action::SelectOcr(target) => manager.select_ocr_model(id, target).await,
                    Action::Uninstall | Action::RemoveModel => manager.uninstall(id).await,
                    Action::Enable(enabled) => manager.set_enabled(id, enabled).await,
                };
                let _ = entity.update_in(cx, |this, window, cx| {
                    if refresh {
                        this.extensions_refreshing = false;
                        cx.notify();
                    }
                    let on_extensions =
                        this.tab == super::TabId::Extensions && this.search_query.is_empty();
                    match result {
                        Err(error) if refresh && on_extensions => {
                            log::warn!("extension catalog refresh failed: {error}");
                            if matches!(action, Action::RetryCatalog) {
                                toast::show(
                                    Toast::error(i18n::t(
                                        "preferences:extensions.catalog.retryFailed",
                                    )),
                                    window,
                                    cx,
                                );
                            }
                        }
                        Err(error) => toast::show(Toast::error(error.to_string()), window, cx),
                        Ok(()) if matches!(action, Action::SelectOcr(_)) => {
                            // 下载期间可能已切页或重新展开，只收起发起操作的那次选择器。
                            if let Some(picker) = picker
                                && this
                                    .extensions_expanded
                                    .get(MODELS)
                                    .is_some_and(|current| Rc::ptr_eq(current, &picker))
                            {
                                this.collapse_ocr_models();
                                cx.notify();
                            }
                        }
                        Ok(()) if matches!(action, Action::RetryCatalog) && on_extensions => {
                            toast::show(
                                Toast::info(i18n::t("preferences:extensions.catalog.checked")),
                                window,
                                cx,
                            );
                        }
                        Ok(()) => {}
                    }
                });
            })
            .detach();
    }

    /// 一个已安装扩展自己的页面：第一块是启用开关，启用后下面是它的设置。
    pub(super) fn render_extension_page(
        &self,
        status: &ExtensionStatus,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let tokens = theme::semantic(cx);
        let enabled = status
            .installed
            .as_ref()
            .is_some_and(|installed| installed.enabled);
        let title = i18n::t_args(
            "preferences:extensions.enable",
            &[("name", &name(&status.id))],
        );
        let toggle = {
            let entity = cx.entity().downgrade();
            let id = status.id.clone();
            Switch::new(format!("extension-{id}-enabled"))
                .accessibility_label(title.clone())
                .checked(enabled)
                .disabled(busy(status))
                .on_change(move |enabled, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.run_extension_action(
                                id.clone(),
                                Action::Enable(enabled),
                                window,
                                cx,
                            );
                        });
                    }
                })
        };
        let enable = setting_row(
            true,
            title,
            i18n::t(&format!("preferences:extensions.{}.description", status.id)),
            Some(toggle.into_any_element()),
            tokens,
        );
        let mut general = vec![self.target_row("extensions.enable", enable, cx)];
        if enabled && status.id == "screenshot" {
            general.push(self.target_row(
                "extensions.screenshot.storeHistory",
                self.screenshot_history(cx),
                cx,
            ));
        }
        // 识别进度和停用后保留的文字都属于历史记录，不随下面的模型选择器一起隐藏。
        if status.id == "ocr" && (enabled || self.image_text_row_visible()) {
            general.push(self.target_row(
                "ocr.status",
                self.render_image_text_status(false, cx),
                cx,
            ));
        }
        let mut blocks = vec![section_block(None, None, general, tokens)];
        match status.id.as_str() {
            "ocr" if enabled && cfg!(target_os = "windows") => {
                let models = self.render_ocr_engines(OcrTarget::History, &statuses(cx), cx);
                blocks.push(section_block(None, None, vec![models], tokens));
            }
            "wetype" if enabled => blocks.extend(self.render_wetype(cx)),
            "translate" if enabled => blocks.extend(self.render_translate(cx)),
            "screenshot" if enabled => blocks.extend(self.render_screenshot(cx)),
            _ => {}
        }
        blocks
    }

    /// 目录状态只占一行。已安装和未安装同时存在时再显示组标题。
    pub(super) fn render_extensions(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = theme::semantic(cx);
        let entries: Vec<_> = statuses(cx)
            .into_iter()
            .filter(|status| !TIERS.contains(&status.id.as_str()))
            .collect();
        // 切到离线后保留上次目录的去重结果，只替换顶部提示。
        let notice = catalog_notice(&entries);
        let banner = if self.settings.general.offline_mode {
            Some(CatalogNotice::Offline)
        } else if updater::extensions(cx).is_none() {
            Some(CatalogNotice::Service)
        } else {
            notice
        };
        let mixed = entries.iter().any(|s| s.installed.is_some())
            && entries.iter().any(|s| s.installed.is_none());
        let mut list = div().flex().flex_col().min_w_0().gap(space(5.));
        if let Some(banner) = banner {
            list = list.child(self.catalog_banner(banner, cx));
        }
        let mut first = true;
        for installed in [true, false] {
            let mut cards = Vec::new();
            for status in entries
                .iter()
                .filter(|s| s.installed.is_some() == installed)
            {
                let card = self.extension_card(status, notice, first, cx);
                first = false;
                cards.push(card);
            }
            if cards.is_empty() {
                continue;
            }
            let group = div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(space(3.))
                .children(cards);
            list = list.child(if mixed {
                let label = i18n::t(if installed {
                    "preferences:extensions.catalog.installed"
                } else {
                    "preferences:extensions.catalog.more"
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(section_header(label, None, tokens))
                    .child(group)
            } else {
                group
            });
        }
        list.into_any_element()
    }

    /// 离线时只提供前往对应设置的入口。重试始终刷新整个目录，不暗示只处理某一扩展。
    pub(super) fn catalog_banner(
        &self,
        notice: CatalogNotice,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let tokens = theme::semantic(cx);
        let key = match notice {
            CatalogNotice::Offline => "offline",
            CatalogNotice::Service => "service",
            _ if self.extensions_refreshing => "loading",
            CatalogNotice::Failed => "failed",
            CatalogNotice::Unavailable => "unavailable",
            CatalogNotice::ModelsUnavailable => "modelsUnavailable",
            CatalogNotice::Partial => "partial",
        };
        let action = match notice {
            CatalogNotice::Offline => Some(
                Button::new(
                    "extensions-offline-settings",
                    i18n::t("preferences:extensions.catalog.viewSettings"),
                )
                .small()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.navigate_to(
                        super::TabId::General,
                        Some("control.offlineMode"),
                        window,
                        cx,
                    );
                })),
            ),
            CatalogNotice::Service => None,
            _ => Some(
                Button::new(
                    "extensions-refresh",
                    i18n::t("preferences:extensions.retry"),
                )
                .accessibility_label(i18n::t("preferences:extensions.catalog.retry"))
                .small()
                .loading(self.extensions_refreshing)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_extension_action(String::new(), Action::RetryCatalog, window, cx);
                })),
            ),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(space(2.5))
            .px(SECTION_INSET)
            .py(space(3.))
            .rounded(space(2.5))
            .bg(tokens.fill.faint)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .flex_basis(rems(12.))
                    .gap(space(2.5))
                    .child(PrefIcon::Info.view(rems(1.), tokens.text.secondary))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.secondary)
                            .child(i18n::t(&format!("preferences:extensions.catalog.{key}"))),
                    ),
            )
            .children(action.map(|button| div().ml_auto().child(button)))
            .into_any_element()
    }

    /// 展开时标记下一帧需要滚入视野，收起时移除标记。
    pub(super) fn toggle_extension_details(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.extensions_expanded.remove(id).is_none() {
            self.extensions_expanded
                .insert(id.to_owned(), Rc::new(Cell::new(true)));
        }
        cx.notify();
    }

    /// 展开入口与管理按钮并列，进度、异常和介绍都留在同一轮廓内。
    fn extension_card(
        &self,
        status: &ExtensionStatus,
        notice: Option<CatalogNotice>,
        first: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let tokens = theme::semantic(cx);
        let busy = busy(status);
        let error = matches!(status.operation, OperationState::Error { .. });
        let pending = self.extensions_expanded.get(&status.id);
        let expanded = pending.is_some();
        let offline = self.settings.general.offline_mode;
        let title = name(&status.id);
        let description = i18n::t(&format!("preferences:extensions.{}.description", status.id));
        let button = |key: &'static str, action: Action| {
            let id = status.id.clone();
            let label = i18n::t(&format!("preferences:extensions.{key}"));
            let entity = cx.entity().downgrade();
            Button::new(format!("extension-{id}-{key}"), label.clone())
                .small()
                .accessibility_label(format!("{title} · {label}"))
                .disabled(busy || (matches!(action, Action::Refresh) && self.extensions_refreshing))
                .on_click(move |_, window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.run_extension_action(id.clone(), action, window, cx);
                    });
                })
        };
        let controls = if status.installed.is_some() {
            let id = status.id.clone();
            let label = i18n::t("preferences:extensions.settings");
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .max_w_full()
                    .items_center()
                    .justify_end()
                    .gap(space(2.))
                    .child(
                        Button::new(format!("extension-{id}-settings"), label.clone())
                            .small()
                            .accessibility_label(format!("{title} · {label}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_extension_page(id.clone(), window, cx);
                            })),
                    )
                    .child(button("uninstall", Action::Uninstall).danger_outline()),
            )
        } else if !error
            && !needs_newer_macos(&status.id)
            && ((status.catalog.is_some() && !offline) || busy)
        {
            Some(div().child(button("install", Action::Install).loading(busy)))
        } else {
            None
        };
        let id = status.id.clone();
        let message = entry_status(status, notice);
        // 展开入口铺满标题行，管理按钮作为同级控件独立接收鼠标和键盘事件。
        let toggle = div()
            .id(SharedString::from(format!("extension-{id}-toggle")))
            .role(gpui::Role::Button)
            .aria_label(title.clone())
            .aria_description(description.clone())
            .aria_expanded(expanded)
            .tab_index(0)
            .absolute()
            .inset_0()
            .rounded_t(space(2.5))
            .when(!expanded && message.is_none(), |button| {
                button.rounded_b(space(2.5))
            })
            .cursor_pointer()
            .focus_visible(|style| style.bg(tokens.accent.subtle))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_extension_details(&id, cx);
            }));
        let label = div()
            .flex()
            .items_center()
            .gap(space(3.))
            .flex_1()
            .flex_basis(rems(16.))
            .min_w_0()
            .min_h(space(16.))
            .py(space(2.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(space(9.))
                    .rounded(space(2.))
                    .bg(tokens.accent.subtle)
                    .child(icon(&status.id).view(rems(1.1875), tokens.accent.text)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(space(1.))
                    .child(extension_heading(status, notice, tokens))
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .line_height(space(4.5))
                            .text_color(tokens.text.secondary)
                            .child(description),
                    ),
            );
        let arrow = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(space(8.))
            .mr(space(-2.))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(rems(1.))
                    .color(tokens.text.secondary)
                    .when(!expanded, |icon| {
                        icon.rotate(radians(-std::f32::consts::FRAC_PI_2))
                    }),
            );
        let header = div()
            .relative()
            .flex()
            .items_center()
            .gap(space(3.))
            .mx(-SECTION_INSET)
            .px(SECTION_INSET)
            .py(space(2.))
            .child(toggle)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x(space(4.))
                    .gap_y(space(1.))
                    .items_center()
                    .child(label)
                    .children(controls.map(|buttons| {
                        buttons
                            .ml_auto()
                            .cursor_default()
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                    })),
            )
            .child(arrow);
        let anchor = if first {
            "extensions.manager"
        } else {
            match status.id.as_str() {
                "ocr" => "extensions.ocr",
                "wetype" => "extensions.wetype",
                "translate" => "extensions.translate",
                _ => "extensions.screenshot",
            }
        };
        let mut card =
            section_body(tokens).child(self.target_row(anchor, header.into_any_element(), cx));
        if let Some(message) = message {
            let retry = error && !offline && !needs_newer_macos(&status.id);
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(space(2.))
                    .pl(space(12.))
                    .pb(space(3.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex_basis(rems(8.))
                            .kp_text(TextSize::Xs)
                            .text_color(if error {
                                tokens.status.danger.text
                            } else {
                                tokens.text.secondary
                            })
                            .child(message),
                    )
                    .when(retry, |row| {
                        row.child(div().ml_auto().child(button("retry", Action::Refresh)))
                    }),
            );
        }
        if let Some(pending) = pending {
            card = reveal_expanded(card, pending, &self.scroll).child(details(&status.id, tokens));
            if status.id == "ocr" && status.installed.is_none() && self.image_text_row_visible() {
                card = card.child(self.render_image_text_status(false, cx));
            }
        }
        // GPUI 按元素 ID 跟踪悬停，整卡必须能独立响应移入和移出。
        card.id(SharedString::from(format!("extension-{}-card", status.id)))
            .hover(|style| style.bg(tokens.surface.raised.blend(tokens.fill.faint)))
            .into_any_element()
    }
}

/// 展开后尽量让内容完整可见；超过一屏时从标题开始读，不干预后续手动滚动。
pub(super) fn reveal_expanded(
    content: gpui::Div,
    pending: &Rc<Cell<bool>>,
    scroll: &ScrollHandle,
) -> gpui::Div {
    let pending = pending.clone();
    let scroll = scroll.clone();
    content.on_children_prepainted(move |bounds, window, _| {
        if !pending.replace(false) {
            return;
        }
        if let (Some(first), Some(last)) = (bounds.first(), bounds.last()) {
            let mut region = *first;
            let padding = space(2.).to_pixels(window.rem_size());
            region.origin.y -= padding;
            region.size.height =
                (last.bottom() - region.origin.y + padding).min(scroll.bounds().size.height);
            super::search::scroll_row_into_view(&scroll, region, None, window);
        }
    })
}

/// 目录刷新会同时写入所有扩展。只合并同一次目录错误，单项的操作失败仍显示在本项内。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CatalogNotice {
    Offline,
    Service,
    Failed,
    Unavailable,
    ModelsUnavailable,
    Partial,
}

/// 只有刷新整份目录失败才会同时清空所有可用版本并写入相同的错误。
pub(super) fn shared_catalog_error(entries: &[ExtensionStatus]) -> bool {
    let Some(OperationState::Error { message }) = entries.first().map(|s| &s.operation) else {
        return false;
    };
    entries.len() > 1 && entries.iter().all(|s| {
        s.catalog.is_none()
            && matches!(&s.operation, OperationState::Error { message: other } if message == other)
    })
}

/// 根据当前目录快照决定是否显示共用提示，单个扩展的失败仍归到本项。
fn catalog_notice(entries: &[ExtensionStatus]) -> Option<CatalogNotice> {
    if shared_catalog_error(entries) {
        return Some(CatalogNotice::Failed);
    }
    let mut missing = false;
    let mut available = false;
    for status in entries {
        if status.installed.is_some() || needs_newer_macos(&status.id) {
            continue;
        }
        if status.catalog.is_some() || busy(status) {
            available = true;
        } else if matches!(status.operation, OperationState::Idle) {
            missing = true;
        }
    }
    missing.then_some(if available {
        CatalogNotice::Partial
    } else {
        CatalogNotice::Unavailable
    })
}

/// 目录提示已说明的内容不在每个条目下重复。系统版本限制和进行中的任务始终就近展示。
fn entry_status(status: &ExtensionStatus, notice: Option<CatalogNotice>) -> Option<SharedString> {
    if needs_newer_macos(&status.id) && status.installed.is_none() && !busy(status) {
        return Some(i18n::t("preferences:extensions.screenshot.needsMac"));
    }
    match status.operation {
        OperationState::Error { .. } if notice == Some(CatalogNotice::Failed) => None,
        OperationState::Idle if status.installed.is_none() && status.catalog.is_none() => None,
        _ => status_text(status),
    }
}

/// 自动更新始终开启；状态行只展示操作进度、错误或不可用状态。
pub(super) fn status_text(status: &ExtensionStatus) -> Option<SharedString> {
    match &status.operation {
        OperationState::Downloading { progress } => {
            let percent = (progress.progress.unwrap_or(0.0).clamp(0.0, 1.0) * 100.0)
                .round()
                .to_string();
            return Some(i18n::t_args(
                "preferences:extensions.downloading",
                &[("percent", &percent)],
            ));
        }
        OperationState::Installing => return Some(i18n::t("preferences:extensions.installing")),
        OperationState::Error { message } => return Some(message.clone().into()),
        OperationState::Idle => {}
    }
    if status.installed.is_some() {
        return None;
    }
    if needs_newer_macos(&status.id) {
        return Some(i18n::t("preferences:extensions.screenshot.needsMac"));
    }
    status
        .catalog
        .is_none()
        .then(|| i18n::t("preferences:extensions.unavailable"))
}

/// 截图扩展用 ScreenCaptureKit，macOS 12.3 起才有。
#[cfg(target_os = "macos")]
fn needs_newer_macos(id: &str) -> bool {
    id == "screenshot" && !objc2::available!(macos = 12.3)
}

#[cfg(target_os = "windows")]
fn needs_newer_macos(_: &str) -> bool {
    false
}

/// 名称、启用状态和版本或下载大小占同一行，窄窗允许按信息单元换行。
fn extension_heading(
    status: &ExtensionStatus,
    notice: Option<CatalogNotice>,
    tokens: &SemanticTokens,
) -> gpui::Div {
    let status_label = status.installed.as_ref().map(|installed| {
        if installed.enabled {
            Tag::new(i18n::t("preferences:extensions.stateEnabled")).color(TagColor::Success)
        } else {
            Tag::new(i18n::t("preferences:extensions.stateDisabled"))
        }
    });
    let metadata = metadata(status).or_else(|| {
        (notice == Some(CatalogNotice::Partial)
            && !needs_newer_macos(&status.id)
            && matches!(status.operation, OperationState::Idle))
        .then(|| i18n::t("preferences:extensions.catalog.notAvailable"))
    });
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(space(2.))
        .gap_y(space(1.))
        .child(
            div()
                .text_size(theme::px_rems(15.))
                .line_height(space(5.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(name(&status.id)),
        )
        .children(status_label)
        .children(metadata.map(|metadata| {
            div()
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .child(metadata)
        }))
}

/// 宽窗里短标题与说明并排。放大字号或窗口变窄时允许说明整段落到标题下方。
fn details(id: &str, tokens: &SemanticTokens) -> gpui::AnyElement {
    let parts = ["feature", "how", "privacy"].map(|part| {
        div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(space(3.))
            .gap_y(space(1.))
            .child(
                div()
                    .w(rems(6.5))
                    .kp_text(TextSize::Sm)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(i18n::t(&format!("preferences:extensions.details.{part}"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex_basis(rems(16.))
                    .kp_text(TextSize::Sm)
                    .text_color(tokens.text.secondary)
                    .child(i18n::t(&format!("preferences:extensions.{id}.{part}"))),
            )
    });
    div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(tokens.border.divider)
        .py(space(4.))
        .gap(space(3.))
        .children(parts)
        .into_any_element()
}

/// 版本或下载大小紧跟卡片标题，不再占用独立设置行。
fn metadata(status: &ExtensionStatus) -> Option<SharedString> {
    status
        .installed
        .as_ref()
        .map(|installed| installed.version.clone().into())
        .or_else(|| {
            status
                .catalog
                .as_ref()
                .map(|catalog| text::format_bytes(catalog.size).into())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kwikpaste_core::extensions::InstalledExtension;
    use kwikpaste_updater::DownloadProgress;

    fn missing(id: &str) -> ExtensionStatus {
        ExtensionStatus {
            id: id.to_owned(),
            catalog: None,
            installed: None,
            operation: OperationState::Idle,
            update_available: false,
            ocr_model_ready: false,
        }
    }

    #[test]
    fn missing_versions_have_one_notice_and_no_repeated_row_labels() {
        let mut statuses = ["ocr", "translate", "wetype"].map(missing);
        let notice = catalog_notice(&statuses);
        assert_eq!(notice, Some(CatalogNotice::Unavailable));
        assert!(statuses.iter().all(|s| entry_status(s, notice).is_none()));

        statuses[0].operation = OperationState::Installing;
        let partial = catalog_notice(&statuses);
        assert_eq!(partial, Some(CatalogNotice::Partial));
        assert_eq!(
            entry_status(&statuses[0], partial),
            Some(i18n::t("preferences:extensions.installing"))
        );
        assert_eq!(entry_status(&statuses[1], partial), None);
    }

    #[test]
    fn only_matching_catalog_failures_are_merged() {
        let mut statuses = ["ocr", "translate", "wetype"].map(missing);
        for status in &mut statuses {
            status.operation = OperationState::Error {
                message: "catalog unavailable".into(),
            };
        }
        let notice = catalog_notice(&statuses);
        assert_eq!(notice, Some(CatalogNotice::Failed));
        assert!(statuses.iter().all(|s| entry_status(s, notice).is_none()));

        statuses[0].operation = OperationState::Error {
            message: "install failed".into(),
        };
        assert_eq!(catalog_notice(&statuses), None);
        assert_eq!(
            entry_status(&statuses[0], None).as_deref(),
            Some("install failed")
        );
        assert_eq!(catalog_notice(&statuses[..1]), None);
    }

    #[test]
    fn card_status_follows_availability_version_and_operation() {
        let mut status = missing("ocr");
        assert_eq!(
            status_text(&status),
            Some(i18n::t("preferences:extensions.unavailable"))
        );
        assert_eq!(metadata(&status), None);
        status.catalog = Some(
            serde_json::from_value(serde_json::json!({
                "id": "ocr", "version": "1.2.3", "protocol": 1, "size": 1258291,
                "signature": "", "url": "https://example.invalid/ocr",
                "notesZh": "", "notesEn": ""
            }))
            .expect("有效目录夹具"),
        );
        assert_eq!(status_text(&status), None);
        assert_eq!(metadata(&status).as_deref(), Some("1.2 MB"));
        assert_eq!(catalog_notice(std::slice::from_ref(&status)), None);
        assert_eq!(
            catalog_notice(&[status.clone(), missing("translate")]),
            Some(CatalogNotice::Partial)
        );
        status.installed = Some(InstalledExtension {
            version: "1.0.0".to_owned(),
            protocol: 1,
            enabled: true,
            ocr_usage: None,
        });
        assert_eq!(metadata(&status).as_deref(), Some("1.0.0"));
        assert_eq!(status_text(&status), None);
        status.update_available = true;
        assert_eq!(status_text(&status), None);
        status.operation = OperationState::Downloading {
            progress: DownloadProgress {
                downloaded: 51,
                total: Some(100),
                progress: Some(0.51),
            },
        };
        assert_eq!(
            status_text(&status),
            Some(i18n::t_args(
                "preferences:extensions.downloading",
                &[("percent", "51")],
            ))
        );
        status.operation = OperationState::Installing;
        assert_eq!(
            status_text(&status),
            Some(i18n::t("preferences:extensions.installing"))
        );
        status.operation = OperationState::Error {
            message: "test failure".to_owned(),
        };
        assert_eq!(status_text(&status).as_deref(), Some("test failure"));
        status.operation = OperationState::Idle;
        status.catalog = None;
        status.update_available = false;
        assert_eq!(status_text(&status), None);
        assert_eq!(metadata(&status).as_deref(), Some("1.0.0"));
        assert_eq!(catalog_notice(&[status]), None);
    }
}
