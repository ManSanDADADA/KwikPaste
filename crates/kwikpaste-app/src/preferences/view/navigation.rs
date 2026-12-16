//! 偏好窗口的导航、搜索框及页面间跳转。侧栏展开状态持久化，搜索临时展开不改用户偏好。
use super::*;

impl Preferences {
    /// 先保证当前项可见。点开扩展目录时顺带露出放得下的子项，避免短窗口把父项顶出视口。
    fn reveal_nav_item(&self, index: usize, children: usize, window: &mut Window) {
        let handle = self.sidebar_scroll.clone();
        window.on_next_frame(move |window, _| {
            let mut target = index;
            if let Some(parent) = handle.bounds_for_item(index) {
                let bottom = parent.top() + handle.bounds().size.height;
                for child in index + 1..=index + children {
                    if handle
                        .bounds_for_item(child)
                        .is_none_or(|row| row.bottom() > bottom)
                    {
                        break;
                    }
                    target = child;
                }
            }
            handle.scroll_to_item(target);
            window.refresh();
        });
    }

    /// 侧栏宽度过渡的进度（0–1，已缓动）；没有过渡时为 `None`。
    fn sidebar_progress(&mut self, window: &mut Window) -> Option<f32> {
        let start = self.sidebar_transition?;
        let linear = start.elapsed().as_secs_f32() / SIDEBAR_TRANSITION.as_secs_f32();
        if linear >= 1. {
            self.sidebar_transition = None;
            return None;
        }

        window.request_animation_frame();
        // 缓出（三次）：开头快、收尾慢。
        Some(1. - (1. - linear).powi(3))
    }

    /// 列表分栏和搜索至少保留约 20 rem，极窄时只临时收起侧栏。
    pub(super) fn narrow_window(window: &Window) -> bool {
        window.viewport_size().width < rems(SIDEBAR_WIDTH + 20.).to_pixels(window.rem_size())
    }

    fn using_icon_sidebar(&self, window: &Window) -> bool {
        if Self::narrow_window(window) {
            !self.narrow_sidebar_open
        } else {
            self.sidebar_collapsed && !self.search_expanded
        }
    }

    /// 根据侧栏占用后的可用宽度切换窄布局，字号放大时同步调整。
    pub(super) fn compact_page(&self, window: &Window) -> bool {
        let sidebar = if self.using_icon_sidebar(window) {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            SIDEBAR_WIDTH
        };
        window.viewport_size().width < rems(sidebar + 38.).to_pixels(window.rem_size())
    }

