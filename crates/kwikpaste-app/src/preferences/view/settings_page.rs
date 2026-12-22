//! 偏好窗口的内容区。列表、搜索、详情的滚动位置相互独立。
use super::*;
use gpui::AnyElement;

/// 仅区分实际切换的页面。输入的搜索词、开关值和异步保存结果不重启动效。
#[derive(PartialEq)]
enum Page {
    Tab(TabId, usize),
    Search,
    Detail(&'static str),
    Extension(String),
}

impl Page {
    /// 短时间内连切共用第一次入场的剩余时间，标题、焦点与命中区立即更新。
    fn progress(self, window: &mut Window, cx: &App) -> f32 {
        if cx.reduce_motion() {
            return 1.;
        }
        window.with_global_id("preferences-page-motion".into(), |id, window| {
            window.with_element_state(id, |last: Option<(Page, motion::Entrance)>, window| {
                let entrance = match last {
                    Some((previous, clock)) if previous == self || clock.running() => clock,
                    _ => motion::Entrance::start(cx),
                };
                let [progress] = entrance.sample(window, cx);
                (progress, (self, entrance))
            })
        })
    }
}

impl Preferences {
    /// 规则编辑、优先级和空间分析都从原位置进入，详情里不再嵌套一层列表。
    pub(super) fn open_settings_detail(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_focused_input(window, cx);
        self.settings_detail = Some(id);
        self.detail_scroll.set_offset(gpui::point(px(0.), px(0.)));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn close_settings_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_focused_input(window, cx);
        if self.shortcut_detail.is_some() {
            self.close_shortcut_detail(cx);
            window.focus(&self.focus, cx);
            return;
        }
        self.settings_detail = None;
        if self.extension_page.take().is_some() {
            self.reveal_sidebar_tab = true;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 切换结果时保留进入搜索前的页面状态，只有选中结果才实际导航。
    pub(super) fn render_page(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let tab = schema::tabs(portable).iter().find(|tab| tab.id == self.tab);
        let searching = !self.search_query.trim().is_empty();
        let inline_search = Self::narrow_window(window)
            && (self.search_expanded || searching || self.search.is_focused(window, cx));
        let inset = if Self::narrow_window(window) {
            px(12.)
        } else if self.compact_page(window) {
            space(5.).to_pixels(window.rem_size())
        } else {
            space(8.).to_pixels(window.rem_size())
        };
        let tokens = theme::semantic(cx);
        let mut blocks = Vec::new();
        let mut pinned_header = None;
        let mut strip = false;
        let mut title = text::tab_title(self.tab);
        let mut back = false;
        let mut result_count = None;
        let mut scroll = &self.scroll;
        let section_index = match self.tab {
            TabId::Appearance => self.appearance_section,
            TabId::Shortcuts => self.shortcut_section,
            TabId::Sync => usize::from(self.remote.view == remote_sync::SyncView::Remote),
            _ => 0,
        };
        let page = if searching {
            Page::Search
        } else if let Some(id) = self.shortcut_detail.or(self.settings_detail) {
            Page::Detail(id)
        } else if let Some(id) = &self.extension_page {
            Page::Extension(id.clone())
        } else {
            Page::Tab(self.tab, section_index)
        };
        let mut opacity = theme::components(cx)
            .entrance
            .page
            .at(page.progress(window, cx));
        if searching {
            scroll = &self.search_scroll;
            title = i18n::t("preferences:search.title");
            let (count, rows) = self.render_search_results(window, cx);
            result_count = (count > 0).then_some(count);
            blocks = rows;
        } else if let Some(id) = self.shortcut_detail {
            scroll = &self.shortcut_scroll;
            back = true;
            title = i18n::t(&format!("preferences:schema.settings.{id}.title"));
            blocks.push(self.render_shortcut_detail(id, cx));
        } else if let Some(status) = self.open_extension(cx) {
            title = extensions::name(&status.id);
            back = true;
            scroll = &self.detail_scroll;
            blocks.extend(self.render_extension_page(&status, cx));
        } else if let Some(tab) = tab {
            let detail = self.settings_detail.and_then(|id| {
                tab.sections
                    .iter()
                    .flat_map(|section| &section.settings)
                    .find(|setting| setting.id == id)
            });
            if let Some(setting) = detail {
                back = true;
                scroll = &self.detail_scroll;
                title = text::setting_title(setting);
                let description = text::setting_description(setting);
                let mut body = div().flex().flex_col().gap(space(3.));
                if !description.is_empty() && !matches!(setting.control, Control::StorageOverview) {
                    body = body.child(
                        div()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.secondary)
                            .child(description),
                    );
                }
                blocks.push(
                    body.child(self.with_save_feedback(
                        setting,
                        self.render_setting(setting, true, window, cx),
                        cx,
                    ))
                    .into_any_element(),
                );
            } else if matches!(self.tab, TabId::Appearance | TabId::Shortcuts) {
                let cards = self.tab == TabId::Appearance && self.appearance_section == 2;
                let region = appearance_preview::card_region(window, self.preview_expanded);
                let pin_tabs = cards && region.pin_tabs();
                strip = cards && region == appearance_preview::CardRegion::Strip;
                if cards && region.pin_sample() {
                    // 短窗口只保留一份缩略示例，页签随设置滚动，让控件和名称能同时显示。
                    pinned_header = Some(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .px(inset)
                            .pt(space(1.))
                            .gap(space(3.5))
                            .pb(space(2.))
                            .child(self.appearance_preview(window, cx))
                            .when(pin_tabs, |area| {
                                area.child(self.section_tabs(tab, self.appearance_section, cx))
                            }),
                    );
                } else if self.tab == TabId::Appearance {
                    blocks.push(self.appearance_preview(window, cx));
                }
                let mut group = div()
                    .flex()
                    .flex_col()
                    .gap(space(3.))
                    .when(!pin_tabs, |group| {
                        group.child(self.section_tabs(tab, section_index, cx))
                    });
                // 页签和实时预览保持原亮度，只让替换的设置块入场。
                if let Some(section) = tab.sections.get(section_index)
                    && let Some(body) = self.render_section(section, false, window, cx)
                {
                    group = group.child(div().opacity(opacity).child(body));
                }
                opacity = 1.;
                blocks.push(group.into_any_element());
            } else {
                if self.tab == TabId::Sync {
                    // 两种同步可以同时开启。滚到内容设置时也要能辨认正在调整哪一种。
                    pinned_header = Some(
                        div()
                            .flex_none()
                            .px(inset)
                            .pt(space(1.))
                            .pb(space(2.))
                            .child(self.sync_tabs(cx)),
                    );
                }
                blocks.extend(tab.sections.iter().filter_map(|section| {
                    self.render_section(section, tab.sections.len() > 1, window, cx)
                }));
            }
        }

        let content = ScrollArea::new("preferences-scroll", scroll)
            .when(searching, |area| area.direct_children())
            .flex()
            .flex_col()
            .px(inset)
            .pt(space(1.))
            .pb(space(if strip { 2. } else { 6. }))
            .gap(if searching {
                space(0.)
            } else if self.tab == TabId::Appearance {
                space(3.5)
            } else {
                space(6.)
            })
            .children(blocks);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(rems(if strip && !inline_search {
                2.25
            } else if kwikpaste_ui::DRAWS_TITLE_BAR {
                3.25
            } else {
                4.5
            }))
            .px(inset)
            .gap(space(2.))
            .when(inline_search, |header| {
                header.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::sidebar_search(&self.search)),
                )
            })
            .when(back && !inline_search, |header| {
                let parent = self
                    .shortcut_detail
                    .and_then(|_| self.open_extension(cx))
                    .map(|status| extensions::name(&status.id))
                    .unwrap_or_else(|| text::tab_title(self.tab));
                let label = i18n::t_args("preferences:navigation.back", &[("page", &parent)]);
                header.child(
                    kwikpaste_ui::icon_button(
                        cx,
                        "preferences-detail-back",
                        kwikpaste_ui::Glyph::Path(PrefIcon::ArrowLeft.path()),
                        label,
                        None,
                        kwikpaste_ui::IconButtonLook::Text,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.close_settings_detail(window, cx)),
                    ),
                )
            })
            .when(!inline_search, |header| {
                header.child(
                    div()
                        .id("preferences-page-title")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label(title.clone())
                        .min_w_0()
                        .truncate()
                        .text_size(rems(1.25))
                        .line_height(rems(1.75))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                )
            })
            .when(
                self.tab == TabId::Sync && !searching && !inline_search,
                |header| {
                    header.child(
                        div()
                            .ml_auto()
                            .min_w_0()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.secondary)
                            .child(i18n::t("preferences:remoteSync.views.hint")),
                    )
                },
            )
            .when_some(result_count.filter(|_| !inline_search), |header, count| {
                header.child(
                    div()
                        .ml_auto()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .child(i18n::t_args(
                            "preferences:search.count",
                            &[("count", &count.to_string())],
                        )),
                )
            });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(crate::platform::material::preferences_surface(cx))
            .child(kwikpaste_ui::TitleBar::new())
            .child(header)
            .children(pinned_header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(opacity < 1., |body| body.opacity(opacity))
                    .child(content),
            )
    }

    /// 同步、外观和快捷键的子页面都使用同一种导航。
    fn section_tabs(&self, tab: &schema::Tab, current: usize, cx: &mut Context<Self>) -> gpui::Div {
        self.page_tabs(
            tab.sections
                .iter()
                .map(|section| (section.id, text::section_title(section))),
            current,
            cx,
        )
    }

    pub(super) fn page_tabs(
        &self,
        tabs: impl IntoIterator<Item = (&'static str, SharedString)>,
        current: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = theme::semantic(cx);
        motion::indicator(
            self.tab.key(),
            move |_, _, _| Some(current),
            |mut bounds, window, cx| {
                bounds.origin.y = bounds.bottom() - px(2.);
                bounds.size.height = px(2.);
                window.paint_quad(gpui::fill(bounds, theme::semantic(cx).accent.solid));
            },
        )
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(space(6.))
        .border_b_1()
        .border_color(tokens.border.divider)
        .children(tabs.into_iter().enumerate().map(|(index, (id, label))| {
            let selected = index == current;
            div()
                .id(id)
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(selected)
                .tab_index(0)
                .flex()
                .items_center()
                .h(space(10.))
                .kp_text(TextSize::Sm)
                .border_b_2()
                .border_color(tokens.accent.solid.opacity(0.))
                .text_color(tokens.text.secondary)
                .cursor_pointer()
                .when(selected, |item| {
                    item.text_color(tokens.text.primary)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .hover(|style| style.text_color(tokens.text.primary))
                .focus_visible(|style| style.text_color(tokens.accent.text))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if selected {
                        return;
                    }
                    this.commit_focused_input(window, cx);
                    this.stop_recording(cx);
                    match this.tab {
                        TabId::Appearance => {
                            this.appearance_section = index;
                            this.card_sample = Default::default();
                        }
                        TabId::Shortcuts => this.shortcut_section = index,
                        TabId::Sync => this.set_sync_view(
                            if index == 0 {
                                remote_sync::SyncView::Lan
                            } else {
                                remote_sync::SyncView::Remote
                            },
                            cx,
                        ),
                        _ => return,
                    }
                    this.highlighted = None;
                    this.scroll.set_offset(gpui::point(px(0.), px(0.)));
                    cx.notify();
                }))
        }))
    }

    /// 高级项就近展开，目标锚点放在实际设置行上，避免从搜索返回时滚到分组顶部。
    fn render_section(
        &self,
        section: &schema::Section,
        show_title: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.tab == TabId::Extensions && section.id != "extensions" {
            return None;
        }
        let tokens = theme::semantic(cx);
        let expanded = self.advanced_expanded.contains(section.id);
        let expansion = motion::toggle(
            (gpui::ElementId::from(section.id), "more"),
            expanded,
            theme::motion::FAST,
            window,
            cx,
        );
        let mut visible = Vec::new();
        let mut advanced = false;
        for setting in &section.settings {
            if !self.setting_available(setting, cx) {
                continue;
            }
            if setting.id != "appearance.headerRow" && setting.is_collapsed(&self.settings) {
                continue;
            }
            if setting.advanced {
                advanced = true;
                if !expanded {
                    continue;
                }
            }
            visible.push(setting);
        }
        if visible.is_empty() && !advanced {
            return None;
        }
        // 自带页签或多个分组的页面自己画边界，避免在设置组里再嵌套一整页。
        if let [setting] = visible.as_slice() {
            match setting.control {
                Control::LanSync => return Some(self.render_sync_page(cx)),
                Control::Extensions => return Some(self.render_extensions(cx)),
                Control::PanelShortcuts => return Some(self.render_panel_shortcuts(cx)),
                _ => {}
            }
        }
        let mut title = section_heading(
            &text::tab_title(self.tab),
            text::section_title(section),
            false,
            show_title,
        );
        if visible.len() == 1
            && title.as_ref()
                == visible
                    .first()
                    .map(|setting| text::setting_title(setting))
                    .as_ref()
        {
            title = None;
        }
        let mut rows = Vec::new();
        let mut first_group = None;
        // 展开后按钮保持原位，用户可以在同一处收起。
        for setting in visible {
            // 同一页签内只有第二组出现时才需要局部标题。
            let group = match setting.id {
                "appearance.textMaxLines" => Some(i18n::t("preferences:navigation.cardLimits")),
                "shortcuts.screenshot" => Some(extensions::name("screenshot")),
                _ => None,
            };
            if let Some(group) = group
                && !rows.is_empty()
            {
                first_group = Some(section_block(
                    title.take(),
                    None,
                    std::mem::take(&mut rows),
                    tokens,
                ));
                title = Some(group);
            }
            let first = rows.is_empty() || (advanced && setting.advanced);
            if advanced && setting.advanced {
                rows.push(self.more_options(section, expanded, expansion, cx));
                advanced = false;
            }
            let row = match setting.control {
                Control::Switch
                    if setting.id == "appearance.headerRow"
                        && setting.is_collapsed(&self.settings) =>
                {
                    self.density_hint(setting, cx)
                }
                Control::StorageOverview => self.render_storage_summary(cx),
                Control::CaptureOrder
                | Control::CustomRules
                | Control::AutoGroupRules
                | Control::RetentionRules => self.detail_link(setting, first, cx),
                _ => self.render_setting(setting, first, window, cx),
            };
            let id = setting.id;
            let row = self.with_save_feedback(setting, row, cx);
            let row = self.target_row(id, row, cx);
            rows.push(if setting.advanced {
                div()
                    .when(!Self::narrow_window(window), |row| row.pl(space(5.)))
                    .when(expansion < 1., |row| {
                        row.opacity(theme::components(cx).entrance.options.at(expansion))
                    })
                    .child(row)
                    .into_any_element()
            } else {
                row
            });
        }
        if advanced {
            rows.push(self.more_options(section, expanded, expansion, cx));
        }
        let section = section_block(title, None, rows, tokens);
        Some(if let Some(first_group) = first_group {
            div()
                .flex()
                .flex_col()
                .gap(space(5.))
                .child(first_group)
                .child(section)
                .into_any_element()
        } else {
            section
        })
    }

    /// 密度由预设控制时在原位置解锁，显式切换后继续使用已有自定义尺寸。
    fn density_hint(&self, setting: &Setting, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let density = match self.settings.clipboard.display.density {
            kwikpaste_core::settings::ListDensity::Comfortable => "comfortable",
            kwikpaste_core::settings::ListDensity::Compact => "compact",
            _ => "standard",
        };
        let name = i18n::t(&format!(
            "preferences:schema.settings.appearance.listDensity.options.{density}"
        ));
        let description = i18n::t_args("preferences:navigation.headerHint", &[("density", &name)]);
        let button = Button::new(
            "appearance-density-hint",
            i18n::t("preferences:navigation.customDensity"),
        )
        .link()
        .on_click(cx.listener(|this, _, _, cx| {
            this.update("clipboard.display.density", json!("custom"), cx)
        }));
        setting_row(
            true,
            text::setting_title(setting),
            description,
            Some(button.into_any_element()),
            tokens,
        )
    }

    /// 把较长的编辑列表放到二级页，在入口处显示已有规则数量。
    fn detail_link(&self, setting: &Setting, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let tokens = theme::semantic(cx);
        let id = setting.id;
        let title = text::setting_title(setting);
        let clipboard = &self.settings.clipboard;
        let count = match setting.control {
            Control::CustomRules => Some(clipboard.custom_rules.len()),
            Control::AutoGroupRules => Some(clipboard.auto_group_rules.len()),
            Control::RetentionRules => Some(clipboard.history.rules.len()),
            _ => None,
        };
        let summary = match count {
            Some(0) => i18n::t("preferences:navigation.off"),
            Some(n) => i18n::t_args("preferences:navigation.rules", &[("count", &n.to_string())]),
            None => i18n::t("preferences:navigation.details"),
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(format!("{title} {summary}"))
            .tab_index(0)
            .mx(space(-2.))
            .px(space(2.))
            .rounded(theme::radius::MD)
            .cursor_pointer()
            .hover(|style| style.bg(tokens.fill.faint))
            .focus_visible(|style| style.bg(tokens.accent.subtle))
            .child(
                row_frame(first, tokens)
                    .flex_wrap()
                    .gap_y(space(2.))
                    .child(
                        row_label(title, text::setting_description(setting), tokens)
                            .flex_basis(rems(10.)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .ml_auto()
                            .items_center()
                            .gap(space(1.5))
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.secondary)
                            .child(summary)
                            .child(PrefIcon::ChevronRight.view(rems(1.), tokens.text.muted)),
                    ),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_settings_detail(id, window, cx)),
            )
            .into_any_element()
    }

    fn more_options(
        &self,
        section: &schema::Section,
        expanded: bool,
        expansion: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = theme::semantic(cx);
        let id = section.id;
        let label = match id {
            "startup" | "window" | "capture" | "deleteProtection" => {
                i18n::t(&format!("preferences:navigation.options.{id}"))
            }
            _ => i18n::t_args(
                "preferences:navigation.more",
                &[("section", &text::section_title(section))],
            ),
        };
        div()
            .id(SharedString::from(format!("preferences-more-{id}")))
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(expanded)
            .tab_index(0)
            .flex()
            .items_center()
            .gap(space(1.5))
            .min_h(space(11.))
            .py(space(2.))
            .border_t_1()
            .border_color(tokens.border.divider)
            .kp_text(TextSize::Sm)
            .cursor_pointer()
            .text_color(tokens.text.secondary)
            .when(expanded, |item| {
                item.font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(tokens.text.primary)
            })
            .hover(|style| style.text_color(tokens.text.primary))
            .focus_visible(|style| style.text_color(tokens.accent.text))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(rems(0.875))
                    .rotate(gpui::radians(
                        (expansion - 1.) * std::f32::consts::FRAC_PI_2,
                    )),
            )
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.commit_focused_input(window, cx);
                if !this.advanced_expanded.remove(id) {
                    this.advanced_expanded.insert(id);
                }
                cx.notify();
            }))
            .into_any_element()
    }
}
