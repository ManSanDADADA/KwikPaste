//! 偏好搜索只导航到真实设置行，保留搜索前的页面和滚动位置。

use super::*;
use gpui::AnyElement;
use kwikpaste_core::settings::ListStyle;

const HIGHLIGHT_DURATION: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Setting,
    Detail,
    Shortcut,
    Panel,
    Sync(remote_sync::SyncView),
    Extension(String),
}

struct SearchResult {
    route: Route,
    tab: TabId,
    id: &'static str,
    target: &'static str,
    title: SharedString,
    path: SharedString,
    hint: Option<SharedString>,
}

/// 父项关闭时引导用户手动设置。无间模式下，单独修改密度仍不能调整间距。
fn search_target(
    tab: &schema::Tab,
    setting: &Setting,
    settings: &Settings,
) -> (&'static str, Option<SharedString>) {
    if setting.id == "appearance.headerRow" {
        return (setting.id, None);
    }
    let Some(parent) = setting.parent.filter(|_| setting.is_collapsed(settings)) else {
        return (setting.id, None);
    };
    if setting.id == "appearance.itemGap"
        && settings.clipboard.display.list_style == ListStyle::Seamless
    {
        return (
            "appearance.listStyle",
            Some(i18n::t("preferences:search.noGap")),
        );
    }
    let hint = tab
        .sections
        .iter()
        .flat_map(|section| &section.settings)
        .find(|candidate| candidate.id == parent)
        .map(|candidate| {
            i18n::t_args(
                "preferences:search.parent",
                &[("setting", &text::setting_title(candidate))],
            )
        });
    (parent, hint)
}

/// 搜索只包含当前可见的扩展和同步功能。不会读取服务器凭据、设备名称或历史内容。
#[derive(Default)]
struct Available {
    extensions: Vec<String>,
    translate: bool,
    remote_rows: Vec<&'static str>,
    lan_ready: bool,
}

/// 组合键的空格和大小写不影响匹配；普通文字仍按完整词组匹配。
fn matches_key(query: &str, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let normalize = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    normalize(query) == normalize(key)
}

fn rank(
    query: &str,
    title: &str,
    keywords: &[&str],
    extra: impl FnOnce() -> bool,
    description: impl FnOnce() -> SharedString,
) -> Option<u8> {
    if title.eq_ignore_ascii_case(query) {
        Some(0)
    } else if search_matches(query, title, &[]) {
        Some(1)
    } else if search_matches(query, "", keywords) || extra() {
        Some(2)
    } else if search_matches(query, &description(), &[]) {
        Some(3)
    } else {
        None
    }
}