    pub(super) fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let tabs = schema::tabs(portable);
        let tokens = theme::semantic(cx);
        let component_tokens = theme::components(cx).preferences;
        let narrow = Self::narrow_window(window);
        if !narrow {
            self.narrow_sidebar_open = false;
        }
        let collapsed = self.using_icon_sidebar(window);
        let searching = !self.search_query.trim().is_empty();
        let progress = self.sidebar_progress(window);
        let (from, to) = if collapsed {
            (SIDEBAR_WIDTH, SIDEBAR_COLLAPSED_WIDTH)
        } else {
            (SIDEBAR_COLLAPSED_WIDTH, SIDEBAR_WIDTH)
        };
        let width = progress.map_or(to, |progress| from + (to - from) * progress);
        // 过渡中文字仍在：收起时前半程淡出，展开时后半程淡入；侧栏裁掉放不下的部分。
        let show_labels = !collapsed || progress.is_some();
        let label_opacity = progress.map_or(1., |progress| {
            if collapsed {
                (1. - progress * 2.).max(0.)
            } else {
                (progress * 2. - 1.).max(0.)
            }
        });
        // 二级项的缩进跟着侧栏宽度一起过渡，收起后和一级图标对齐。
        let nested_indent = NESTED_NAV_INDENT
            * match (collapsed, progress) {
                (true, Some(progress)) => 1. - progress,
                (true, None) => 0.,
                (false, Some(progress)) => progress,
                (false, None) => 1.,
            };
        let nav_item = |key: gpui::ElementId,
                        title: gpui::SharedString,
                        icon: PrefIcon,
                        selected: bool,
                        nested: bool| {
            div()
                .id(key)
                .role(Role::Tab)
                .aria_label(title.clone())
                .aria_selected(selected)
                .tab_index(0)
                .flex()
                .flex_none()
                .items_center()
                .when(!show_labels, |item| item.justify_center())
                .gap(space(2.5))
                .w_full()
                .h(rems(2.25))
                .px(space(2.5))
                .when(i18n::language() == i18n::Language::EnUs, |row| {
                    row.gap(space(2.)).pr(space(1.))
                })
                .when(nested, |item| item.pl(space(2.5 + nested_indent)))
                .rounded(theme::radius::LG)
                .kp_text(TextSize::Sm)
                // 选中项是中性灰底（同剪贴板面板的当前项），悬停浅一档。
                .when(selected, |item| {
                    item.bg(component_tokens.nav_selected)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(tokens.text.primary)
                })
                .when(!selected, |item| {
                    item.text_color(tokens.text.secondary).hover(|style| {
                        style
                            .bg(component_tokens.nav_hover)
                            .text_color(tokens.text.primary)
                    })
                })
                .focus_visible(|style| style.bg(tokens.fill.strong))
                .cursor_pointer()
                .child(icon.view(
                    rems(1.),
                    if selected {
                        tokens.accent.text
                    } else {
                        tokens.text.secondary
                    },
                ))
                // 收起时只留图标，名称放进提示。
                .when(
                    !show_labels || i18n::language() == i18n::Language::EnUs,
                    |item| item.kp_tooltip(title.clone()),
                )
                .when(show_labels, |item| {
                    item.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .opacity(label_opacity)
                            .child(title),
                    )
                })
        };
        let open_extension = self.open_extension(cx).map(|status| status.id);
        let mut nav = div()
            .id("preferences-sidebar-nav")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(space(0.5))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll);
        let reveal = std::mem::take(&mut self.reveal_sidebar_tab);
        let mut index = 0;
        let mut group = None;
        for tab in tabs.iter().filter(|tab| tab.id != TabId::About) {
            if group != Some(tab.group) && group.is_some() {
                index += 1;
                nav = if show_labels {
                    nav.child(
                        div()
                            .flex_none()
                            .mt(space(3.))
                            .mb(space(0.5))
                            .px(space(2.5))
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.muted)
                            .truncate()
                            .opacity(label_opacity)
                            .child(i18n::t(match tab.group {
                                schema::Group::Clipboard => "preferences:sidebar.clipboard",
                                _ => "preferences:sidebar.services",
                            })),
                    )
                } else {
                    nav.child(
                        div()
                            .flex_none()
                            .h(px(1.))
                            .mx(space(2.))
                            .my(space(2.))
                            .bg(tokens.border.divider),
                    )
                };
            }
            group = Some(tab.group);
            let id = tab.id;
            let extensions = id == TabId::Extensions;
            let pages = if extensions {
                extensions::installed_pages(cx)
            } else {
                Vec::new()
            };
            let submenu_open = !collapsed && self.extension_nav_open && !pages.is_empty();
            // 二级菜单收起时，打开的扩展页由「扩展」本身显示选中。
            let selected =
                !searching && id == self.tab && !(open_extension.is_some() && submenu_open);
            let mut item = nav_item(
                id.key().into(),
                text::tab_title_of(tab),
                tab.icon,
                selected,
                false,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.navigate_to(id, None, window, cx);
            }));
            if !pages.is_empty() && show_labels {
                let child_count = pages.len();
                let label = i18n::t(if submenu_open {
                    "preferences:sidebar.collapseExtensions"
                } else {
                    "preferences:sidebar.expandExtensions"
                });
                item = item.child(
                    div()
                        .id("preferences-extensions-submenu")
                        .role(Role::Button)
                        .aria_label(label)
                        .aria_expanded(submenu_open)
                        .tab_index(0)
                        .focus_visible(|style| style.bg(tokens.fill.strong))
                        .ml_auto()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(rems(1.5))
                        .rounded(theme::radius::SM)
                        .opacity(label_opacity)
                        .text_color(tokens.text.muted)
                        .hover(|style| {
                            style
                                .bg(tokens.fill.default)
                                .text_color(tokens.text.primary)
                        })
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(rems(0.875))
                                .when(!submenu_open, |icon| {
                                    icon.rotate(gpui::radians(-std::f32::consts::FRAC_PI_2))
                                }),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.extension_nav_open = !this.extension_nav_open;
                            if this.extension_nav_open {
                                this.reveal_nav_item(index, child_count, window);
                            }
                            cx.notify();
                        })),
                );
            }
            if reveal && selected {
                self.reveal_nav_item(index, if submenu_open { pages.len() } else { 0 }, window);
            }
            nav = nav.child(item);
            index += 1;
            if !submenu_open {
                continue;
            }
            // 已安装的扩展各占一个二级项，点开是它自己的设置页。
            for extension in pages {
                let selected = !searching && open_extension.as_deref() == Some(extension.as_str());
                if reveal && selected {
                    self.reveal_nav_item(index, 0, window);
                }
                index += 1;
                nav = nav.child(
                    nav_item(
                        gpui::SharedString::from(format!("extension-page-{extension}")).into(),
                        extensions::name(&extension),
                        extensions::icon(&extension),
                        selected,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_extension_page(extension.clone(), window, cx);
                    })),
                );
            }
        }
        let (toggle_icon, toggle_label) = if collapsed {
            (
                PrefIcon::PanelLeftOpen,
                i18n::t("preferences:sidebar.expand"),
            )
        } else {
            (
                PrefIcon::PanelLeftClose,
                i18n::t("preferences:sidebar.collapse"),
            )
        };
        let toggle = kwikpaste_ui::icon_button(
            cx,
            "preferences-sidebar-toggle",
            kwikpaste_ui::Glyph::Path(toggle_icon.path()),
            toggle_label,
            None,
            kwikpaste_ui::IconButtonLook::Text,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if this.search_expanded {
                this.search_expanded = false;
                this.clear_settings_search(window, cx);
                cx.notify();
                return;
            }
            if Self::narrow_window(window) {
                this.narrow_sidebar_open = !this.narrow_sidebar_open;
                this.reveal_sidebar_tab = true;
                cx.notify();
                return;
            }
            this.sidebar_collapsed = !this.sidebar_collapsed;
            this.reveal_sidebar_tab = true;
            if this.sidebar_collapsed {
                this.clear_settings_search(window, cx);
            }
            this.apply_patch(
                serde_json::json!({
                    "appearance": { "preferencesSidebarCollapsed": this.sidebar_collapsed }
                }),
                cx,
            );
            this.sidebar_transition = (!cx.reduce_motion()).then(Instant::now);
            cx.notify();
        }));

        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .h(space(8.))
            .gap(space(1.))
            .when(show_labels, |line| {
                line.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .items_center()
                        .window_control_area(WindowControlArea::Drag)
                        .gap(space(1.5))
                        .pl(space(1.))
                        .opacity(label_opacity)
                        .child(img(ImageSource::Image(logo())).size(space(8.)).flex_none())
                        .child(
                            div()
                                .whitespace_nowrap()
                                .kp_text(TextSize::Base)
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("KwikPaste"),
                        ),
                )
            })
            .when(!show_labels, |line| line.justify_center())
            .child(toggle);
        let search = if collapsed || narrow {
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(space(8.))
                .child(
                    kwikpaste_ui::icon_button(
                        cx,
                        "preferences-sidebar-search",
                        kwikpaste_ui::Glyph::Path(PrefIcon::Search.path()),
                        i18n::t("preferences:search.placeholder"),
                        None,
                        kwikpaste_ui::IconButtonLook::Text,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))),
                )
                .into_any_element()
        } else {
            Input::sidebar_search(&self.search)
                .when(
                    self.search.value(cx).is_empty()
                        && !self.search.is_focused(window, cx)
                        && i18n::language() == i18n::Language::ZhCn,
                    |input| {
                        input.suffix(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.text.muted)
                                .child(if cfg!(target_os = "macos") {
                                    "⌘ K"
                                } else {
                                    "Ctrl K"
                                }),
                        )
                    },
                )
                .into_any_element()
        };
        let about = nav_item(
            "about".into(),
            text::tab_title(TabId::About),
            PrefIcon::Info,
            !searching && self.tab == TabId::About,
            false,
        )
        .when(
            show_labels && i18n::language() == i18n::Language::ZhCn,
            |item| {
                item.child(
                    div()
                        .ml_auto()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.muted)
                        .opacity(label_opacity)
                        .child(env!("CARGO_PKG_VERSION")),
                )
            },
        )
        .on_click(
            cx.listener(|this, _, window, cx| this.navigate_to(TabId::About, None, window, cx)),
        );

        div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(rems(width))
            .overflow_hidden()
            .px(space(3.))
            .pb(space(3.))
            .pt(space(if narrow { 2. } else { 4.5 }))
            .gap(space(if narrow { 1.5 } else { 3.5 }))
            .border_r_1()
            .border_color(tokens.border.divider)
            .bg(if crate::platform::material::current(cx).is_translucent() {
                theme::components(cx).preferences.sidebar_backdrop
            } else {
                crate::platform::material::chrome_surface(cx)
            })
            .child(brand)
            .child(div().flex_none().h(space(8.)).child(search))
            .child(nav)
            .child(about)
    }
}