/// 页签名和设置名优先。同一分类只因路径被命中时，保留一个入口，避免整页重复。
fn search_results(
    tabs: &[schema::Tab],
    settings: &Settings,
    query: &str,
    available: impl Fn(&Setting) -> bool,
    features: &Available,
) -> Vec<SearchResult> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::new();
    for tab in tabs {
        let name = text::tab_title_of(tab);
        for section in &tab.sections {
            let section_name = text::section_title(section);
            let path = section_heading(&name, section_name.clone(), true, false)
                .unwrap_or_else(|| name.clone());
            let mut path_only = None;
            let mut direct = false;
            for setting in &section.settings {
                if !available(setting) || matches!(setting.control, Control::LanSync) {
                    continue;
                }
                let title = text::setting_title(setting);
                let shortcut = shortcut_page::combo_value(settings, setting.id);
                let priority = rank(
                    query,
                    &title,
                    setting.keywords,
                    || {
                        text::options(setting)
                            .iter()
                            .any(|(_, label)| search_matches(query, label, &[]))
                    },
                    || text::setting_description(setting),
                );
                let by_key = matches!(setting.control, Control::ShortcutEntry)
                    && (matches_key(query, shortcut)
                        || matches_key(query, &text::format_shortcut(shortcut)));
                let Some(priority) = (if by_key { Some(0) } else { priority }) else {
                    if path_only.is_none() && search_matches(query, &path, &[]) {
                        path_only = Some(setting);
                    }
                    continue;
                };
                let (target, hint) = search_target(tab, setting, settings);
                let route = if target != setting.id {
                    Route::Setting
                } else {
                    match setting.control {
                        Control::ShortcutEntry => Route::Shortcut,
                        Control::AutoGroupRules
                        | Control::CustomRules
                        | Control::CaptureOrder
                        | Control::RetentionRules => Route::Detail,
                        _ => Route::Setting,
                    }
                };
                direct = true;
                results.push((
                    priority,
                    SearchResult {
                        tab: tab.id,
                        id: setting.id,
                        target,
                        title,
                        path: path.clone(),
                        hint,
                        route,
                    },
                ));
            }
            if let Some(setting) = path_only.filter(|_| !direct) {
                let (target, hint) = search_target(tab, setting, settings);
                let priority = if section_name.eq_ignore_ascii_case(query) {
                    0
                } else {
                    4
                };
                results.push((
                    priority,
                    SearchResult {
                        tab: tab.id,
                        id: setting.id,
                        target,
                        title: section_name,
                        path: name.clone(),
                        hint,
                        route: Route::Setting,
                    },
                ));
            }
        }
    }
    let panel_path = i18n::t("preferences:schema.sections.panelShortcuts.title");
    let shortcuts = text::tab_title(TabId::Shortcuts);
    for (id, title, keys) in shortcut_page::panel_search_entries(settings, features.translate) {
        let by_key = keys.iter().any(|key| matches_key(query, key));
        let Some(priority) = (if by_key {
            Some(0)
        } else {
            rank(query, &title, &[id], || false, SharedString::default)
        }) else {
            continue;
        };
        let path = if let Some(first) = keys
            .first()
            .filter(|_| id == "pasteNth" && keys.len() == 10)
        {
            format!("{shortcuts} · {panel_path} · {first}…0")
        } else if keys.is_empty() {
            format!("{shortcuts} · {panel_path}")
        } else {
            format!("{shortcuts} · {panel_path} · {}", keys.join(" / "))
        };
        results.push((
            priority,
            SearchResult {
                tab: TabId::Shortcuts,
                id,
                target: id,
                title,
                path: path.into(),
                hint: None,
                route: Route::Panel,
            },
        ));
    }
    for setting in schema::shortcut_settings().into_iter().filter(|setting| {
        matches!(
            setting.id,
            "shortcuts.winV"
                | "shortcuts.doubleTap"
                | "shortcuts.doubleTapSide"
                | "shortcuts.mouseTrigger"
                | "shortcuts.quickPasteModifiers"
                | "shortcuts.switchPrevious"
                | "shortcuts.switchNext"
                | "shortcuts.switchHintPosition"
                | "shortcuts.switchHintSeconds"
        )
    }) {
        let title = text::setting_title(&setting);
        let win_v = setting.id == "shortcuts.winV"
            && (matches_key(query, "Win+V") || matches_key(query, "WinV"));
        let combo = shortcut_page::combo_value(settings, setting.id);
        let by_key = matches_key(query, combo) || matches_key(query, &text::format_shortcut(combo));
        let Some(priority) = (if win_v || by_key {
            Some(0)
        } else {
            rank(
                query,
                &title,
                setting.keywords,
                || false,
                || text::setting_description(&setting),
            )
        }) else {
            continue;
        };
        let target = if setting.id == "shortcuts.quickPasteModifiers" {
            "shortcuts.quickPaste"
        } else if setting.id.starts_with("shortcuts.switch") {
            "shortcuts.quickSwitch"
        } else {
            "shortcuts.openClipboard"
        };
        let parent = i18n::t(&format!("preferences:schema.settings.{target}.title"));
        results.push((
            priority,
            SearchResult {
                tab: TabId::Shortcuts,
                id: setting.id,
                target,
                title,
                path: format!("{shortcuts} · {parent}").into(),
                hint: None,
                route: Route::Shortcut,
            },
        ));
    }
    sync_results(query, settings, features, &mut results);
    for extension in &features.extensions {
        let title = extensions::name(extension);
        let Some(priority) = rank(
            query,
            &title,
            &[extension],
            || false,
            || text::optional(&format!("preferences:extensions.{extension}.description")),
        ) else {
            continue;
        };
        results.push((
            priority,
            SearchResult {
                tab: TabId::Extensions,
                id: "extensions.manager",
                target: "extensions.manager",
                title,
                path: text::tab_title(TabId::Extensions),
                hint: None,
                route: Route::Extension(extension.clone()),
            },
        ));
    }
    results.sort_by_key(|(rank, _)| *rank);
    results.into_iter().map(|(_, result)| result).collect()
}

/// 配对及图片选项未就绪时只提示所需条件，不替用户改动开关。
fn sync_results(
    query: &str,
    settings: &Settings,
    features: &Available,
    results: &mut Vec<(u8, SearchResult)>,
) {
    use remote_sync::SyncView;
    let tab = text::tab_title(TabId::Sync);
    let lan = i18n::t("preferences:remoteSync.views.lan");
    let remote = i18n::t("preferences:remoteSync.views.remote");
    let mut push = |id: &'static str,
                    title: SharedString,
                    keywords: &[&str],
                    view: SyncView,
                    requires_lan: bool| {
        let label = if view == SyncView::Lan { &lan } else { &remote };
        let priority = rank(
            query,
            &title,
            keywords,
            || false,
            || text::optional(&format!("preferences:schema.settings.{id}.description")),
        );
        let Some(priority) = priority.or_else(|| {
            (id == "sync.lan.devices" && search_matches(query, label, &[])).then_some(4)
        }) else {
            return;
        };
        let image_parent = match id {
            "sync.lan.maxImageMb" if !settings.sync.lan.image => Some("sync.lan.image"),
            "sync.remote.imageQuality" | "sync.remote.maxImageMb"
                if !settings.sync.remote.image =>
            {
                Some("sync.remote.image")
            }
            _ => None,
        };
        let (target, hint) = if requires_lan && !features.lan_ready {
            (
                "sync.lan.enabled",
                Some(i18n::t("preferences:search.lanRequired")),
            )
        } else if let Some(parent) = image_parent {
            let label = i18n::t(&format!("preferences:schema.settings.{parent}.title"));
            (
                parent,
                Some(i18n::t_args(
                    "preferences:search.parent",
                    &[("setting", &label)],
                )),
            )
        } else if id == "sync.remote.enabled"
            && features.remote_rows.contains(&"sync.remote.create")
        {
            ("sync.remote.server", None)
        } else {
            (id, None)
        };
        let path = if &title == label {
            tab.clone()
        } else {
            format!("{tab} · {label}").into()
        };
        results.push((
            priority,
            SearchResult {
                tab: TabId::Sync,
                id,
                target,
                title,
                path,
                hint,
                route: Route::Sync(view),
            },
        ));
    };
    push(
        "sync.lan.enabled",
        lan.clone(),
        &["lan", "local network", "局域网"],
        SyncView::Lan,
        false,
    );
    push(
        "sync.lan.devices",
        i18n::t("preferences:schema.settings.sync.lan.devices.title"),
        &[
            "pair",
            "device",
            "手动连接",
            "connect manually",
            "局域网同步",
        ],
        SyncView::Lan,
        true,
    );
    for (id, title, keywords) in [
        (
            "sync.lan.pairingCode",
            "preferences:lanSync.pairingCode.title",
            &["pairing code", "配对码"][..],
        ),
        (
            "sync.lan.nearby",
            "preferences:lanSync.nearby.title",
            &[
                "nearby",
                "手动添加",
                "添加设备",
                "按地址配对",
                "add manually",
                "add device",
            ],
        ),
        (
            "sync.lan.addresses",
            "preferences:lanSync.thisDevice.title",
            &["ip", "ipv4", "ipv6", "本机地址", "address"],
        ),
    ] {
        push(id, i18n::t(title), keywords, SyncView::Lan, true);
    }
    for id in [
        "sync.lan.deviceName",
        "sync.lan.text",
        "sync.lan.image",
        "sync.lan.onlyFavoritesOrGrouped",
        "sync.lan.writeClipboard",
        "sync.lan.maxImageMb",
    ] {
        push(
            id,
            i18n::t(&format!("preferences:schema.settings.{id}.title")),
            &[],
            SyncView::Lan,
            false,
        );
    }
    push(
        "sync.remote.enabled",
        remote.clone(),
        &["remote sync", "cloud", "internet", "远程同步"],
        SyncView::Remote,
        false,
    );
    for id in &features.remote_rows {
        let (title, keywords): (_, &[&str]) = match *id {
            "sync.remote.server" => (
                i18n::t("preferences:remoteSync.server.title"),
                &[
                    "server",
                    "self-hosted",
                    "docker",
                    "官方服务器",
                    "自部署",
                    "url",
                    "令牌",
                ],
            ),
            "sync.remote.create" => (
                i18n::t("preferences:remoteSync.setup.createTitle"),
                &["create sync group"],
            ),
            "sync.remote.join" => (
                i18n::t("preferences:remoteSync.setup.joinTitle"),
                &["join", "配对码", "pairing code"],
            ),
            "sync.remote.devices" => (
                i18n::t("preferences:remoteSync.devices.title"),
                &["添加设备", "add device", "配对码", "pairing code"],
            ),
            "sync.remote.deviceName" => (
                i18n::t("preferences:schema.settings.sync.lan.deviceName.title"),
                &[],
            ),
            "sync.remote.fullHistory" if settings.sync.remote.only_favorites_or_grouped => (
                i18n::t("preferences:remoteSync.history.filteredTitle"),
                &["同步全部历史", "sync full history"],
            ),
            _ => (
                i18n::t(&format!("preferences:schema.settings.{id}.title")),
                &[],
            ),
        };
        push(id, title, keywords, SyncView::Remote, false);
    }
}

/// 键盘刚移入一行或出现重试操作时，只补齐被裁掉的部分。超高行靠下对齐。
pub(super) fn scroll_row_into_view(
    scroll: &ScrollHandle,
    row: gpui::Bounds<gpui::Pixels>,
    focus: Option<&FocusHandle>,
    window: &mut Window,
) {
    let viewport = scroll.bounds();
    let dy = if row.bottom() > viewport.bottom() {
        viewport.bottom() - row.bottom()
    } else if row.origin.y < viewport.origin.y {
        viewport.origin.y - row.origin.y
    } else {
        return;
    };
    let old = scroll.offset();
    let scroll = scroll.clone();
    let focus = focus.cloned();
    window.on_next_frame(move |window, cx| {
        if scroll.offset() == old && focus.is_none_or(|handle| handle.contains_focused(window, cx))
        {
            scroll.set_offset(gpui::point(old.x, old.y + dy));
            window.refresh();
        }
    });
}

fn selection(index: usize, key: &str, count: usize) -> usize {
    match key {
        "down" => index.saturating_add(1),
        "up" => index.saturating_sub(1),
        _ => index,
    }
    .min(count.saturating_sub(1))
}

impl Preferences {
    fn settings_matches(&self, cx: &App) -> Vec<SearchResult> {
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        search_results(
            schema::tabs(portable),
            &self.settings,
            &self.search_query,
            |setting| self.setting_available(setting, cx),
            &Available {
                extensions: extensions::installed_pages(cx),
                translate: core_host::core(cx).is_some_and(|core| core.translate_enabled()),
                remote_rows: self.remote.searchable_rows(),
                lan_ready: self.settings.sync.lan.enabled
                    && self.lan_state.as_ref().is_some_and(|state| state.running),
            },
        )
    }

    /// 目标行可以是动态生成的快捷键、同步选项，或主设置列表的一行。
    pub(super) fn target_row(
        &self,
        id: &'static str,
        row: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = if id.starts_with("sync.") {
            let path = if id == "sync.remote.deviceName" {
                "sync.lan.deviceName"
            } else {
                id
            };
            self.with_patch_feedback(id, path, row, cx)
        } else {
            row
        };
        let active = self.highlighted.is_some_and(|(target, _)| target == id);
        let focus = {
            let Ok(mut rows) = self.row_focus.try_borrow_mut() else {
                return row;
            };
            rows.entry(id).or_insert_with(|| RowFocus::new(cx)).clone()
        };
        let handle = focus.handle.clone();
        let scroll = if self.shortcut_detail.is_some() {
            self.shortcut_scroll.clone()
        } else if self.extension_page.is_some() || self.settings_detail.is_some() {
            self.detail_scroll.clone()
        } else {
            self.scroll.clone()
        };
        div()
            .on_children_prepainted(move |bounds, window, cx| {
                let focused = focus.handle.contains_focused(window, cx);
                if focus.inside.replace(focused)
                    || !focused
                    || active
                    || !window.last_input_was_keyboard()
                {
                    return;
                }
                if let Some(bounds) = bounds.first() {
                    scroll_row_into_view(&scroll, *bounds, Some(&focus.handle), window);
                }
            })
            .id(SharedString::from(format!("preferences-row-{id}")))
            .track_focus(&handle)
            .anchor_scroll(self.setting_anchors.get(id).cloned())
            .when(active, |row| {
                row.mx(space(-2.))
                    .px(space(2.))
                    .rounded(theme::radius::MD)
                    .bg(theme::semantic(cx)
                        .accent
                        .subtle
                        .opacity(self.highlight_opacity))
            })
            .child(row)
            .into_any_element()
    }

    /// 定位时立即标出目标，保留原有总时长，仅在最后一小段刷新底色。
    pub(super) fn sample_highlight(&mut self, window: &Window, cx: &App) {
        let Some((_, start)) = self.highlighted else {
            return;
        };
        let remaining = HIGHLIGHT_DURATION.saturating_sub(start.elapsed());
        self.highlight_opacity = 1.;
        if remaining.is_zero() || (cx.reduce_motion() && remaining <= theme::motion::FAST) {
            self.highlighted = None;
        } else if remaining <= theme::motion::FAST {
            let phase = 1. - remaining.as_secs_f32() / theme::motion::FAST.as_secs_f32();
            self.highlight_opacity = 1. - motion::ease_out(phase);
            window.request_animation_frame();
        }
    }

    pub(super) fn reveal_target(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_target(id, true, window, cx);
    }

    /// 滚动锚点在下一帧读取新布局，Tab 顺序也要等新页面绘制后才有效。
    /// 取消历史设置预演时复用行定位，但保留编辑前的滚动位置。
    pub(super) fn focus_target(
        &mut self,
        id: &'static str,
        scroll: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        self.highlighted = Some((id, started));
        let anchor = self
            .setting_anchors
            .entry(id)
            .or_insert_with(|| ScrollAnchor::for_handle(self.scroll.clone()))
            .clone();
        let owner = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            if scroll
                && owner
                    .read_with(cx, |this, _| {
                        this.highlighted == Some((id, started)) && this.search_query.is_empty()
                    })
                    .unwrap_or_default()
            {
                anchor.scroll_to(window, cx);
            }
            window.on_next_frame(move |window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if this.highlighted != Some((id, started))
                        || !this.search_query.is_empty()
                        || kwikpaste_ui::has_dialog(window, cx)
                        || kwikpaste_ui::menu_open(window)
                    {
                        return;
                    }
                    let Some(row) = this.row_focus.get_mut().get(id) else {
                        window.focus(&this.focus, cx);
                        return;
                    };
                    let row_focus = &row.handle;
                    if let Some(input) = this.number_inputs.get(id) {
                        input.focus(window, cx);
                    } else {
                        window.focus(row_focus, cx);
                        window.focus_next(cx);
                    }
                    // 只读行不把键盘交给相邻的操作，焦点留在设置窗口。
                    if row_focus.is_focused(window) || !row_focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                    window.refresh();
                });
            });
        });
        let hold = if cx.reduce_motion() {
            HIGHLIGHT_DURATION
        } else {
            HIGHLIGHT_DURATION.saturating_sub(theme::motion::FAST)
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(hold).await;
            let _ = this.update(cx, |this, cx| {
                if this.highlighted == Some((id, started)) {
                    if cx.reduce_motion() {
                        this.highlighted = None;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 侧栏收起时只临时展开，重复聚焦可直接覆盖已有内容。
    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.narrow_sidebar_open = false;
        self.search_expanded = self.sidebar_collapsed || Self::narrow_window(window);
        self.search.focus(window, cx);
        self.search.select_all(window, cx);
        cx.notify();
    }

    /// 程序清空输入不会触发 Change，需同步清除查询与独立滚动位置。
    pub(super) fn clear_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_focused(window, cx) || !self.search_query.is_empty() {
            window.focus(&self.focus, cx);
        }
        if !self.search.value(cx).is_empty() {
            self.search.set_value("", window, cx);
        }
        self.search_query = SharedString::default();
        self.search_selected = 0;
        self.search_expanded = false;
        self.search_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// 在输入框处理快捷键之前分派搜索操作，录制、弹窗及输入法候选优先。
    pub(super) fn search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Keystroke { key, modifiers, .. } = &event.keystroke;
        let focus = key.eq_ignore_ascii_case("k")
            && modifiers.secondary()
            && modifiers.number_of_modifiers() == 1;
        let focused = self.search.is_focused(window, cx);
        let escape = key.eq_ignore_ascii_case("escape")
            && !modifiers.modified()
            && (focused || !self.search_query.trim().is_empty());
        let enter = key.eq_ignore_ascii_case("enter") && !modifiers.modified() && focused;
        let arrow = focused
            && !modifiers.modified()
            && !self.search_query.trim().is_empty()
            && matches!(key.as_str(), "up" | "down");
        if !(focus || escape || enter || arrow)
            || self.recording.is_some()
            || self.recording_panel.is_some()
            || self.shortcut_conflict.is_some()
            || kwikpaste_ui::menu_open(window)
            || kwikpaste_ui::has_dialog(window, cx)
            || (focused && self.search.composing(window, cx))
        {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        if focus {
            self.focus_search(window, cx);
        } else if escape {
            self.clear_settings_search(window, cx);
        } else {
            let results = self.settings_matches(cx);
            if results.is_empty() {
                return;
            }
            self.search_selected = selection(self.search_selected, key, results.len());
            if arrow {
                self.search_scroll.scroll_to_item(self.search_selected);
                cx.notify();
            } else if let Some(result) = results.get(self.search_selected) {
                self.open_search_result(result, window, cx);
            }
        }
    }

    /// 导航会移除结果列表，保留父项提示供跳转后查看。
    fn open_search_result(
        &mut self,
        result: &SearchResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = result.target;
        match &result.route {
            Route::Setting => self.navigate_to(result.tab, Some(target), window, cx),
            Route::Panel => {
                self.navigate_to(result.tab, Some("shortcuts.panel"), window, cx);
                self.reveal_target(target, window, cx);
            }
            Route::Detail => {
                self.navigate_to(result.tab, Some(target), window, cx);
                self.open_settings_detail(target, window, cx);
            }
            Route::Shortcut => {
                self.navigate_to(result.tab, Some(target), window, cx);
                self.open_shortcut_detail(target, cx);
                self.reveal_shortcut_trigger(result.id, window, cx);
            }
            Route::Sync(view) => {
                self.navigate_to(result.tab, None, window, cx);
                self.set_sync_view(*view, cx);
                let target = match view {
                    remote_sync::SyncView::Lan => self.reveal_lan_target(target, cx),
                    remote_sync::SyncView::Remote => {
                        self.remote.reveal(target);
                        target
                    }
                };
                // 从页签入口或未开启的配对功能进来，首行已经可见，不再额外滚动。
                let first_row = matches!(target, "sync.lan.enabled" | "sync.remote.enabled")
                    || (target == "sync.remote.server"
                        && self
                            .remote
                            .state
                            .as_ref()
                            .is_some_and(|state| state.server.is_none()));
                self.focus_target(target, !first_row, window, cx);
            }
            Route::Extension(id) => self.open_extension_page(id.clone(), window, cx),
        }
        if let Some(hint) = &result.hint {
            toast::show(Toast::info(hint.clone()), window, cx);
        }
    }

    /// 每个命中项只展示名称、路径与前置条件，编辑仍在原页面完成。
    pub(super) fn render_search_results(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (usize, Vec<AnyElement>) {
        let tokens = theme::semantic(cx);
        let results = self.settings_matches(cx);
        if results.is_empty() {
            return (
                0,
                vec![
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(space(3.))
                        .py(space(12.))
                        .kp_text(TextSize::Sm)
                        .text_color(tokens.text.secondary)
                        .child(PrefIcon::Search.view(rems(1.5), tokens.text.faint))
                        .child(i18n::t("preferences:search.empty"))
                        .into_any_element(),
                ],
            );
        }

        let focused = self.search.is_focused(window, cx);
        let count = results.len();
        let selected = self.search_selected.min(count - 1);
        let rows = results
            .into_iter()
            .enumerate()
            .map(|(index, result)| {
                let first = index == 0;
                let active = focused && selected == index;
                let subtitle = match &result.hint {
                    Some(hint) => i18n::t_args(
                        "preferences:search.group",
                        &[("tab", &result.path), ("section", hint)],
                    ),
                    None => result.path.clone(),
                };
                row_frame(first, tokens)
                    .flex_none()
                    .id(("preferences-result", index))
                    .aria_selected(active)
                    .when(active, |row| row.bg(tokens.accent.subtle))
                    .role(Role::Button)
                    .mx(space(-2.))
                    .px(space(2.))
                    .rounded(theme::radius::MD)
                    .aria_label(format!("{} {subtitle}", result.title))
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|style| style.bg(tokens.fill.subtle))
                    .focus_visible(|style| style.bg(tokens.fill.strong))
                    .child(row_label(result.title.clone(), subtitle, tokens))
                    .child(PrefIcon::ChevronRight.view(
                        rems(1.),
                        if active {
                            tokens.accent.text
                        } else {
                            tokens.text.faint
                        },
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_search_result(&result, window, cx)
                    }))
                    .into_any_element()
            })
            .collect();
        (count, rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kwikpaste_core::settings::ListDensity;

    fn find(settings: &Settings, query: &str, id: &str) -> SearchResult {
        search_results(
            schema::tabs(false),
            settings,
            query,
            |_| true,
            &Available::default(),
        )
        .into_iter()
        .find(|result| result.id == id)
        .unwrap()
    }

    #[test]
    fn sync_search_opens_the_right_page_and_honors_pairing_requirements() {
        let settings = Settings::default();
        let hits = |query: &str, ready: bool| {
            search_results(
                schema::tabs(false),
                &settings,
                query,
                |_| true,
                &Available {
                    remote_rows: vec![
                        "sync.remote.server",
                        "sync.remote.create",
                        "sync.remote.join",
                    ],
                    lan_ready: ready,
                    ..Default::default()
                },
            )
        };
        let results = hits("远程同步", false);
        assert_eq!(results[0].route, Route::Sync(remote_sync::SyncView::Remote));
        assert_eq!(results[0].target, "sync.remote.server");
        assert_eq!(hits("服务器", false)[0].target, "sync.remote.server");
        let lan = hits("局域网同步", false);
        assert_eq!(lan[0].route, Route::Sync(remote_sync::SyncView::Lan));
        let devices = lan.iter().find(|r| r.id == "sync.lan.devices").unwrap();
        assert_eq!(devices.target, "sync.lan.enabled");
        assert!(devices.hint.is_some());
        let ready = hits("配对设备", true);
        assert_eq!(ready[0].target, "sync.lan.devices");
        assert!(ready[0].hint.is_none());
        for (query, target) in [
            ("配对码", "sync.lan.pairingCode"),
            ("附近设备", "sync.lan.nearby"),
            ("ipv4", "sync.lan.addresses"),
        ] {
            assert_eq!(hits(query, true)[0].target, target);
            assert_eq!(hits(query, false)[0].target, "sync.lan.enabled");
        }
        assert!(!settings.sync.lan.enabled);
    }

    #[test]
    fn sync_scope_search_targets_the_right_switch_even_before_pairing() {
        let mut settings = Settings::default();
        settings.sync.remote.only_favorites_or_grouped = true;
        let lan = "sync.lan.onlyFavoritesOrGrouped";
        let remote = "sync.remote.onlyFavoritesOrGrouped";
        let available = Available {
            remote_rows: vec!["sync.remote.create", remote, "sync.remote.fullHistory"],
            ..Default::default()
        };
        for query in ["只同步收藏", "分组"] {
            let hits = search_results(schema::tabs(false), &settings, query, |_| true, &available);
            for (id, view) in [
                (lan, remote_sync::SyncView::Lan),
                (remote, remote_sync::SyncView::Remote),
            ] {
                let hit = hits.iter().find(|result| result.id == id).unwrap();
                assert_eq!(hit.target, id);
                assert_eq!(hit.route, Route::Sync(view));
                assert!(hit.hint.is_none());
            }
        }
        let hits = search_results(
            schema::tabs(false),
            &settings,
            "同步全部历史",
            |_| true,
            &available,
        );
        assert!(
            hits.iter()
                .any(|hit| hit.target == "sync.remote.fullHistory")
        );
    }

    #[test]
    fn sync_image_search_respects_server_policy_and_each_image_switch() {
        let mut settings = Settings::default();
        settings.sync.lan.image = false;
        let hits = |settings: &Settings, remote_rows| {
            search_results(
                schema::tabs(false),
                settings,
                "图片大小上限",
                |_| true,
                &Available {
                    remote_rows,
                    ..Default::default()
                },
            )
        };
        let limited = hits(&settings, vec!["sync.remote.image"]);
        assert!(!limited.iter().any(|r| r.id == "sync.remote.maxImageMb"));
        let rows = vec!["sync.remote.image", "sync.remote.maxImageMb"];
        let matches = hits(&settings, rows.clone());
        let lan = matches
            .iter()
            .find(|r| r.id == "sync.lan.maxImageMb")
            .unwrap();
        assert_eq!(lan.target, "sync.lan.image");
        assert!(lan.hint.is_some());
        let remote = matches
            .iter()
            .find(|r| r.id == "sync.remote.maxImageMb")
            .unwrap();
        assert_eq!(remote.target, remote.id);
        assert!(remote.hint.is_none());
        settings.sync.remote.image = false;
        let matches = hits(&settings, rows);
        let remote = matches
            .iter()
            .find(|r| r.id == "sync.remote.maxImageMb")
            .unwrap();
        assert_eq!(remote.target, "sync.remote.image");
        assert!(remote.hint.is_some());
    }

    #[test]
    fn panel_actions_use_the_actual_binding_and_keyboard_selection_opens_the_second_result() {
        let mut settings = Settings::default();
        settings
            .shortcuts
            .panel
            .insert("splitSelected".to_owned(), "secondary-d".to_owned());
        let hits = |query: &str| {
            search_results(
                schema::tabs(false),
                &settings,
                query,
                |_| true,
                &Available::default(),
            )
        };
        for query in [
            "拆词",
            &text::format_shortcut("CmdOrCtrl+D").replace('+', " + "),
        ] {
            let results = hits(query);
            assert!(
                results
                    .iter()
                    .any(|r| r.route == Route::Panel && r.id == "splitSelected")
            );
        }
        assert!(
            hits("translateSelected")
                .iter()
                .all(|r| r.id != "translateSelected")
        );
        let paste = hits("粘贴");
        assert_eq!(paste[0].id, "shortcuts.pastePlain");
        let second = selection(0, "down", paste.len());
        assert_eq!(
            paste[selection(second, "enter", paste.len())].target,
            "shortcuts.quickPaste"
        );
        assert_eq!(selection(second, "up", paste.len()), 0);
        assert_eq!(selection(0, "up", paste.len()), 0);
        assert_eq!(
            selection(paste.len() - 1, "down", paste.len()),
            paste.len() - 1
        );
        assert_eq!(selection(8, "down", 0), 0);
        #[cfg(target_os = "windows")]
        assert_eq!(hits("Win + V")[0].id, "shortcuts.winV");
    }

    #[test]
    fn quick_switch_settings_lead_to_their_own_page() {
        let mut settings = Settings::default();
        settings.shortcuts.switch_next = "Control+F12".to_owned();
        for (query, id) in [
            ("切换到上一条", "shortcuts.switchPrevious"),
            ("Control+F12", "shortcuts.switchNext"),
            ("提示位置", "shortcuts.switchHintPosition"),
        ] {
            let hits = search_results(
                schema::tabs(false),
                &settings,
                query,
                |_| true,
                &Available::default(),
            );
            assert_eq!(hits[0].id, id);
            assert_eq!(hits[0].target, "shortcuts.quickSwitch");
            assert!(hits[0].route == Route::Shortcut);
        }
    }

    #[test]
    fn installed_extension_names_lead_directly_to_their_controls() {
        let settings = Settings::default();
        let available = Available {
            extensions: vec!["translate".into()],
            ..Default::default()
        };
        let hits = search_results(
            schema::tabs(false),
            &settings,
            &extensions::name("translate"),
            |_| true,
            &available,
        );
        assert!(
            hits.iter()
                .any(|r| r.route == Route::Extension("translate".into()))
        );
        assert!(
            !hits
                .iter()
                .any(|r| r.route == Route::Extension("screenshot".into()))
        );
    }

    #[test]
    fn collapsed_results_point_to_the_parent_until_enabled() {
        let mut settings = Settings::default();
        settings.clipboard.feedback.copy_sound = false;
        let volume = find(&settings, "  VoLuMe ", "copy.sound.volume");
        assert_eq!(volume.tab, TabId::Paste);
        assert_eq!(volume.target, "copy.sound");
        assert!(volume.hint.is_some());
        settings.clipboard.feedback.copy_sound = true;
        let enabled = find(&settings, &volume.title, volume.id);
        assert_eq!(enabled.target, enabled.id);
        assert!(enabled.hint.is_none());
    }

    #[test]
    fn gap_requires_both_cards_and_custom_density() {
        let mut settings = Settings::default();
        let gap = |settings: &Settings| find(settings, "12 px", "appearance.itemGap");
        settings.clipboard.display.list_style = ListStyle::Seamless;
        settings.clipboard.display.density = ListDensity::Custom;
        let hidden = gap(&settings);
        assert_eq!(hidden.target, "appearance.listStyle");
        assert_eq!(hidden.hint, Some(i18n::t("preferences:search.noGap")));
        settings.clipboard.display.list_style = ListStyle::Card;
        assert_eq!(gap(&settings).target, "appearance.itemGap");
        settings.clipboard.display.density = ListDensity::Standard;
        assert_eq!(gap(&settings).target, "appearance.listDensity");
    }

    #[test]
    fn search_covers_descriptions_and_categories_and_prioritizes_titles() {
        let settings = Settings::default();
        let image = find(&settings, "20–100", "appearance.imageMaxHeight");
        let category = text::tab_title(TabId::Appearance);
        let hits = search_results(
            schema::tabs(false),
            &settings,
            &category,
            |_| true,
            &Available::default(),
        );
        assert!(hits.iter().any(|hit| hit.tab == TabId::Appearance));
        let section = i18n::t("preferences:schema.sections.cards.title");
        let hits = search_results(
            schema::tabs(false),
            &settings,
            &section,
            |_| true,
            &Available::default(),
        );
        assert_eq!(
            hits.iter()
                .filter(|hit| hit.tab == TabId::Appearance && hit.title == section)
                .count(),
            1
        );
        let hits = search_results(
            schema::tabs(false),
            &settings,
            &image.title,
            |_| true,
            &Available::default(),
        );
        assert_eq!(hits.first().map(|result| result.id), Some(image.id));
        assert!(
            search_results(
                schema::tabs(false),
                &settings,
                "   ",
                |_| true,
                &Available::default()
            )
            .is_empty()
        );
        assert!(
            search_results(
                schema::tabs(false),
                &settings,
                "zzzz",
                |_| true,
                &Available::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn unavailable_extension_rows_are_excluded() {
        let settings = Settings::default();
        let ocr = find(&settings, "ocr", "ocr.status");
        let hits = search_results(
            schema::tabs(false),
            &settings,
            "ocr",
            |setting| setting.id != ocr.id && !setting.id.starts_with("shortcuts.screenshot"),
            &Available::default(),
        );
        assert!(
            hits.iter()
                .all(|hit| hit.id != ocr.id && !hit.id.starts_with("shortcuts.screenshot"))
        );
        assert!(hits.iter().any(|hit| hit.id == "extensions.manager"));
    }
}
