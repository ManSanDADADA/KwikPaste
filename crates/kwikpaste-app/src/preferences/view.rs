use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, FocusHandle, Global, Hsla, Image, ImageSource,
    InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, ParentElement as _, Rems,
    Render, Role, ScrollAnchor, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, WindowBounds, WindowControlArea, WindowOptions,
    div, img, prelude::FluentBuilder as _, px, rems, size,
};
use kwikpaste_core::{
    CoreEvent, StorageLocation, app_ids,
    backup::{self, BackupContainerMode, BackupExportMode, BackupImportStrategy, BackupScope},
    db::overview::{ClearScope, ContentCategory},
    ops::{PreferenceDirectory, StorageOverview},
    readable_export::{ExportFormat, ExportOptions, ExportPreview},
    settings::Settings,
    settings::{
        CaptureKind, Content, CopySoundTone, GroupBarEntry, ItemAction, RetentionRule,
        RetentionUnit, SettingsDelta,
    },
    sync::{LanDeviceView, LanNearbyView, LanSyncState, PairTarget},
};
use kwikpaste_ui::{
    Button, Checkbox, ConfirmSpec, DialogSpec, Icon, IconName, Input, KpStyled as _, NumberInput,
    NumberInputState, ScrollArea, Select, SelectOption, SelectState, Slider, SliderState, Switch,
    TextInput, TooltipExt as _, form_dialog,
    theme::{self, SemanticTokens, TextSize, px_rems, space},
    toast::{self, Toast},
};
use serde_json::json;
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::{
    icons::PrefIcon,
    schema::{self, Control, PermissionKind, Setting, TabId},
    sortable, text, values,
};
use crate::{
    clipboard::{
        self,
        source::ClipboardSource,
        view::{
            group_dialogs,
            image_cache::{ImageKey, ImageState, KpImageCache, ResizeMode, path_of},
        },
    },
    core_host, i18n,
    platform::{core_events, hotkey},
};

mod auto_group;
pub(super) mod choices;
mod custom_rules;
mod extensions;
mod feedback;
mod image_text;
mod ocr_engine;
mod overview;
mod remote_sync;
mod screenshot;
mod shortcut_page;
mod translate;
mod wetype;

const WINDOW_MIN_SIZE: gpui::Size<gpui::Pixels> = size(px(640.), px(480.));
/// 侧栏展开、收起时的宽度（rem）和过渡时长。
const SIDEBAR_WIDTH: f32 = 14.;
const SIDEBAR_COLLAPSED_WIDTH: f32 = 4.25;
const SIDEBAR_TRANSITION: Duration = Duration::from_millis(200);
/// 侧栏二级项比一级项多缩进的量（间距单位）。
const NESTED_NAV_INDENT: f32 = 3.5;

struct PreferencesWindow {
    handle: AnyWindowHandle,
    view: WeakEntity<Preferences>,
}

impl Global for PreferencesWindow {}

pub(crate) fn logo() -> Arc<Image> {
    static LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| {
        let bytes: &[u8] = if cfg!(target_os = "macos") {
            include_bytes!("../../assets/logo-mac.png")
        } else {
            include_bytes!("../../assets/logo.png")
        };
        Arc::new(Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))
    });
    LOGO.clone()
}

fn window_size(cx: &App) -> gpui::Size<gpui::Pixels> {
    let scale = kwikpaste_ui::theme::text_scale(cx);
    size(px(980. * scale), px(700. * scale))
}

fn initial_tab() -> TabId {
    if crate::selftest::active() {
        match std::env::var("KP_PREFERENCES_TAB").ok().as_deref() {
            Some("shortcuts") => TabId::Shortcuts,
            Some("appearance") => TabId::Appearance,
            Some("capture") => TabId::Capture,
            Some("window") => TabId::Window,
            Some("paste") => TabId::Paste,
            Some("sync") => TabId::Sync,
            Some("extensions") => TabId::Extensions,
            Some("data" | "overview") => TabId::Data,
            Some("about") => TabId::About,
            _ => TabId::General,
        }
    } else {
        TabId::General
    }
}

static STORAGE_WARNING_SHOWN: AtomicBool = AtomicBool::new(false);

pub(super) fn open(cx: &mut App) -> anyhow::Result<()> {
    if let Some((handle, view)) = cx
        .try_global::<PreferencesWindow>()
        .map(|window| (window.handle, window.view.clone()))
    {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |this, cx| {
                if this.tab == TabId::Extensions {
                    this.refresh_extensions(window, cx);
                    this.refresh_image_text(cx);
                }
            });
            bring_window_to_front(window, cx);
        });
        return Ok(());
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(window_size(cx), cx)),
        window_min_size: Some(WINDOW_MIN_SIZE),
        titlebar: Some(kwikpaste_ui::titlebar_options(i18n::t(
            "preferences:windowTitle",
        ))),
        focus: false,
        ..Default::default()
    };
    let (handle, view) = crate::platform::open_window(options, cx, |window, cx| {
        let view = cx.new(|cx| Preferences::new(window, cx));
        view.update(cx, |this, cx| {
            this.refresh_storage_overview(cx);
            this.refresh_image_text(cx);
            if this.tab == TabId::Extensions {
                this.refresh_extensions(window, cx);
            }
        });
        if view
            .read(cx)
            .storage_location
            .as_ref()
            .is_some_and(|location| location.unavailable_custom_path.is_some())
            && !STORAGE_WARNING_SHOWN.swap(true, Ordering::Relaxed)
        {
            toast::show(
                Toast::warning(i18n::t("preferences:storageLocation.unavailableToast")),
                window,
                cx,
            );
        }
        crate::platform::reveal_after_first_frame(window, cx, |window, cx| {
            bring_window_to_front(window, cx);
        });
        view
    })?;
    cx.set_global(PreferencesWindow {
        handle,
        view: view.downgrade(),
    });
    let window_id = handle.window_id();
    let owner = view.entity_id();
    cx.on_window_closed(move |cx, closed_id| {
        if closed_id == window_id {
            hotkey::resume(owner, cx);
            let _ = cx.remove_global::<PreferencesWindow>();
        }
    })
    .detach();
    Ok(())
}

/// 导入确认框开在唯一的偏好窗里：已经开着就复用并带到前台，否则先打开。
pub(super) fn open_import(path: PathBuf, cx: &mut App) -> anyhow::Result<()> {
    open(cx)?;
    let Some(handle) = cx
        .try_global::<PreferencesWindow>()
        .map(|window| window.handle)
    else {
        return Ok(());
    };
    handle.update(cx, |_, window, cx| {
        Preferences::show_import_confirmation(path, window, cx);
    })
}

/// 取前台会同步收到窗口消息；放到任务里，等调用方的 GPUI 借用（窗口 update、托盘 dispatch）结束后再做，
/// 否则这些消息回调拿不到 App / 窗口，日志里会是 `RefCell already borrowed` / `window not found`。
#[cfg(target_os = "windows")]
pub(crate) fn bring_window_to_front(window: &Window, cx: &App) {
    use kwikpaste_os::win::foreground::bring_to_front;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get();
    cx.spawn(async move |_| {
        let _ = bring_to_front(hwnd);
    })
    .detach();
}

#[cfg(target_os = "macos")]
pub(crate) fn bring_window_to_front(window: &Window, cx: &App) {
    use kwikpaste_os::mac::window::OrdinaryWindow;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: 正在借用的 GPUI 窗口，NSView 此刻有效；之后由 OrdinaryWindow 持有 NSWindow。
    let native = match unsafe { OrdinaryWindow::from_raw(handle.ns_view) } {
        Ok(native) => native,
        Err(err) => {
            log::warn!("could not get the native preferences window: {err}");
            return;
        }
    };
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        // 窗口在这之前关掉了就不再显示它。
        if handle.update(cx, |_, _, _| ()).is_err() {
            return;
        }
        if let Err(err) = native.bring_to_front() {
            log::warn!("could not bring the preferences window to front: {err}");
        }
    })
    .detach();
}

struct Preferences {
    tab: TabId,
    /// 每个页面的更多选项展开状态，仅在此窗口存活期间保留。
    advanced_expanded: std::collections::HashSet<TabId>,
    setting_anchors: std::collections::HashMap<&'static str, ScrollAnchor>,
    sidebar_collapsed: bool,
    /// 侧栏宽度过渡的开始时间；过渡结束后清掉。
    sidebar_transition: Option<Instant>,
    settings: Settings,
    retention_pending: bool,
    search: TextInput,
    _subscriptions: Vec<Subscription>,
    language: SelectState,
    selects: std::collections::HashMap<&'static str, SelectState>,
    /// 下拉选项文字所用的语言；切换语言后重新填一遍。
    options_language: i18n::Language,
    number_inputs: std::collections::HashMap<&'static str, NumberInputState>,
    sliders: std::collections::HashMap<&'static str, SliderState>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    recording: Option<&'static str>,
    /// 快捷键页打开的二级页（设置项 id）。
    shortcut_detail: Option<&'static str>,
    /// 正在录制的剪贴板窗口内按键。
    recording_panel: Option<kwikpaste_core::settings::PanelAction>,
    /// 录到的按键已被占用，等用户选择取消或改用到这里。
    shortcut_conflict: Option<shortcut_page::ShortcutConflict>,
    storage_overview: Option<StorageOverview>,
    storage_location: Option<StorageLocation>,
    storage_migrating: bool,
    lan_state: Option<LanSyncState>,
    lan_code_hidden: bool,
    /// 扩展列表里展开了介绍的扩展 id。
    extensions_expanded: std::collections::HashSet<String>,
    /// 侧栏二级菜单打开的扩展页（扩展 id）；只在扩展分类下有值。
    extension_page: Option<String>,
    /// 侧栏「扩展」下的二级菜单是否展开：默认收起，进入扩展分类时展开，箭头随时切换。
    extension_nav_open: bool,
    /// 图片文字识别的计数（采集页状态行），打开窗口和收到 `OcrChanged` 时刷新。
    ocr_status: Option<kwikpaste_core::OcrStatus>,
    ocr_refresh: u64,
    /// 系统的识别能力；只在开着识别时探测。
    ocr_support: Option<kwikpaste_core::OcrSupport>,
    lan_name: TextInput,
    /// 扩展页里翻译设置的控件。
    translate: translate::TranslateControls,
    lan_max_image: NumberInputState,
    /// 同步页顶部的切换和远程同步的控件。
    remote: remote_sync::RemoteControls,
    icons: gpui::Entity<KpImageCache>,
    /// 全部分组：启动分组下拉与自动归组规则共用，分组变化时刷新。
    groups: Vec<kwikpaste_core::db::models::ClipboardGroup>,
    /// 自动归组规则行显示应用名用；有规则时打开窗口取一次，编辑规则时更新。
    auto_group_apps: Vec<kwikpaste_core::ops::ClipboardAppView>,
}

impl Preferences {
    /// 偏好窗口里的来源应用图标缓存；图标只保留物理显示尺寸的位图。
    pub(super) fn cached_app_icon(
        &self,
        path: Option<&str>,
        tokens: &kwikpaste_ui::theme::SemanticTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let size = rems(1.25);
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            return div()
                .size(size)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Monitor)
                        .size(rems(1.1))
                        .color(tokens.text.muted),
                )
                .into_any_element();
        };
        let physical = (px_rems(20.).to_pixels(window.rem_size()).as_f32() * window.scale_factor())
            .ceil()
            .max(1.) as u32;
        let state = self.icons.update(cx, |icons, cx| {
            icons.request(
                ImageKey {
                    modified: None,
                    path: path_of(path),
                    width: physical,
                    height: physical,
                    resize: ResizeMode::Contain,
                },
                window,
                cx,
            )
        });
        match state {
            ImageState::Ready(image) => img(ImageSource::Render(image))
                .size(size)
                .flex_none()
                .into_any_element(),
            ImageState::Loading => div().size(size).flex_none().into_any_element(),
            ImageState::Failed => div()
                .size(size)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Monitor)
                        .size(rems(1.1))
                        .color(tokens.text.muted),
                )
                .into_any_element(),
        }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = core_host::core(cx).map_or_else(Settings::default, |core| core.settings());
        let icons = cx.new(|_| KpImageCache::with_capacity(128));
        let search = TextInput::new(i18n::t("preferences:search.placeholder"), window, cx);
        let search_subscription = search.on_change(cx, |this, _, cx| {
            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        });
        let language_value = settings.appearance.language;
        let language = SelectState::new(
            vec![
                SelectOption::new(
                    "zh-CN",
                    i18n::t("preferences:schema.settings.appearance.language.options.zh-CN"),
                ),
                SelectOption::new("en-US", "English"),
            ],
            Some(match language_value {
                kwikpaste_core::settings::Language::ZhCN => "zh-CN",
                kwikpaste_core::settings::Language::EnUS => "en-US",
            }),
            window,
            cx,
        );
        let language_sub = language.on_change(cx, |this, value, cx| {
            if let Some(value) = value {
                this.update("appearance.language", json!(value.as_ref()), cx);
            }
        });
        let lan_name = TextInput::new(
            i18n::t("preferences:schema.settings.sync.lan.deviceName.placeholder"),
            window,
            cx,
        );
        lan_name.set_value(settings.sync.lan.device_name.clone(), window, cx);
        // 设备名改名会通知局域网对端，所以和数字框一样只在失焦或回车时保存。
        let lan_name_sub = lan_name.on_commit(window, cx, |this, value, _, cx| {
            if value.as_ref() != this.settings.sync.lan.device_name {
                this.update("sync.lan.deviceName", json!(value.to_string()), cx);
            }
        });
        let lan_max_image = NumberInputState::new(
            u64::from(settings.sync.lan.max_image_mb),
            kwikpaste_core::settings::LAN_SYNC_MAX_IMAGE_MB_MIN.into(),
            kwikpaste_core::settings::LAN_SYNC_MAX_IMAGE_MB_MAX.into(),
            window,
            cx,
        );
        let lan_max_image_sub = lan_max_image.on_commit(window, cx, |this, value, _, cx| {
            this.update("sync.lan.maxImageMb", json!(value), cx);
        });
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let storage_location = core_host::core(cx).and_then(|core| core.storage_location().ok());
        let mut selects = std::collections::HashMap::new();
        let mut number_inputs = std::collections::HashMap::new();
        let mut sliders = std::collections::HashMap::new();
        let mut setting_subscriptions = Vec::new();
        let settings_json = values::to_json(&settings);
        for tab in schema::tabs(portable) {
            for section in &tab.sections {
                for setting in &section.settings {
                    match setting.control {
                        Control::Select(kind) => {
                            let numeric = matches!(kind, schema::Options::Numbers(_));
                            let selected =
                                values::get_choice(&settings_json, setting.path.unwrap_or(""));
                            let state = SelectState::new(
                                select_options(setting),
                                selected.as_deref(),
                                window,
                                cx,
                            );
                            let path = setting.path;
                            let subscription = state.on_change(cx, move |this, value, cx| {
                                if let (Some(path), Some(value)) = (path, value) {
                                    this.apply_patch(
                                        values::choice_patch(path, &value, numeric),
                                        cx,
                                    );
                                }
                            });
                            setting_subscriptions.push(subscription);
                            selects.insert(setting.id, state);
                        }
                        Control::GroupSelect => {
                            let options = ["all", "preserve"]
                                .into_iter()
                                .map(|value| {
                                    SelectOption::new(
                                        value,
                                        i18n::t(&format!(
                                            "preferences:schema.settings.{}.options.{}",
                                            setting.id, value
                                        )),
                                    )
                                })
                                .collect::<Vec<_>>();
                            let selected = values::get(&settings_json, setting.path.unwrap_or(""))
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("all")
                                .to_owned();
                            let state = SelectState::new(options, Some(&selected), window, cx);
                            let path = setting.path;
                            let subscription = state.on_change(cx, move |this, value, cx| {
                                if let (Some(path), Some(value)) = (path, value) {
                                    this.update(path, json!(value.as_ref()), cx);
                                }
                            });
                            setting_subscriptions.push(subscription);
                            selects.insert(setting.id, state);
                        }
                        Control::Slider { min, max } => {
                            let value = values::get_u64(&settings_json, setting.path.unwrap_or(""))
                                .clamp(u64::from(min), u64::from(max))
                                as u8;
                            let state = SliderState::new(value, min, max, cx);
                            let path = setting.path;
                            setting_subscriptions.push(state.on_change(cx, |_, cx| cx.notify()));
                            setting_subscriptions.push(state.on_commit(
                                cx,
                                move |this, value, cx| {
                                    if let Some(path) = path {
                                        this.update(path, json!(value), cx);
                                    }
                                },
                            ));
                            sliders.insert(setting.id, state);
                        }
                        Control::Number { min, max, .. } => {
                            let value = values::get(&settings_json, setting.path.unwrap_or(""))
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(min);
                            let state = NumberInputState::new(value, min, max, window, cx);
                            let path = setting.path;
                            let subscription =
                                state.on_commit(window, cx, move |this, value, _, cx| {
                                    if let Some(path) = path {
                                        this.update(path, json!(value), cx);
                                    }
                                });
                            setting_subscriptions.push(subscription);
                            number_inputs.insert(setting.id, state);
                        }
                        _ => {}
                    }
                }
            }
        }
        let retention_value = NumberInputState::new(
            u64::from(settings.clipboard.history.retention.value),
            0,
            u64::from(u32::MAX),
            window,
            cx,
        );
        let retention_value_sub =
            retention_value.on_commit(window, cx, |this, value, window, cx| {
                this.change_retention(Some(value as u32), None, window, cx);
            });
        number_inputs.insert("history.retention.value", retention_value);
        let retention_unit = match settings.clipboard.history.retention.unit {
            kwikpaste_core::settings::RetentionUnit::Minutes => "minutes",
            kwikpaste_core::settings::RetentionUnit::Hours => "hours",
            kwikpaste_core::settings::RetentionUnit::Days => "days",
            kwikpaste_core::settings::RetentionUnit::Weeks => "weeks",
            kwikpaste_core::settings::RetentionUnit::Months => "months",
            kwikpaste_core::settings::RetentionUnit::Forever => "forever",
        };
        let retention_unit_state =
            SelectState::new(retention_unit_options(), Some(retention_unit), window, cx);
        let retention_unit_sub =
            retention_unit_state.on_change_in(window, cx, |this, value, window, cx| {
                if let Some(value) = value {
                    this.change_retention(None, Some(retention_unit_from_key(&value)), window, cx);
                }
            });
        selects.insert("history.retention.unit", retention_unit_state);
        // 材质切换后窗口重套背板，分层底色也要跟着重画；选项显示的仍是用户的设置值（同 1.x）。
        let material_subscription =
            cx.observe_global::<crate::platform::material::WindowMaterial>(|_, cx| cx.notify());
        let hotkey_status_subscription =
            cx.observe_global::<hotkey::RegistrationStatus>(|_, cx| cx.notify());
        // 截图验收（只在自测里）：`KP_PREFERENCES_DEMO` 为 rule / export / export-readable / apps
        // 时打开对应的弹框。
        // 弹框挂在窗口的 Root 上，要等 `open_window` 装好 Root 之后才能弹。
        if crate::selftest::active()
            && let Ok(demo) = std::env::var("KP_PREFERENCES_DEMO")
        {
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| match demo.as_str() {
                    "rule" => this.add_retention_rule(window, cx),
                    "export" => this.open_export(ExportKind::Backup, window, cx),
                    "export-readable" => this.open_export(ExportKind::Readable, window, cx),
                    "apps" => this.open_source_apps(window, cx),
                    #[cfg(all(debug_assertions, target_os = "windows"))]
                    "translation-models"
                        if crate::selftest::preferences_requested()
                            && crate::selftest::capture_mode() =>
                    {
                        this.test_translation_models(window, cx);
                    }
                    #[cfg(all(debug_assertions, target_os = "windows"))]
                    "screenshot-models"
                        if crate::selftest::preferences_requested()
                            && crate::selftest::capture_mode() =>
                    {
                        this.test_screenshot_models(window, cx);
                    }
                    other => log::warn!("unknown preferences demo {other}"),
                });
            })
            .detach();
        }
        let lan_state = core_host::core(cx).map(|core| core.lan_sync_state());
        let (translate, translate_subscriptions) =
            translate::TranslateControls::new(&settings, window, cx);
        let (remote, remote_subscriptions) =
            remote_sync::RemoteControls::new(&settings, window, cx);
        let subscriptions: Vec<Subscription> = core_events(cx)
            .map(|events| {
                cx.subscribe_in(&events, window, |this, _, event: &CoreEvent, window, cx| {
                    if let CoreEvent::SettingsUpdated { delta, .. } = event {
                        this.sync_settings(delta, window, cx);
                    }
                    if matches!(
                        event,
                        CoreEvent::GroupsUpdated | CoreEvent::ClipboardReloaded
                    ) {
                        this.refresh_startup_groups(window, cx);
                    }
                    if matches!(
                        event,
                        CoreEvent::LanSyncChanged | CoreEvent::LanDevicePaired { .. }
                    ) && let Some(core) = core_host::core(cx)
                    {
                        this.lan_state = Some(core.lan_sync_state());
                        cx.notify();
                    }
                    if matches!(event, CoreEvent::RemoteSyncChanged)
                        && let Some(core) = core_host::core(cx)
                    {
                        this.remote.state = Some(core.remote_sync_state());
                        cx.notify();
                    }
                    if matches!(event, CoreEvent::WeTypeChanged) && this.tab == TabId::Extensions {
                        cx.notify();
                    }
                    // 扩展生命周期变化会使缓存的能力状态失效，并刷新识别状态。
                    if matches!(event, CoreEvent::ExtensionsChanged) {
                        this.ocr_support = None;
                        this.ocr_refresh = this.ocr_refresh.wrapping_add(1);
                        this.translate.reload_ai(window, cx);
                        cx.notify();
                    }
                    if this.tab == TabId::Extensions
                        && matches!(event, CoreEvent::OcrChanged | CoreEvent::ExtensionsChanged)
                    {
                        this.refresh_image_text(cx);
                    }
                    // 停在数据概览页时，新采集、清理和分组变化都实时反映到统计上。
                    if matches!(event, CoreEvent::ClipboardReloaded) {
                        this.storage_location =
                            core_host::core(cx).and_then(|core| core.storage_location().ok());
                        this.icons.update(cx, |icons, cx| icons.clear(None, cx));
                        cx.notify();
                    }
                    if this.tab == TabId::Data
                        && matches!(
                            event,
                            CoreEvent::ClipboardUpserted { .. }
                                | CoreEvent::ClipboardCleaned { .. }
                                | CoreEvent::ClipboardReloaded
                                | CoreEvent::GroupsUpdated
                        )
                    {
                        this.refresh_storage_overview(cx);
                    }
                })
            })
            .into_iter()
            .chain([
                search_subscription,
                language_sub,
                lan_name_sub,
                lan_max_image_sub,
                retention_value_sub,
                retention_unit_sub,
                material_subscription,
                hotkey_status_subscription,
            ])
            .chain(setting_subscriptions)
            .chain(translate_subscriptions)
            .chain(remote_subscriptions)
            .collect();
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.observe(&icons, |_, _, cx| cx.notify()));
        if let Some(state) = cx
            .try_global::<crate::platform::updater::ExtensionStateHost>()
            .map(|host| host.0.clone())
        {
            subscriptions.push(cx.observe(&state, |_, _, cx| cx.notify()));
        }
        // 窗口一打开就有焦点，Esc 不用先点一下界面就能关窗。
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // 录制时按键只送到根节点：切到别的应用或焦点移到别的控件，就结束录制、恢复全局热键。
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.stop_recording(cx);
            }
        }));
        subscriptions.push(cx.on_blur(&focus, window, |this, _, cx| this.stop_recording(cx)));
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.commit_focused_input(window, cx);
                this.abandon_remote_code(cx);
            });
            true
        });
        let scroll = ScrollHandle::new();
        let setting_anchors = schema::tabs(portable)
            .iter()
            .flat_map(|tab| &tab.sections)
            .flat_map(|section| &section.settings)
            .map(|setting| (setting.id, ScrollAnchor::for_handle(scroll.clone())))
            .collect();
        let tab = initial_tab();
        let mut preferences = Self {
            tab,
            advanced_expanded: Default::default(),
            setting_anchors,
            sidebar_collapsed: settings.appearance.preferences_sidebar_collapsed,
            sidebar_transition: None,
            settings,
            retention_pending: false,
            search,
            _subscriptions: subscriptions,
            language,
            selects,
            options_language: i18n::language(),
            number_inputs,
            sliders,
            scroll,
            focus,
            recording: None,
            shortcut_detail: None,
            recording_panel: None,
            shortcut_conflict: None,
            storage_overview: None,
            storage_location,
            storage_migrating: false,
            lan_state,
            lan_code_hidden: false,
            extensions_expanded: Default::default(),
            extension_page: None,
            extension_nav_open: tab == TabId::Extensions,
            ocr_status: None,
            ocr_refresh: 0,
            ocr_support: None,
            lan_name,
            translate,
            lan_max_image,
            remote,
            icons,
            groups: Vec::new(),
            auto_group_apps: Vec::new(),
        };
        preferences.refresh_startup_groups(window, cx);
        preferences.refresh_auto_group_apps(window, cx);
        preferences
    }

    /// 分组增删、改名或导入后刷新分组列表与启动分组；已删除的保存值只作占位显示。
    fn refresh_startup_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let groups = match core.list_groups().await {
                Ok(groups) => groups,
                Err(error) => {
                    log::warn!("startup groups could not be loaded: {error:#}");
                    return;
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.groups = groups;
                this.sync_startup_group_options(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// 启动分组下拉：两个固定项加当前全部分组。
    fn sync_startup_group_options(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.selects.get("window.selectGroupOnOpen") else {
            return;
        };
        let mut options = ["all", "preserve"]
            .into_iter()
            .map(|value| SelectOption::new(value, startup_group_label(value)))
            .collect::<Vec<_>>();
        options.extend(
            self.groups
                .iter()
                .map(|group| SelectOption::new(format!("group:{}", group.id), group.name.clone())),
        );
        state.set_options(options, window, cx);
        state.set_value(
            &self.settings.clipboard.window.select_group_on_open,
            window,
            cx,
        );
    }

    /// 切换界面语言后，下拉选项与占位文字换成新语言（选中值不变）。
    fn relabel_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = i18n::language();
        if self.options_language == language {
            return;
        }
        self.options_language = language;
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        for setting in schema::tabs(portable)
            .iter()
            .flat_map(|tab| &tab.sections)
            .flat_map(|section| &section.settings)
        {
            if let (Control::Select(_), Some(state)) =
                (setting.control, self.selects.get(setting.id))
            {
                state.set_options(select_options(setting), window, cx);
            }
        }
        if let Some(state) = self.selects.get("history.retention.unit") {
            state.set_options(retention_unit_options(), window, cx);
        }
        self.sync_startup_group_options(window, cx);
        self.search
            .set_placeholder(i18n::t("preferences:search.placeholder"), window, cx);
        self.lan_name.set_placeholder(
            i18n::t("preferences:schema.settings.sync.lan.deviceName.placeholder"),
            window,
            cx,
        );
        self.translate.relabel(&self.settings, window, cx);
        self.remote.relabel(window, cx);
    }

    /// 导入或其它入口更新设置后，同步快照及独立持有状态的控件；下拉、数字框和滑块只同步这次改到的。
    /// 分组列表由 `GroupsUpdated` 单独刷新。
    fn sync_settings(
        &mut self,
        delta: &SettingsDelta,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx) else {
            return;
        };
        self.settings = core.settings();
        let settings = values::to_json(&self.settings);
        let portable = core.paths().is_portable();
        for setting in schema::tabs(portable)
            .iter()
            .flat_map(|tab| &tab.sections)
            .flat_map(|section| &section.settings)
        {
            let Some(path) = setting.path.filter(|path| delta.touches(path)) else {
                continue;
            };
            if let Some(state) = self.selects.get(setting.id)
                && let Some(value) = values::get_choice(&settings, path)
            {
                state.set_value(&value, window, cx);
            }
            if let Some(state) = self.number_inputs.get(setting.id) {
                state.set_value(values::get_u64(&settings, path), window, cx);
            }
            if let Some(state) = self.sliders.get(setting.id) {
                state.set_value(values::get_u64(&settings, path).min(100) as u8, window, cx);
            }
        }
        if let Some(value) = values::get_choice(&settings, "appearance.language") {
            self.language.set_value(&value, window, cx);
        }
        // 输入框里还没提交的内容只在这次改到它时才被覆盖。
        if delta.touches("sync.lan.deviceName")
            && self.lan_name.value(cx).as_ref() != self.settings.sync.lan.device_name
        {
            self.lan_name
                .set_value(self.settings.sync.lan.device_name.clone(), window, cx);
        }
        if delta.touches("sync.lan.maxImageMb") {
            self.lan_max_image.set_value(
                u64::from(self.settings.sync.lan.max_image_mb),
                window,
                cx,
            );
        }
        self.sidebar_collapsed = self.settings.appearance.preferences_sidebar_collapsed;
        if delta.touches("clipboard.history.retention") {
            self.sync_retention(window, cx);
        }
        if delta.touches("extensions.translate") {
            self.translate.sync(&self.settings, window, cx);
        }
        self.remote.sync(&self.settings, delta, window, cx);
        cx.notify();
    }

    /// 取消保留策略编辑或外部更新后，两个控件都回到已保存的值。
    fn sync_retention(&self, window: &mut Window, cx: &mut Context<Self>) {
        let retention = &self.settings.clipboard.history.retention;
        if let Some(state) = self.number_inputs.get("history.retention.value") {
            state.set_value(u64::from(retention.value), window, cx);
        }
        if let Some(state) = self.selects.get("history.retention.unit") {
            state.set_value(retention_unit_key(retention.unit), window, cx);
        }
    }

    /// 先按候选策略预演；会删除历史时，确认之前不落盘。
    fn change_retention(
        &mut self,
        value: Option<u32>,
        unit: Option<RetentionUnit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.retention_pending {
            return;
        }
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let mut history = core.settings().clipboard.history;
        let saved = history.retention.clone();
        if let Some(value) = value {
            history.retention.value = value;
        }
        if let Some(unit) = unit {
            history.retention.unit = unit;
        }
        if history.retention == saved {
            return;
        }
        self.retention_pending = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let preview = core.preview_cleanup(history.clone()).await;
            let confirmed = match preview {
                Ok(preview) if preview.removed > 0 => {
                    let Ok(answer) = this.update_in(cx, |_, window, cx| {
                        kwikpaste_ui::confirm(
                            ConfirmSpec::new(i18n::t("preferences:retentionConfirm.title"))
                                .content(i18n::t_args(
                                    "preferences:retentionConfirm.content",
                                    &[("count", &preview.removed.to_string())],
                                ))
                                .danger(),
                            window,
                            cx,
                        )
                    }) else {
                        return;
                    };
                    answer.await.unwrap_or(false)
                }
                Ok(_) => true,
                Err(error) => {
                    let _ = cx.update(|window, cx| {
                        toast::show(
                            Toast::error(i18n::t_args(
                                "commands:error",
                                &[
                                    ("label", &i18n::t("commands:labels.previewHistoryCleanup")),
                                    ("message", &error.to_string()),
                                ],
                            )),
                            window,
                            cx,
                        )
                    });
                    false
                }
            };
            let result = if confirmed {
                Some(
                    core.update_settings(values::patch(
                        "clipboard.history.retention",
                        json!(history.retention),
                    ))
                    .await,
                )
            } else {
                None
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.retention_pending = false;
                this.settings = core.settings();
                this.sync_retention(window, cx);
                if let Some(Err(error)) = result {
                    toast::show(
                        Toast::error(i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.saveSettings")),
                                ("message", &error.to_string()),
                            ],
                        )),
                        window,
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn update(&mut self, path: &'static str, value: serde_json::Value, cx: &mut Context<Self>) {
        let mut patch = values::patch(path, value.clone());
        if path == "clipboard.display.density"
            && value == "custom"
            && let Some(seed) = values::custom_density_seed(&self.settings)
        {
            patch = values::merge(patch, seed);
        }
        self.apply_patch(patch, cx);
    }

    /// 所有控件共用同一条落盘路径，不把结构化设置误写成字符串。
    fn apply_patch(&mut self, patch: serde_json::Value, cx: &mut Context<Self>) {
        if let Some(core) = core_host::core(cx).cloned() {
            let patch_for_task = patch.clone();
            cx.spawn(
                async move |this, cx| match core.update_settings(patch_for_task).await {
                    Ok(settings) => {
                        let _ = this.update(cx, |this, cx| {
                            this.settings = settings;
                            cx.notify();
                        });
                    }
                    Err(error) => log::error!("preferences update failed: {error}"),
                },
            )
            .detach();
        } else {
            let merged = values::merge(values::to_json(&self.settings), patch);
            if let Ok(settings) = serde_json::from_value(merged) {
                self.settings = settings;
            }
            cx.notify();
        }
    }

    fn begin_recording(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_panel.is_some() {
            self.finish_panel_recording(cx);
        }
        self.shortcut_conflict = None;
        self.recording = Some(id);
        hotkey::suspend(cx.entity_id(), cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn finish_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        hotkey::resume(cx.entity_id(), cx);
        cx.notify();
    }

    /// 关窗前提交正在编辑的数字框、设备名和翻译的 AI 接口：它们只在失焦或回车时保存，
    /// 移除窗口不会再发失焦。
    fn commit_focused_input(&self, window: &Window, cx: &mut App) {
        for state in self.number_inputs.values().chain([&self.lan_max_image]) {
            state.commit_if_focused(window, cx);
        }
        self.lan_name.commit_if_focused(window, cx);
        self.translate.commit_if_focused(window, cx);
        self.remote.commit_if_focused(window, cx);
    }

    /// 结束正在进行的全局快捷键或窗口内按键录制。
    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.finish_recording(cx);
        }
        if self.recording_panel.is_some() {
            self.finish_panel_recording(cx);
        }
    }

    fn capture_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.recording else {
            return;
        };
        if event.keystroke.key.eq_ignore_ascii_case("escape") {
            self.finish_recording(cx);
            return;
        }
        if !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.platform
            && matches!(
                event.keystroke.key.to_ascii_lowercase().as_str(),
                "backspace" | "delete"
            )
        {
            self.save_recorded_shortcut(id, String::new(), window, cx);
            return;
        }
        let Some(shortcut) = shortcut_from_keystroke(&event.keystroke) else {
            return;
        };
        if let Some(user) = shortcut_page::global_shortcut_user(id, &shortcut, &self.settings) {
            self.hold_conflict(
                shortcut_page::ShortcutTarget::Global(id),
                shortcut,
                user,
                cx,
            );
            return;
        }
        self.save_recorded_shortcut(id, shortcut, window, cx);
    }

    fn save_recorded_shortcut(
        &mut self,
        path_id: &'static str,
        value: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = shortcut_path(path_id) else {
            self.finish_recording(cx);
            return;
        };
        let patch = values::patch(path, json!(value));
        if let Some(core) = core_host::core(cx).cloned() {
            cx.spawn(async move |this, cx| {
                let result = core.update_settings(patch).await;
                let _ = this.update(cx, |this, cx| {
                    this.recording = None;
                    hotkey::resume(cx.entity_id(), cx);
                    match result {
                        Ok(settings) => this.settings = settings,
                        Err(error) => log::error!("shortcut update failed: {error}"),
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            let merged = values::merge(values::to_json(&self.settings), patch);
            if let Ok(settings) = serde_json::from_value(merged) {
                self.settings = settings;
            }
            self.finish_recording(cx);
        }
    }

    fn refresh_storage_overview(&mut self, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = core.storage_overview().await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(overview) => this.storage_overview = Some(overview),
                    Err(error) => log::warn!("storage overview failed: {error:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clean_resource_cache(&mut self, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            match core.clean_resource_cache().await {
                Ok(result) => log::info!(
                    "preferences cleaned {} cache files ({} bytes)",
                    result.removed_files,
                    result.removed_bytes
                ),
                Err(error) => log::warn!("preferences cache cleanup failed: {error:#}"),
            }
            if let Ok(overview) = core.storage_overview().await {
                let _ = this.update(cx, |this, cx| {
                    this.storage_overview = Some(overview);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn run_history_cleanup(&mut self, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |_this, _cx| match core.run_cleanup_now().await {
            Ok(result) => log::info!(
                "preferences history cleanup removed {} items",
                result.removed
            ),
            Err(error) => log::warn!("preferences history cleanup failed: {error:#}"),
        })
        .detach();
    }

    /// 打开确认框后按内容类别或来源应用清理普通记录；收藏与置顶由 core 保留。
    fn clear_storage_scope(
        &self,
        scope: ClearScope,
        title: gpui::SharedString,
        content: gpui::SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let entity = cx.entity().downgrade();
        let answer = form_dialog(
            DialogSpec::new(title)
                .ok_text(i18n::t("preferences:overview.clear.confirm"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| {
                div()
                    .kp_text(TextSize::Sm)
                    .child(content.clone())
                    .into_any_element()
            },
            window,
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                match core.clear_items_in_scope(scope).await {
                    Ok(removed) => {
                        let _ = entity.update_in(cx, |this, window, cx| {
                            toast::show(
                                Toast::success(i18n::t_args(
                                    "preferences:overview.clear.done",
                                    &[("count", &removed.to_string())],
                                )),
                                window,
                                cx,
                            );
                            this.refresh_storage_overview(cx);
                        });
                    }
                    Err(error) => log::warn!("scoped storage cleanup failed: {error:#}"),
                }
            })
            .detach();
    }

    /// 清空记录（1.x `confirmClearClipboardItems`）：收藏和置顶默认保留，勾选后连带删除。
    fn clear_history(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let delete_favorites = Rc::new(Cell::new(false));
        let delete_pinned = Rc::new(Cell::new(false));
        let answer = form_dialog(
            DialogSpec::new(i18n::t("commands:clearConfirm.title"))
                .ok_text(i18n::t("common:actions.clear"))
                .cancel_text(i18n::t("common:actions.cancel"))
                .danger(),
            {
                let delete_favorites = delete_favorites.clone();
                let delete_pinned = delete_pinned.clone();
                move |_, _| {
                    let toggle = |id: &'static str, key: &str, flag: &Rc<Cell<bool>>| {
                        let flag = flag.clone();
                        Checkbox::new(id)
                            .label(i18n::t(key))
                            .checked(flag.get())
                            .on_change(move |checked, window, _| {
                                flag.set(checked);
                                window.refresh();
                            })
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(space(3.))
                        .kp_text(TextSize::Sm)
                        .child(i18n::t("commands:clearConfirm.content"))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_x(space(5.))
                                .gap_y(space(2.))
                                .child(toggle(
                                    "clear-history-favorites",
                                    "commands:clearConfirm.deleteFavorites",
                                    &delete_favorites,
                                ))
                                .child(toggle(
                                    "clear-history-pinned",
                                    "commands:clearConfirm.deletePinned",
                                    &delete_pinned,
                                )),
                        )
                        .into_any_element()
                }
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
                let result = core
                    .clear_items(delete_favorites.get(), delete_pinned.get())
                    .await;
                let _ = entity.update_in(cx, |this, window, cx| match result {
                    Ok(removed) => {
                        toast::show(
                            Toast::success(i18n::t_args(
                                "preferences:overview.clear.done",
                                &[("count", &removed.to_string())],
                            )),
                            window,
                            cx,
                        );
                        this.refresh_storage_overview(cx);
                    }
                    Err(error) => {
                        log::warn!("clearing history failed: {error:#}");
                        let message = i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.clearClipboardItems")),
                                ("message", &error.to_string()),
                            ],
                        );
                        toast::show(Toast::error(message), window, cx);
                    }
                });
            })
            .detach();
    }

    /// 确认后打开管理员权限启动：写设置并以管理员身份重启。
    fn confirm_run_as_admin(&self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(i18n::t(
                "preferences:schema.settings.permissions.adminRestartConfirm.title",
            ))
            .content(i18n::t(
                "preferences:schema.settings.permissions.adminRestartConfirm.content",
            ))
            .ok_text(i18n::t(
                "preferences:schema.settings.permissions.adminRestartConfirm.ok",
            ))
            .cancel_text(i18n::t("common:actions.cancel")),
            window,
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                if answer.await.unwrap_or(false) {
                    let _ = cx.update(|_, cx| crate::platform::autostart::enable_run_as_admin(cx));
                }
            })
            .detach();
    }

    /// 确认后恢复默认偏好（历史记录不动）。各控件的状态只在构造时按设置初始化，
    /// 所以重置后整个视图按新设置重建，保留当前页、滚动位置和窗口内的展开状态。
    fn reset_preferences(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(i18n::t(
                "preferences:schema.settings.diagnostics.resetPreferences.confirmTitle",
            ))
            .content(i18n::t(
                "preferences:schema.settings.diagnostics.resetPreferences.confirmContent",
            ))
            .ok_text(i18n::t("common:actions.reset"))
            .cancel_text(i18n::t("common:actions.cancel"))
            .danger(),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let result = core.reset_settings().await;
                let _ = entity.update_in(cx, |this, window, cx| match result {
                    Ok(_) => {
                        crate::platform::apply_language(cx);
                        let (tab, scroll, expanded, anchors) = (
                            this.tab,
                            this.scroll.clone(),
                            this.advanced_expanded.clone(),
                            this.setting_anchors.clone(),
                        );
                        *this = Self::new(window, cx);
                        this.tab = tab;
                        this.scroll = scroll;
                        this.advanced_expanded = expanded;
                        this.setting_anchors = anchors;
                        this.refresh_storage_overview(cx);
                        toast::show(
                            Toast::success(i18n::t("commands:messages.settingsReset")),
                            window,
                            cx,
                        );
                        cx.notify();
                    }
                    Err(error) => {
                        log::warn!("resetting preferences failed: {error:#}");
                        let message = i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.resetSettings")),
                                ("message", &error.to_string()),
                            ],
                        );
                        toast::show(Toast::error(message), window, cx);
                    }
                });
            })
            .detach();
    }

    /// 数据目录行右侧的打开 / 更改 / 还原；迁移中只能打开，自定义目录不可用时不能更改。
    fn render_storage_actions(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let location = self.storage_location.as_ref();
        let fallback = location.and_then(|location| location.unavailable_custom_path.as_deref());
        let disabled = self.storage_migrating || fallback.is_some();
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let open = Button::new("storage-open", i18n::t("preferences:storageLocation.open"))
            .disabled(self.storage_migrating)
            .on_click(
                cx.listener(|this, _, _, cx| this.open_directory(PreferenceDirectory::Data, cx)),
            );
        let change = Button::new(
            "storage-change",
            i18n::t("preferences:storageLocation.change"),
        )
        .disabled(disabled)
        .loading(self.storage_migrating)
        .on_click(cx.listener(|this, _, window, cx| this.change_storage_directory(window, cx)));
        let reset = Button::new(
            "storage-reset",
            i18n::t("preferences:storageLocation.reset"),
        )
        .disabled(
            self.storage_migrating
                || (fallback.is_none() && !location.is_some_and(|location| location.is_custom)),
        )
        .on_click(cx.listener(|this, _, window, cx| this.reset_storage_directory(window, cx)));
        let mut actions = div().flex().items_center().gap(space(2.)).child(open);
        if !portable {
            actions = actions.child(change);
        }
        if !portable
            && location.is_some_and(|location| {
                location.is_custom || location.unavailable_custom_path.is_some()
            })
        {
            actions = actions.child(reset);
        }
        actions.into_any_element()
    }

    fn change_storage_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.storage_migrating
            || self
                .storage_location
                .as_ref()
                .is_some_and(|location| location.unavailable_custom_path.is_some())
        {
            return;
        }
        let task = crate::clipboard::view::pin::prompt_for_paths(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(i18n::t("preferences:storageLocation.pickTitle")),
            },
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let Some(paths) = task.await else {
                    return;
                };
                let Some(parent) = paths.into_iter().next() else {
                    return;
                };
                let _ = entity.update_in(cx, |this, window, cx| {
                    if kwikpaste_core::cloud_sync_provider(&parent).is_some() {
                        let answer = kwikpaste_ui::confirm(
                            ConfirmSpec::new(i18n::t(
                                "preferences:storageLocation.cloudConfirmTitle",
                            ))
                            .content(i18n::t("preferences:storageLocation.cloudConfirmContent"))
                            .ok_text(i18n::t("common:actions.continue"))
                            .cancel_text(i18n::t("common:actions.cancel")),
                            window,
                            cx,
                        );
                        let entity = cx.entity().downgrade();
                        window
                            .spawn(cx, async move |cx| {
                                if answer.await.unwrap_or(false) {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.start_storage_change(parent, cx)
                                    });
                                }
                            })
                            .detach();
                    } else {
                        this.start_storage_change(parent, cx);
                    }
                });
            })
            .detach();
    }

    fn start_storage_change(&mut self, parent: PathBuf, cx: &mut Context<Self>) {
        if self.storage_migrating {
            return;
        }
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        self.storage_migrating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = core.change_storage_location(parent).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.storage_migrating = false;
                match result {
                    Ok(result) => {
                        this.storage_location = Some(result.location);
                        this.storage_overview = None;
                        this.refresh_storage_overview(cx);
                        toast::show(
                            Toast::success(i18n::t("preferences:storageLocation.changed")),
                            window,
                            cx,
                        );
                    }
                    Err(error) => {
                        log::warn!("storage location switch failed: {error:#}");
                        let message = i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.changeStorageLocation")),
                                ("message", &error.to_string()),
                            ],
                        );
                        toast::show(Toast::error(message), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reset_storage_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.storage_migrating {
            return;
        }
        let content = match self
            .storage_location
            .as_ref()
            .and_then(|location| location.unavailable_custom_path.as_deref())
        {
            Some(path) => i18n::t_args(
                "preferences:storageLocation.resetUnavailableConfirmContent",
                &[("path", path)],
            ),
            None => i18n::t("preferences:storageLocation.resetConfirmContent"),
        };
        let answer = kwikpaste_ui::confirm(
            ConfirmSpec::new(i18n::t("preferences:storageLocation.resetConfirmTitle"))
                .content(content)
                .ok_text(i18n::t("preferences:storageLocation.reset"))
                .cancel_text(i18n::t("common:actions.cancel")),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if answer.await.unwrap_or(false) {
                    let _ = entity.update(cx, |this, cx| this.start_storage_reset(cx));
                }
            })
            .detach();
    }

    fn start_storage_reset(&mut self, cx: &mut Context<Self>) {
        if self.storage_migrating {
            return;
        }
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        self.storage_migrating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = core.reset_storage_location().await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.storage_migrating = false;
                match result {
                    Ok(result) => {
                        this.storage_location = Some(result.location);
                        this.storage_overview = None;
                        this.refresh_storage_overview(cx);
                        toast::show(
                            Toast::success(i18n::t("preferences:storageLocation.restored")),
                            window,
                            cx,
                        );
                    }
                    Err(error) => {
                        log::warn!("storage location switch failed: {error:#}");
                        let message = i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.resetStorageLocation")),
                                ("message", &error.to_string()),
                            ],
                        );
                        toast::show(Toast::error(message), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_directory(&self, target: PreferenceDirectory, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx) else {
            return;
        };
        match core.preference_directory(target) {
            Ok(path) => cx.reveal_path(&path),
            Err(error) => log::warn!("could not open preference directory: {error:#}"),
        }
    }

    /// 操作按钮的文字取设置项的 `controlLabel`，没有时显示“打开”；危险操作用红色描边按钮。
    fn render_action(
        &self,
        id: &'static str,
        danger: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let label = match id {
            "capture.order" | "history.rules" => {
                i18n::t(&format!("preferences:schema.settings.{id}.title"))
            }
            _ => {
                let label =
                    text::optional(&format!("preferences:schema.settings.{id}.controlLabel"));
                if label.is_empty() {
                    i18n::t("common:actions.open")
                } else {
                    label
                }
            }
        };
        let entity = cx.entity().downgrade();
        Button::new(format!("action-{id}"), label)
            .when(danger, |button| button.danger_outline())
            .on_click(move |_, window, cx| {
                let Some(entity) = entity.upgrade() else {
                    return;
                };
                entity.update(cx, |this, cx| match id {
                    "backup.export" => this.open_export(ExportKind::Backup, window, cx),
                    "backup.importHistory" => this.import_backup(window, cx),
                    "localData.cleanCache" => this.clean_resource_cache(cx),
                    "history.cleanupStatus" => this.run_history_cleanup(cx),
                    "localData.clearHistory" => this.clear_history(window, cx),
                    "localData.dataDirectory" => this.open_directory(PreferenceDirectory::Data, cx),
                    "localData.logDirectory" => this.open_directory(PreferenceDirectory::Logs, cx),
                    "organizing.customGroups" => this.open_group_manager(window, cx),
                    "source.excludedApps" => {
                        this.open_source_apps_for("source.excludedApps", window, cx)
                    }
                    "shortcuts.pauseApps" => {
                        this.open_source_apps_for("shortcuts.pauseApps", window, cx)
                    }
                    "capture.mergeLinesApps" => {
                        this.open_source_apps_for("capture.mergeLinesApps", window, cx)
                    }
                    "actions.visible" => this.open_action_visibility(window, cx),
                    "appearance.groupBar" => this.open_group_bar(window, cx),
                    "control.reopenOnboarding" => {
                        if let Err(error) = super::open_onboarding(cx) {
                            log::warn!("could not reopen onboarding: {error:#}");
                        }
                    }
                    "about.checkUpdates" => crate::platform::updater::check_now(cx),
                    "about.website" => cx.open_url(text::WEBSITE_URL),
                    "about.github" => cx.open_url(text::REPOSITORY_URL),
                    "diagnostics.reportProblem" => this.report_problem(window, cx),
                    "diagnostics.resetPreferences" => this.reset_preferences(window, cx),
                    _ => log::info!("preferences action requested: {id}"),
                });
            })
            .into_any_element()
    }

    /// 分段与磁贴选定后写回设置；换音色时顺带试听，点已选中的音色也再响一次。
    fn choice_handler(
        &self,
        path: Option<&'static str>,
        numeric: bool,
        cx: &Context<Self>,
    ) -> choices::OnSelect {
        let entity = cx.entity().downgrade();
        Rc::new(move |value, _, cx| {
            let Some(path) = path else {
                return;
            };
            let _ = entity.update(cx, |this, cx| {
                if path == "clipboard.feedback.copySoundTone"
                    && let Ok(tone) = serde_json::from_value(json!(value))
                {
                    this.preview_copy_sound(tone, cx);
                }
                if numeric {
                    this.apply_patch(values::choice_patch(path, value, true), cx);
                } else {
                    // 走 `update`：切到自定义密度时要带上当前档位的间距作起点。
                    this.update(path, json!(value), cx);
                }
            });
        })
    }

    /// 试听取滑块当前值，不等待异步落盘；平台层异步播放，不阻塞偏好窗。
    fn preview_copy_sound(&self, tone: CopySoundTone, cx: &App) {
        let volume_percent = self.sliders.get("copy.sound.volume").map_or(
            self.settings.clipboard.feedback.copy_sound_volume.min(100),
            |state| state.value(cx),
        );
        if let Some(core) = core_host::core(cx) {
            core.play_copy_sound(tone, volume_percent);
        }
    }

    /// 拖放按当前位置移入目标行；未启用的格式仍保留在顺序中，避免开关采集类型时丢失位置。
    fn move_capture_kind_to(&mut self, kind: CaptureKind, target: usize, cx: &mut Context<Self>) {
        let mut order = self.settings.clipboard.capture.ordered_kinds();
        if !reorder_capture_kinds(&mut order, kind, target) {
            return;
        }
        match serde_json::to_value(order) {
            Ok(value) => self.update("clipboard.capture.order", value, cx),
            Err(error) => log::warn!("could not encode capture order: {error}"),
        }
    }

    /// 打开快捷动作排序弹框，保存时一次写回顺序和勾选项。
    fn open_action_visibility(&self, window: &mut Window, cx: &mut Context<Self>) {
        let content = &self.settings.clipboard.content;
        self.open_checklist(
            i18n::t("preferences:schema.settings.actions.visible.title"),
            normalized_order(
                &content.item_action_order,
                &Content::default().item_action_order,
            ),
            content.item_actions.clone(),
            |order, enabled| {
                values::merge(
                    values::patch("clipboard.content.itemActionOrder", json!(order)),
                    values::patch("clipboard.content.itemActions", json!(enabled)),
                )
            },
            window,
            cx,
        );
    }

    /// 打开分组栏按钮排序弹框：只存勾选的按钮，没勾的排在后面。
    fn open_group_bar(&self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.settings.clipboard.window.group_bar.clone();
        self.open_checklist(
            i18n::t("preferences:schema.settings.appearance.groupBar.title"),
            normalized_order(&enabled, &GroupBarEntry::ALL),
            enabled,
            |_, enabled| values::patch("clipboard.window.groupBar", json!(enabled)),
            window,
            cx,
        );
    }

    /// 可勾选、可拖动排序的弹框；改动先留在弹框实体里，保存时把完整顺序和按顺序排好的勾选项交给
    /// `save` 生成补丁。
    fn open_checklist<T: ChecklistItem>(
        &self,
        title: SharedString,
        order: Vec<T>,
        enabled: Vec<T>,
        save: impl FnOnce(Vec<T>, Vec<T>) -> serde_json::Value + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|_| ChecklistDialog { order, enabled });
        let content = dialog.clone();
        let answer = form_dialog(
            DialogSpec::new(title)
                .ok_text(i18n::t("common:actions.save"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| content.clone().into_any_element(),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let Some((order, enabled)) = cx
                    .update(|_, cx| {
                        let dialog = dialog.read(cx);
                        let enabled = dialog
                            .order
                            .iter()
                            .copied()
                            .filter(|item| dialog.enabled.contains(item))
                            .collect::<Vec<_>>();
                        (dialog.order.clone(), enabled)
                    })
                    .ok()
                else {
                    return;
                };
                let patch = save(order, enabled);
                let _ = entity.update(cx, |this, cx| this.apply_patch(patch, cx));
            })
            .detach();
    }

    fn add_retention_rule(&self, window: &mut Window, cx: &mut Context<Self>) {
        let rules = &self.settings.clipboard.history.rules;
        let id = (1..=rules.len() + 1)
            .map(|index| format!("custom-{index}"))
            .find(|candidate| !rules.iter().any(|rule| rule.id == *candidate))
            .unwrap_or_else(|| format!("custom-{}", rules.len() + 1));
        let mut rule = RetentionRule {
            id,
            enabled: true,
            keep: kwikpaste_core::settings::Retention {
                value: 7,
                unit: RetentionUnit::Days,
            },
            ..RetentionRule::default()
        };
        rule.categories = Vec::new();
        self.open_retention_rule_editor(None, rule, window, cx);
    }

    fn update_retention_rules(&mut self, rules: Vec<RetentionRule>, cx: &mut Context<Self>) {
        match serde_json::to_value(rules) {
            Ok(value) => self.update("clipboard.history.rules", value, cx),
            Err(error) => log::warn!("could not encode retention rules: {error}"),
        }
    }

    fn edit_retention_rule(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rule) = self.settings.clipboard.history.rules.get(index).cloned() else {
            return;
        };
        self.open_retention_rule_editor(Some(index), rule, window, cx);
    }

    fn open_retention_rule_editor(
        &self,
        index: Option<usize>,
        base: RetentionRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.new(|cx| RetentionRuleEditor::new(&base, window, cx));
        let title_key = if index.is_some() {
            "preferences:retentionRules.form.titleEdit"
        } else {
            "preferences:retentionRules.form.titleCreate"
        };
        let content = editor.clone();
        let answer = form_dialog(
            DialogSpec::new(i18n::t(title_key))
                .ok_text(i18n::t("common:actions.save"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| content.clone().into_any_element(),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let Some(rule) = cx.update(|_, cx| editor.read(cx).to_rule(&base, cx)).ok() else {
                    return;
                };
                let _ = entity.update(cx, |this, cx| {
                    let mut rules = this.settings.clipboard.history.rules.clone();
                    if let Some(index) = index {
                        if let Some(current) = rules.get_mut(index) {
                            *current = rule;
                        }
                    } else {
                        rules.insert(0, rule);
                    }
                    this.update_retention_rules(rules, cx);
                });
            })
            .detach();
    }

    fn render_capture_order(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tokens = theme::semantic(cx);
        let order = self.settings.clipboard.capture.ordered_kinds();
        let rows = order.iter().enumerate().map(|(index, kind)| {
            let kind = *kind;
            let label = capture_kind_label(kind);
            let icon = capture_kind_icon(kind);
            sortable::row(format!("capture-order-{index}"), tokens)
                .when(index > 0, |row| {
                    row.border_t_1().border_color(tokens.border.divider)
                })
                .on_drag(CaptureOrderDrag { kind }, |dragged, _, _, cx| {
                    cx.new(|_| *dragged)
                })
                .drag_over::<CaptureOrderDrag>(move |style, _, _, _| {
                    sortable::drop_target(style, tokens)
                })
                .on_drop(cx.listener(move |this, dragged: &CaptureOrderDrag, _, cx| {
                    this.move_capture_kind_to(dragged.kind, index, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .cursor_grab()
                        .child(PrefIcon::Grip.view(rems(1.), tokens.text.faint)),
                )
                .child(icon.view(rems(1.), tokens.text.secondary))
                .child(div().flex_1().kp_text(TextSize::Sm).child(label))
                .into_any_element()
        });
        list_tile(tokens).children(rows).into_any_element()
    }

    fn render_retention_rules(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity().downgrade();
        let tokens = theme::semantic(cx);
        let rules = &self.settings.clipboard.history.rules;
        let rows = rules.iter().enumerate().map(|(index, rule)| {
            let rule_id = rule.id.clone();
            let up = entity.clone();
            let down = entity.clone();
            let remove = entity.clone();
            let enabled = rule.enabled;
            let summary = retention_rule_summary(rule);
            let keep = retention_label(rule.keep.value, rule.keep.unit);
            div()
                .flex()
                .items_center()
                .gap(space(2.))
                .px(space(3.))
                .py(space(2.))
                .when(index > 0, |row| {
                    row.border_t_1().border_color(tokens.border.divider)
                })
                .child(
                    Switch::new(format!("retention-enabled-{index}"))
                        .small()
                        .checked(enabled)
                        .accessibility_label(summary.clone())
                        .on_change({
                            let entity = entity.clone();
                            let id = rule_id.clone();
                            move |checked, _, cx| {
                                if let Some(entity) = entity.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        let mut next =
                                            this.settings.clipboard.history.rules.clone();
                                        if let Some(rule) =
                                            next.iter_mut().find(|rule| rule.id == id)
                                        {
                                            rule.enabled = checked;
                                        }
                                        this.update_retention_rules(next, cx);
                                    });
                                }
                            }
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space(0.5))
                        .flex_1()
                        .child(div().kp_text(TextSize::Sm).child(summary))
                        .child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.text.muted)
                                .child(if enabled {
                                    keep
                                } else {
                                    i18n::t("preferences:retentionRules.disabled")
                                }),
                        ),
                )
                .child(
                    Button::new(
                        format!("retention-up-{index}"),
                        i18n::t("preferences:retentionRules.moveUp"),
                    )
                    .small()
                    .ghost()
                    .disabled(index == 0)
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = up.upgrade() {
                            entity.update(cx, |this, cx| {
                                let mut next = this.settings.clipboard.history.rules.clone();
                                if index > 0 {
                                    next.swap(index, index - 1);
                                    this.update_retention_rules(next, cx);
                                }
                            });
                        }
                    }),
                )
                .child(
                    Button::new(
                        format!("retention-down-{index}"),
                        i18n::t("preferences:retentionRules.moveDown"),
                    )
                    .small()
                    .ghost()
                    .disabled(index + 1 >= rules.len())
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = down.upgrade() {
                            entity.update(cx, |this, cx| {
                                let mut next = this.settings.clipboard.history.rules.clone();
                                if index + 1 < next.len() {
                                    next.swap(index, index + 1);
                                    this.update_retention_rules(next, cx);
                                }
                            });
                        }
                    }),
                )
                .child(
                    Button::new(
                        format!("retention-edit-{index}"),
                        i18n::t("preferences:retentionRules.edit"),
                    )
                    .small()
                    .ghost()
                    .on_click({
                        let entity = entity.clone();
                        move |_, window, cx| {
                            if let Some(entity) = entity.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.edit_retention_rule(index, window, cx);
                                });
                            }
                        }
                    }),
                )
                .child(
                    Button::new(
                        format!("retention-delete-{index}"),
                        i18n::t("preferences:retentionRules.delete"),
                    )
                    .small()
                    .danger_outline()
                    .on_click(move |_, _, cx| {
                        if let Some(entity) = remove.upgrade() {
                            entity.update(cx, |this, cx| {
                                let next = this
                                    .settings
                                    .clipboard
                                    .history
                                    .rules
                                    .iter()
                                    .filter(|rule| rule.id != rule_id)
                                    .cloned()
                                    .collect();
                                this.update_retention_rules(next, cx);
                            });
                        }
                    }),
                )
                .into_any_element()
        });
        let add = entity.clone();
        // 规则列表与采集顺序同样是浅灰底的列表块；“添加规则”是列表下方按内容宽度的小按钮。
        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(space(2.))
            .child(if rules.is_empty() {
                empty_tile(i18n::t("preferences:retentionRules.empty"), tokens)
            } else {
                list_tile(tokens).children(rows).into_any_element()
            })
            .child(
                div().flex().child(
                    Button::new("retention-add", i18n::t("preferences:retentionRules.add"))
                        .small()
                        .with_icon(IconName::Plus)
                        .on_click(move |_, window, cx| {
                            if let Some(entity) = add.upgrade() {
                                entity.update(cx, |this, cx| this.add_retention_rule(window, cx));
                            }
                        }),
                ),
            )
            .into_any_element()
    }

    fn render_app_exclusion(
        &self,
        setting_id: &'static str,
        value: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let count = value
            .and_then(|value| {
                value.as_array().map(|items| {
                    app_ids::count_apps(items.iter().filter_map(serde_json::Value::as_str))
                })
            })
            .unwrap_or_default();
        let entity = cx.entity().downgrade();
        Button::new(
            setting_id,
            i18n::t_args(
                "preferences:schema.settings.source.excludedApps.count",
                &[("count", &count.to_string())],
            ),
        )
        .on_click(move |_, window, cx| {
            if let Some(entity) = entity.upgrade() {
                entity.update(cx, |this, cx| {
                    this.open_source_apps_for(setting_id, window, cx)
                });
            }
        })
        .into_any_element()
    }

    /// 采集类型使用与 1.x 相同的五项多选控件，并一次性提交对象补丁。
    fn render_capture_kinds(
        &self,
        value: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let capture = value.unwrap_or_default();
        let entity = cx.entity().downgrade();
        div()
            .flex()
            .flex_wrap()
            .gap(space(2.))
            .children(values::CAPTURE_KINDS.into_iter().map(|kind| {
                let checked = capture
                    .get(kind)
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let label = i18n::t(&format!("preferences:schema.captureKinds.{kind}"));
                let callback_entity = entity.clone();
                Checkbox::new(format!("capture-kind-{kind}"))
                    .label(label.clone())
                    .accessibility_label(label)
                    .checked(checked)
                    .on_change(move |checked, _, cx| {
                        if let Some(entity) = callback_entity.upgrade() {
                            entity.update(cx, |this, cx| {
                                let current = values::to_json(&this.settings);
                                let selected: Vec<&str> = values::CAPTURE_KINDS
                                    .into_iter()
                                    .filter(|candidate| {
                                        if *candidate == kind {
                                            checked
                                        } else {
                                            values::get(
                                                &current,
                                                &format!("clipboard.capture.{candidate}"),
                                            )
                                            .and_then(serde_json::Value::as_bool)
                                            .unwrap_or(false)
                                        }
                                    })
                                    .collect();
                                this.apply_patch(values::capture_kinds_patch(&selected), cx);
                            });
                        }
                    })
            }))
            .into_any_element()
    }

    fn render_retention(&self, cx: &App) -> gpui::AnyElement {
        let Some(value_state) = self.number_inputs.get("history.retention.value") else {
            return div().into_any_element();
        };
        let Some(unit_state) = self.selects.get("history.retention.unit") else {
            return div().into_any_element();
        };
        let keep_forever = unit_state
            .selected_value(cx)
            .is_some_and(|value| value.as_ref() == "forever");
        // 数值和单位合起来与其他控件同宽；“永久保留”时只剩单位，仍占满这一列。
        div()
            .flex()
            .items_center()
            .gap(space(2.))
            .when(!keep_forever, |row| {
                row.child(
                    NumberInput::new(value_state)
                        .width(rems(4.5))
                        .disabled(self.retention_pending),
                )
            })
            .child(
                Select::new(unit_state)
                    .disabled(self.retention_pending)
                    .width(if keep_forever {
                        CONTROL_WIDTH
                    } else {
                        rems(7.)
                    })
                    .accessibility_label(i18n::t(
                        "preferences:schema.settings.history.retention.title",
                    )),
            )
            .into_any_element()
    }

    fn refresh_lan_code(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                match core.refresh_lan_pairing_code().await {
                    Ok(state) => {
                        let _ = entity.update(cx, |this, cx| {
                            this.lan_state = Some(state);
                            cx.notify();
                        });
                    }
                    Err(error) => log::warn!("refresh LAN pairing code failed: {error:#}"),
                }
            })
            .detach();
    }

    /// 设备行的配对对话框；附近设备用 id，手动添加时改用地址。
    fn open_lan_pair_dialog(
        &self,
        nearby: Option<LanNearbyView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let address = TextInput::new(
            i18n::t("preferences:lanSync.pairModal.addressPlaceholder"),
            window,
            cx,
        );
        let code = TextInput::new(i18n::t("preferences:lanSync.pairModal.code"), window, cx);
        let address_content = address.clone();
        let code_content = code.clone();
        let nearby_for_content = nearby.clone();
        let title = nearby.as_ref().map_or_else(
            || i18n::t("preferences:lanSync.pairModal.manualTitle"),
            |device| {
                i18n::t_args(
                    "preferences:lanSync.pairModal.title",
                    &[("name", &device.name)],
                )
            },
        );
        let answer = form_dialog(
            DialogSpec::new(title)
                .ok_text(i18n::t("preferences:lanSync.pairModal.ok"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| {
                let mut body = div().flex().flex_col().gap(space(2.));
                if nearby_for_content.is_none() {
                    body = body.child(Input::new(&address_content));
                }
                body.child(Input::new(&code_content)).into_any_element()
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
                let values = cx
                    .update(|_, cx| (address.value(cx).to_string(), code.value(cx).to_string()))
                    .unwrap_or_default();
                let target = nearby.map_or_else(
                    || PairTarget::Address(values.0.trim().to_owned()),
                    |device| PairTarget::Device(device.id),
                );
                match core.pair_lan_device(target, values.1).await {
                    Ok(name) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(
                                Toast::success(i18n::t_args(
                                    "preferences:lanSync.pairedByOther",
                                    &[("name", &name)],
                                )),
                                window,
                                cx,
                            );
                        });
                    }
                    Err(error) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(Toast::error(error.to_string()), window, cx);
                        });
                    }
                }
            })
            .detach();
    }

    fn open_lan_connect_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let address = TextInput::new(
            i18n::t("preferences:lanSync.connect.addressPlaceholder"),
            window,
            cx,
        );
        let content = address.clone();
        let answer = form_dialog(
            DialogSpec::new(i18n::t("preferences:lanSync.connect.title"))
                .ok_text(i18n::t("preferences:lanSync.connect.ok"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| div().child(Input::new(&content)).into_any_element(),
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let address = cx
                    .update(|_, cx| address.value(cx).to_string())
                    .unwrap_or_default();
                match core.connect_lan_device(address.trim().to_owned()).await {
                    Ok(name) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(
                                Toast::success(i18n::t_args(
                                    "preferences:lanSync.connect.success",
                                    &[("name", &name)],
                                )),
                                window,
                                cx,
                            );
                        });
                    }
                    Err(error) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(Toast::error(error.to_string()), window, cx);
                        });
                    }
                }
            })
            .detach();
    }

    fn remove_lan_device(
        &self,
        device: LanDeviceView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let entity = cx.entity().downgrade();
        let title = i18n::t_args(
            "preferences:lanSync.devices.removeConfirmTitle",
            &[("name", &device.name)],
        );
        let answer = form_dialog(
            DialogSpec::new(title)
                .ok_text(i18n::t("preferences:lanSync.devices.remove"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _| {
                div()
                    .kp_text(TextSize::Sm)
                    .child(i18n::t("preferences:lanSync.devices.removeConfirmContent"))
                    .into_any_element()
            },
            window,
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                match core.remove_lan_device(device.id).await {
                    Ok(()) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(
                                Toast::success(i18n::t("preferences:lanSync.devices.removed")),
                                window,
                                cx,
                            );
                        });
                    }
                    Err(error) => {
                        let _ = entity.update_in(cx, |_, window, cx| {
                            toast::show(Toast::error(error.to_string()), window, cx);
                        });
                    }
                }
            })
            .detach();
    }

    /// 同步页：上面是同步开关与选项，下面按“本机”“已配对设备”“附近设备”分组，
    /// 全部用与其他页相同的扁平设置行。
    fn render_lan_sync(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity().downgrade();
        let tokens = theme::semantic(cx);
        let lan = &self.settings.sync.lan;
        let enabled = Switch::new("lan-sync-enabled")
            .accessibility_label(i18n::t(
                "preferences:schema.settings.sync.lan.enabled.title",
            ))
            .checked(lan.enabled)
            .on_change({
                let entity = entity.clone();
                move |checked, _, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.update("sync.lan.enabled", json!(checked), cx);
                        });
                    }
                }
            });
        let options = vec![
            setting_row(
                true,
                i18n::t("preferences:schema.settings.sync.lan.enabled.title"),
                i18n::t("preferences:schema.settings.sync.lan.enabled.description"),
                Some(enabled.into_any_element()),
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:schema.settings.sync.lan.deviceName.title"),
                i18n::t("preferences:schema.settings.sync.lan.deviceName.description"),
                Some(
                    Input::new(&self.lan_name)
                        .width(CONTROL_WIDTH)
                        .into_any_element(),
                ),
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:schema.settings.sync.lan.text.title"),
                gpui::SharedString::default(),
                Some(self.render_lan_switch(
                    "sync.lan.text",
                    lan.text,
                    i18n::t("preferences:schema.settings.sync.lan.text.title"),
                    cx,
                )),
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:schema.settings.sync.lan.image.title"),
                gpui::SharedString::default(),
                Some(self.render_lan_switch(
                    "sync.lan.image",
                    lan.image,
                    i18n::t("preferences:schema.settings.sync.lan.image.title"),
                    cx,
                )),
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:schema.settings.sync.lan.writeClipboard.title"),
                i18n::t("preferences:schema.settings.sync.lan.writeClipboard.description"),
                Some(self.render_lan_switch(
                    "sync.lan.writeClipboard",
                    lan.write_clipboard,
                    i18n::t("preferences:schema.settings.sync.lan.writeClipboard.title"),
                    cx,
                )),
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:schema.settings.sync.lan.maxImageMb.title"),
                i18n::t("preferences:schema.settings.sync.lan.maxImageMb.description"),
                Some(
                    NumberInput::new(&self.lan_max_image)
                        .suffix("MB")
                        .width(CONTROL_WIDTH)
                        .accessibility_label(i18n::t(
                            "preferences:schema.settings.sync.lan.maxImageMb.title",
                        ))
                        .into_any_element(),
                ),
                tokens,
            ),
        ];
        let page = div()
            .flex()
            .flex_col()
            .gap(space(7.))
            .child(section_block(None, None, options, tokens));

        // 没开、正在启动或启动失败时，下面只有一句状态说明。
        let status = if !lan.enabled {
            Some((i18n::t("preferences:lanSync.off"), tokens.text.muted))
        } else {
            match self.lan_state.as_ref() {
                None => Some((i18n::t("preferences:lanSync.starting"), tokens.text.muted)),
                Some(state) if !state.running => Some((
                    state
                        .error
                        .clone()
                        .map_or_else(|| i18n::t("preferences:lanSync.starting"), Into::into),
                    tokens.status.danger.solid,
                )),
                Some(_) => None,
            }
        };
        let Some(state) = self.lan_state.as_ref().filter(|_| status.is_none()) else {
            let (text, color) =
                status.unwrap_or_else(|| (i18n::t("preferences:lanSync.off"), tokens.text.muted));
            return page
                .child(section_block(
                    Some(i18n::t("preferences:lanSync.devices.title")),
                    None,
                    vec![note_row(true, text, color, tokens)],
                    tokens,
                ))
                .into_any_element();
        };

        let port = state.port.unwrap_or(kwikpaste_core::sync::DEFAULT_PORT);
        let addresses = if state.addresses.is_empty() {
            i18n::t("preferences:lanSync.thisDevice.noAddress").to_string()
        } else {
            state
                .addresses
                .iter()
                .map(|address| format_socket_address(address, port))
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let code = state
            .pairing_code
            .as_deref()
            .map_or_else(String::new, ToOwned::to_owned);
        let code_label = if code.is_empty() {
            i18n::t("preferences:lanSync.pairingCode.exhausted")
        } else {
            i18n::t_args(
                "preferences:lanSync.pairingCode.hint",
                &[("count", &state.pairing_attempts_left.to_string())],
            )
        };
        let code_toggle = Button::new(
            "lan-code-toggle",
            if self.lan_code_hidden || code.is_empty() {
                "••••••".to_owned()
            } else {
                code.clone()
            },
        )
        .tooltip(if self.lan_code_hidden {
            i18n::t("preferences:lanSync.pairingCode.show")
        } else {
            i18n::t("preferences:lanSync.pairingCode.hide")
        })
        .disabled(code.is_empty())
        .on_click(cx.listener(|this, _, _, cx| {
            this.lan_code_hidden = !this.lan_code_hidden;
            cx.notify();
        }));
        let code_refresh = Button::new(
            "lan-code-refresh",
            i18n::t("preferences:lanSync.pairingCode.refresh"),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.refresh_lan_code(window, cx);
        }));
        let this_device = vec![
            setting_row(
                true,
                state.device_name.clone().into(),
                addresses.into(),
                None,
                tokens,
            ),
            setting_row(
                false,
                i18n::t("preferences:lanSync.pairingCode.title"),
                code_label,
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(space(2.))
                        .child(code_toggle)
                        .child(code_refresh)
                        .into_any_element(),
                ),
                tokens,
            ),
        ];

        let mut paired = Vec::new();
        for device in state.devices.iter().cloned() {
            let entity = entity.clone();
            let address = device.address.as_deref().map_or_else(
                || i18n::t("preferences:lanSync.devices.offline").to_string(),
                ToOwned::to_owned,
            );
            let presence = if device.online {
                i18n::t("preferences:lanSync.devices.online")
            } else {
                i18n::t("preferences:lanSync.devices.offline")
            };
            let name = device.name.clone();
            let remove = Button::new(
                format!("lan-remove-{}", device.id),
                i18n::t("preferences:lanSync.devices.remove"),
            )
            .on_click(move |_, window, cx| {
                if let Some(entity) = entity.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.remove_lan_device(device.clone(), window, cx);
                    });
                }
            });
            paired.push(setting_row(
                paired.is_empty(),
                name.into(),
                format!("{address} · {presence}").into(),
                Some(remove.into_any_element()),
                tokens,
            ));
        }
        if paired.is_empty() {
            paired.push(note_row(
                true,
                i18n::t("preferences:lanSync.devices.empty"),
                tokens.text.muted,
                tokens,
            ));
        }

        let mut nearby = Vec::new();
        for device in state.nearby.iter().cloned() {
            let entity = entity.clone();
            let label = if device.compatible {
                i18n::t("preferences:lanSync.nearby.pair")
            } else {
                i18n::t("preferences:lanSync.nearby.incompatible")
            };
            let description = format!("{} · {}", device.address, platform_label(device.platform));
            let name = device.name.clone();
            let pair = Button::new(format!("lan-pair-{}", device.id), label)
                .primary()
                .disabled(!device.compatible)
                .on_click(move |_, window, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.open_lan_pair_dialog(Some(device.clone()), window, cx);
                        });
                    }
                });
            nearby.push(setting_row(
                nearby.is_empty(),
                name.into(),
                description.into(),
                Some(pair.into_any_element()),
                tokens,
            ));
        }
        if nearby.is_empty() {
            nearby.push(note_row(
                true,
                i18n::t("preferences:lanSync.nearby.empty"),
                tokens.text.muted,
                tokens,
            ));
        }

        let connect = Button::new("lan-connect", i18n::t("preferences:lanSync.connect.manual"))
            .small()
            .ghost()
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_lan_connect_dialog(window, cx);
            }));
        let manual_pair = Button::new(
            "lan-manual-pair",
            i18n::t("preferences:lanSync.nearby.manual"),
        )
        .small()
        .ghost()
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_lan_pair_dialog(None, window, cx);
        }));

        let page = page
            .child(section_block(
                Some(i18n::t("preferences:lanSync.thisDevice.title")),
                None,
                this_device,
                tokens,
            ))
            .child(section_block(
                Some(i18n::t("preferences:lanSync.devices.title")),
                Some(connect.into_any_element()),
                paired,
                tokens,
            ))
            .child(section_block(
                Some(i18n::t("preferences:lanSync.nearby.title")),
                Some(manual_pair.into_any_element()),
                nearby,
                tokens,
            ));
        #[cfg(target_os = "windows")]
        let page = page.child(
            div()
                .px(space(1.))
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.muted)
                .child(i18n::t("preferences:lanSync.firewallHint")),
        );
        page.into_any_element()
    }

    fn render_lan_switch(
        &self,
        path: &'static str,
        checked: bool,
        label: gpui::SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let entity = cx.entity().downgrade();
        Switch::new(path)
            .accessibility_label(label)
            .checked(checked)
            .on_change(move |checked, _, cx| {
                if let Some(entity) = entity.upgrade() {
                    entity.update(cx, |this, cx| this.update(path, json!(checked), cx));
                }
            })
            .into_any_element()
    }

    /// 「导出」弹框：备份包和 Excel / Markdown 共用一个弹框，`kind` 决定先显示哪一种。
    fn open_export(&self, kind: ExportKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let dialog = cx.new(|cx| ExportDialog::new(kind, core.clone(), window, cx));
        let readable = dialog.read(cx).readable.downgrade();
        let backup_dialog = dialog.downgrade();
        let groups_core = core.clone();
        window
            .spawn(cx, async move |cx| match groups_core.list_groups().await {
                Ok(groups) => {
                    let _ = backup_dialog.update(cx, |dialog, cx| {
                        dialog.groups = groups.clone();
                        cx.notify();
                    });
                    let _ = readable.update(cx, |dialog, cx| {
                        dialog.groups = groups;
                        dialog.groups_ready = true;
                        cx.notify();
                    });
                }
                Err(error) => log::warn!("load readable export groups failed: {error:#}"),
            })
            .detach();
        let content = dialog.clone();
        let validation_dialog = dialog.downgrade();
        let answer = form_dialog(
            DialogSpec::new(i18n::t("preferences:backup.export.dialogTitle"))
                .ok_text(i18n::t("preferences:readableExport.export"))
                .cancel_text(i18n::t("common:actions.cancel"))
                .validate(move |window, cx| {
                    let Some(dialog) = validation_dialog.upgrade() else {
                        return false;
                    };
                    let Some(error) = dialog.read(cx).validation_error(cx) else {
                        return true;
                    };
                    toast::show(Toast::error(error), window, cx);
                    false
                }),
            move |_, _| content.clone().into_any_element(),
            window,
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let Ok(kind) = cx.update(|_, cx| dialog.read(cx).kind) else {
                    return;
                };
                match kind {
                    ExportKind::Backup => export_backup_file(core, dialog, cx).await,
                    ExportKind::Readable => export_readable_files(core, dialog, cx).await,
                }
            })
            .detach();
    }

    fn import_backup(&self, _window: &mut Window, cx: &mut Context<Self>) {
        let prompt = clipboard::view::pin::prompt_for_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            cx,
        );
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let Some(path) = prompt.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            let _ = entity.update_in(cx, |_this, window, cx| {
                Preferences::show_import_confirmation(path, window, cx);
            });
        })
        .detach();
    }

    fn show_import_confirmation(path: PathBuf, window: &mut Window, cx: &mut App) {
        let mode = match backup::inspect_backup_file(&path) {
            Ok(mode) => mode,
            Err(error) => {
                log::warn!("invalid backup file: {}: {error:#}", path.display());
                toast::show(
                    Toast::error(i18n::t_args(
                        "commands:error",
                        &[
                            ("label", &i18n::t("commands:labels.importBackup")),
                            ("message", &error.to_string()),
                        ],
                    )),
                    window,
                    cx,
                );
                return;
            }
        };
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let password = TextInput::new(i18n::t("preferences:backup.import.password"), window, cx);
        let strategy = SelectState::new(
            vec![
                SelectOption::new("merge", i18n::t("preferences:backup.import.strategyMerge")),
                SelectOption::new(
                    "overwrite",
                    i18n::t("preferences:backup.import.strategyOverwrite"),
                ),
            ],
            Some("merge"),
            window,
            cx,
        );
        let import_settings = Rc::new(Cell::new(true));
        let password_for_content = password.clone();
        let strategy_for_content = strategy.clone();
        let settings_for_content = import_settings.clone();
        let answer = form_dialog(
            DialogSpec::new(i18n::t("preferences:backup.import.title"))
                .ok_text(i18n::t("preferences:backup.import.ok"))
                .cancel_text(i18n::t("common:actions.cancel")),
            move |_, _cx| {
                let settings_flag = settings_for_content.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(div().kp_text(TextSize::Sm).child(match mode {
                        BackupContainerMode::Encrypted => {
                            i18n::t("preferences:backup.import.typeEncrypted")
                        }
                        BackupContainerMode::Plain => {
                            i18n::t("preferences:backup.import.typePlain")
                        }
                    }))
                    .child(Input::new(&password_for_content))
                    .child(
                        Select::new(&strategy_for_content)
                            .width(rems(16.))
                            .accessibility_label(i18n::t("preferences:backup.import.strategy")),
                    )
                    .child(
                        Checkbox::new("backup-import-settings")
                            .label(i18n::t("preferences:backup.import.importSettings"))
                            .checked(settings_flag.get())
                            .on_change(move |checked, window, _| {
                                settings_flag.set(checked);
                                window.refresh();
                            }),
                    )
                    .into_any_element()
            },
            window,
            cx,
        );
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let (password, strategy) = cx
                    .update(|_, cx| {
                        (
                            password.value(cx).to_string(),
                            strategy
                                .selected_value(cx)
                                .unwrap_or_else(|| "merge".into()),
                        )
                    })
                    .unwrap_or_default();
                let strategy = if strategy == "overwrite" {
                    BackupImportStrategy::Overwrite
                } else {
                    BackupImportStrategy::Merge
                };
                let result = core
                    .import_history_backup(
                        backup::ImportHistoryBackupInput {
                            path: path.clone(),
                            password: (!password.is_empty()).then_some(password),
                            import_settings: import_settings.get(),
                        },
                        strategy,
                    )
                    .await;
                let message = match result {
                    Ok(result) => {
                        log::info!(
                            "history backup imported: {} items, {} skipped, restart_required={}",
                            result.imported_items,
                            result.skipped_items,
                            result.requires_restart
                        );
                        Toast::success(match result.strategy {
                            BackupImportStrategy::Merge => i18n::t_args(
                                "commands:messages.backupImported",
                                &[
                                    ("imported", &result.imported_items.to_string()),
                                    ("skipped", &result.skipped_items.to_string()),
                                ],
                            ),
                            BackupImportStrategy::Overwrite => {
                                i18n::t("commands:messages.backupOverwriteImported")
                            }
                        })
                    }
                    Err(error) => {
                        log::warn!("history backup import failed: {error:#}");
                        Toast::error(i18n::t_args(
                            "commands:error",
                            &[
                                ("label", &i18n::t("commands:labels.importBackup")),
                                ("message", &error.to_string()),
                            ],
                        ))
                    }
                };
                let _ = cx.update(|window, cx| toast::show(message, window, cx));
            })
            .detach();
    }

    fn open_group_manager(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let source: Arc<dyn ClipboardSource> = Arc::new(
            clipboard::source::core_source::CoreSource::new(core.clone()),
        );
        window
            .spawn(cx, async move |cx| {
                let Ok(groups) = source.groups().await else {
                    log::warn!("could not load groups for preferences");
                    return;
                };
                let _ = cx.update(|window, cx| {
                    group_dialogs::manage_groups(source, groups, |_, _| {}, window, cx);
                });
            })
            .detach();
    }

    fn open_source_apps(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_source_apps_for("source.excludedApps", window, cx);
    }

    fn open_source_apps_for(
        &self,
        setting_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let (title_key, settings_path, excluded) = match setting_id {
            "shortcuts.pauseApps" => (
                "preferences:schema.settings.shortcuts.pauseApps.title",
                "shortcuts.pauseAppIds",
                self.settings.shortcuts.pause_app_ids.clone(),
            ),
            "capture.mergeLinesApps" => (
                "preferences:schema.settings.capture.mergeLinesApps.title",
                "clipboard.capture.mergeLinesAppIds",
                self.settings.clipboard.capture.merge_lines_app_ids.clone(),
            ),
            _ => (
                "preferences:schema.settings.source.excludedApps.title",
                "clipboard.filters.excludedAppIds",
                self.settings.clipboard.filters.excluded_app_ids.clone(),
            ),
        };
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let apps = match core.list_all_apps().await {
                    Ok(apps) => apps,
                    Err(error) => {
                        log::warn!("could not load source apps: {error:#}");
                        return;
                    }
                };
                let _ = cx.update(|window, cx| {
                    open_source_apps_dialog(
                        apps,
                        excluded,
                        core,
                        entity,
                        title_key,
                        settings_path,
                        window,
                        cx,
                    );
                });
            })
            .detach();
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

    fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let tabs = schema::tabs(portable);
        let tokens = theme::semantic(cx);
        let component_tokens = theme::components(cx).preferences;
        let collapsed = self.sidebar_collapsed;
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
                .flex()
                .items_center()
                .gap(space(2.))
                .w_full()
                .h(rems(2.25))
                .px(space(2.5))
                .when(nested, |item| item.pl(space(2.5 + nested_indent)))
                .rounded(theme::radius::MD)
                .kp_text(TextSize::Sm)
                // 选中项是中性灰底（同剪贴板面板的当前项），悬停浅一档。
                .when(selected, |item| {
                    item.bg(component_tokens.nav_selected)
                        .text_color(tokens.text.primary)
                })
                .when(!selected, |item| {
                    item.text_color(tokens.text.secondary)
                        .hover(|style| style.bg(component_tokens.nav_hover))
                })
                .cursor_pointer()
                .child(icon.view(
                    rems(1.),
                    if selected {
                        tokens.text.primary
                    } else {
                        tokens.text.secondary
                    },
                ))
                // 收起时只留图标，名称放进提示。
                .when(collapsed && progress.is_none(), |item| {
                    item.kp_tooltip(title.clone())
                })
                .when(show_labels, |item| {
                    item.child(
                        div()
                            .whitespace_nowrap()
                            .opacity(label_opacity)
                            .child(title),
                    )
                })
        };
        let open_extension = self.open_extension(cx).map(|status| status.id);
        let mut nav = div().flex().flex_col().gap(space(0.5));
        let mut group = None;
        for tab in tabs {
            if group != Some(tab.group) && group.is_some() {
                nav = nav.child(div().h(px(1.)).my(space(1.)).bg(tokens.border.divider));
            }
            group = Some(tab.group);
            let id = tab.id;
            let extensions = id == TabId::Extensions;
            let pages = if extensions {
                extensions::installed_pages(cx)
            } else {
                Vec::new()
            };
            let submenu_open = self.extension_nav_open && !pages.is_empty();
            // 二级菜单收起时，打开的扩展页由「扩展」本身显示选中。
            let selected = id == self.tab && !(open_extension.is_some() && submenu_open);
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.extension_nav_open = !this.extension_nav_open;
                            cx.notify();
                        })),
                );
            }
            nav = nav.child(item);
            if !submenu_open {
                continue;
            }
            // 已安装的扩展各占一个二级项，点开是它自己的设置页。
            for extension in pages {
                let selected = open_extension.as_deref() == Some(extension.as_str());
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
        .on_click(cx.listener(|this, _, _, cx| {
            this.sidebar_collapsed = !this.sidebar_collapsed;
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
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .gap(space(2.))
            .px(space(1.))
            .child(img(ImageSource::Image(logo())).size(rems(2.5)).flex_none())
            .when(show_labels, |brand| {
                brand.child(
                    div()
                        .flex()
                        .flex_col()
                        .whitespace_nowrap()
                        .opacity(label_opacity)
                        .child(div().kp_text(TextSize::Base).child("KwikPaste"))
                        .child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.text.secondary)
                                .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                        ),
                )
            });

        div()
            .flex()
            .flex_col()
            .flex_none()
            .justify_between()
            .h_full()
            .w(rems(width))
            .overflow_hidden()
            .p(space(3.))
            .border_r_1()
            .border_color(tokens.border.divider)
            .bg(crate::platform::material::chrome_surface(cx))
            .child(
                div()
                    .id("preferences-sidebar-nav")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap(space(3.))
                    .child(brand)
                    .child(nav),
            )
            .child(div().flex().pt(space(2.)).child(toggle))
    }

    /// 跳转先退出搜索，展开目标所在的更多选项，等目标完成布局后滚动到真实设置行。
    fn navigate_to(
        &mut self,
        tab: TabId,
        setting_id: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening = self.tab != tab;
        if opening && self.tab == TabId::Sync {
            self.abandon_remote_code(cx);
        }
        self.tab = tab;
        self.extension_page = None;
        self.shortcut_detail = None;
        self.shortcut_conflict = None;
        self.stop_recording(cx);
        self.search.set_value("", window, cx);
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        if let Some(id) = setting_id {
            let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
            if schema::tabs(portable)
                .iter()
                .filter(|page| page.id == tab)
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings)
                .any(|setting| setting.id == id && setting.is_advanced(&self.settings))
            {
                self.advanced_expanded.insert(tab);
            }
            if id == "ocr.status" {
                self.extension_page = Some("ocr".to_owned());
            }
            if let Some(anchor) = self.setting_anchors.get(id).cloned() {
                // 页面和折叠内容需先完成布局，不能使用上一页或搜索结果的锚点位置。
                window.on_next_frame(move |window, cx| {
                    anchor.scroll_to(window, cx);
                    window.on_next_frame(|window, _| window.refresh());
                });
            }
        }
        if tab == TabId::Data {
            self.refresh_storage_overview(cx);
        }
        if tab == TabId::Extensions {
            self.extension_nav_open = true;
        }
        if tab == TabId::Extensions && opening {
            self.refresh_extensions(window, cx);
            self.refresh_image_text(cx);
        }
        cx.notify();
    }

    /// 打开侧栏二级菜单里一个扩展自己的页面。
    fn open_extension_page(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_to(TabId::Extensions, None, window, cx);
        self.extension_page = Some(id);
    }

    /// 父开关关闭的子项仍收起；搜索不受页面或更多选项折叠的限制。
    fn setting_visible(&self, setting: &Setting, cx: &App) -> bool {
        if setting.id == "ocr.status"
            && (!extensions::ocr_installed(cx) || !self.image_text_row_visible())
        {
            return false;
        }
        if setting.id.starts_with("shortcuts.screenshot") && !extensions::screenshot_enabled(cx) {
            return false;
        }
        search_setting_matches(setting, &self.settings, &self.search.value(cx))
    }

    fn render_setting(
        &self,
        setting: &Setting,
        first: bool,
        hide_title: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if setting.id == "ocr.status" {
            return self.render_image_text_status(first, cx);
        }
        if matches!(setting.control, Control::ShortcutEntry) {
            return self.render_shortcut_entry(setting, first, cx);
        }
        let title = text::setting_title(setting);
        if setting.id == "localData.dataDirectory" {
            let tokens = theme::semantic(cx);
            let location = self.storage_location.as_ref();
            let description = match location {
                _ if self.storage_migrating => {
                    i18n::t("preferences:storageLocation.migrating").to_string()
                }
                Some(location) if location.is_custom => format!(
                    "{} · {}",
                    i18n::t("preferences:storageLocation.custom"),
                    location.current_path
                ),
                Some(location) => location.current_path.clone(),
                None => text::setting_description(setting).to_string(),
            };
            let warning = location
                .and_then(|location| location.unavailable_custom_path.as_deref())
                .map(|path| {
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.status.warning.solid)
                        .child(i18n::t_args(
                            "preferences:storageLocation.unavailable",
                            &[("path", path)],
                        ))
                });
            return row_frame(first, tokens)
                .child(
                    row_label(title, description.into(), tokens)
                        .when_some(warning, |label, warning| label.child(warning)),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_end()
                        .child(self.render_storage_actions(cx)),
                )
                .into_any_element();
        }
        let mut description = text::setting_description(setting);
        if matches!(
            setting.control,
            Control::Permission(PermissionKind::RunAsAdministrator)
        ) {
            let status = if crate::platform::autostart::running_as_admin() {
                "statusElevated"
            } else {
                "statusNormal"
            };
            description = format!(
                "{description} {}",
                i18n::t(&format!(
                    "preferences:schema.settings.permissions.runAsAdministrator.{status}"
                ))
            )
            .into();
        }
        if setting.id == "about.checkUpdates" {
            let version = format!("v{}", env!("CARGO_PKG_VERSION"));
            let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
            description = if portable {
                format!("{version} · {}", i18n::t("preferences:about.portable")).into()
            } else {
                version.into()
            };
        }
        let path = setting.path;
        let settings_json = values::to_json(&self.settings);
        let value = path.and_then(|path| values::get(&settings_json, path).cloned());
        let choice = path.and_then(|path| values::get_choice(&settings_json, path));
        let control = match setting.control {
            Control::Switch => {
                let configured = value
                    .as_ref()
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let checked = if setting.id == "control.autoStart" {
                    crate::platform::autostart::autostart_registered().unwrap_or(configured)
                } else {
                    configured
                };
                let id = setting.id;
                let entity = cx.entity().downgrade();
                Switch::new(id)
                    .accessibility_label(title.clone())
                    .checked(checked)
                    .on_change(move |checked, _, cx| {
                        if let Some(path) = path {
                            let _ = entity.update(cx, |this, cx| {
                                this.update(path, json!(checked), cx);
                            });
                        }
                    })
                    .into_any_element()
            }
            Control::Segmented(options) => choices::segmented(
                setting.id,
                title.clone(),
                text::options(setting),
                choice.as_deref(),
                setting.is_disabled(&self.settings),
                self.choice_handler(path, matches!(options, schema::Options::Numbers(_)), cx),
                cx,
            ),
            Control::Tiles(kind) => choices::tiles(
                kind,
                setting.id,
                title.clone(),
                choice.as_deref(),
                self.choice_handler(path, false, cx),
                cx,
            ),
            Control::Select(_) | Control::GroupSelect => {
                if let Some(state) = self.selects.get(setting.id) {
                    Select::new(state)
                        .when(matches!(setting.control, Control::GroupSelect), |select| {
                            select.placeholder(startup_group_label("missingGroup"))
                        })
                        .width(CONTROL_WIDTH)
                        .disabled(setting.is_disabled(&self.settings))
                        .accessibility_label(title.clone())
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            Control::Slider { .. } => {
                if let Some(state) = self.sliders.get(setting.id) {
                    div()
                        .flex()
                        .items_center()
                        .gap(space(3.))
                        .child(
                            Slider::new(state)
                                .width(CONTROL_WIDTH)
                                .disabled(setting.is_disabled(&self.settings))
                                .accessibility_label(title.clone()),
                        )
                        .child(
                            div()
                                .w(rems(3.))
                                .text_right()
                                .child(format!("{}%", state.value(cx))),
                        )
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            Control::Number { suffix, .. } => {
                if let Some(state) = self.number_inputs.get(setting.id) {
                    NumberInput::new(state)
                        .width(CONTROL_WIDTH)
                        .when_some(suffix, |input, suffix| {
                            input.suffix(text::number_suffix(suffix))
                        })
                        .disabled(setting.is_disabled(&self.settings))
                        .accessibility_label(title.clone())
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            Control::ShortcutRecorder => {
                let current = value
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let recording = self.recording == Some(setting.id);
                let id = setting.id;
                shortcut_recorder_button(id, current, &self.settings, recording, cx)
                    .accessibility_label(title.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin_recording(id, window, cx);
                    }))
                    .into_any_element()
            }
            Control::Permission(PermissionKind::RunAsAdministrator) => {
                let entity = cx.entity().downgrade();
                Switch::new("run-as-admin")
                    .accessibility_label(title.clone())
                    .checked(self.settings.general.run_as_admin)
                    .on_change(move |checked, window, cx| {
                        let _ = entity.update(cx, |this, cx| {
                            if checked {
                                this.confirm_run_as_admin(window, cx);
                            } else {
                                this.update("general.runAsAdmin", json!(false), cx);
                            }
                        });
                    })
                    .into_any_element()
            }
            #[cfg(target_os = "macos")]
            Control::Permission(
                kind @ (PermissionKind::Accessibility | PermissionKind::FullDiskAccess),
            ) => Button::new(
                format!("permission-{}", setting.id),
                i18n::t("common:actions.open"),
            )
            .accessibility_label(title.clone())
            .on_click(move |_, _, _| {
                let opened = if kind == PermissionKind::FullDiskAccess {
                    kwikpaste_os::mac::permissions::open_full_disk_access_settings()
                } else {
                    kwikpaste_os::mac::permissions::open_accessibility_settings()
                };
                if let Err(error) = opened {
                    log::warn!("macOS privacy settings could not be opened: {error}");
                }
            })
            .into_any_element(),
            Control::StorageOverview => self.render_storage_overview(window, cx),
            Control::CaptureKinds => self.render_capture_kinds(value, cx),
            Control::CaptureOrder => self.render_capture_order(cx),
            Control::Retention => self.render_retention(cx),
            Control::RetentionRules => self.render_retention_rules(cx),
            Control::CustomRules => self.render_custom_rules(cx),
            Control::AutoGroupRules => self.render_auto_group_rules(cx),
            Control::PanelShortcuts => self.render_panel_shortcuts(cx),
            Control::AppExclusion => self.render_app_exclusion(setting.id, value, cx),
            Control::Action { danger } => self.render_action(setting.id, danger, cx),
            _ => self.render_action(setting.id, false, cx),
        };
        let tokens = theme::semantic(cx);
        let full_width = setting.control.full_width();
        let row = row_frame(first, tokens)
            .when(full_width, |row| {
                row.flex_col().items_start().gap(space(3.))
            })
            .when(setting.parent.is_some(), |row| row.pl(space(5.)))
            .child(
                row_label(
                    if hide_title {
                        Default::default()
                    } else {
                        title
                    },
                    description,
                    tokens,
                )
                .when(full_width, |label| label.w_full()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .when(full_width, |wrapper| wrapper.w_full().justify_start())
                    .child(control),
            )
            .into_any_element();
        row_with_shortcut_feedback(row, setting, &self.settings, self.recording, cx)
    }

    fn render_page(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let portable = core_host::core(cx).is_some_and(|core| core.paths().is_portable());
        let tabs = schema::tabs(portable);
        let query = self.search.value(cx);
        let searching = !query.trim().is_empty();
        let tokens = theme::semantic(cx);
        let mut blocks: Vec<gpui::AnyElement> = Vec::new();
        let detail = self
            .shortcut_detail
            .filter(|_| self.tab == TabId::Shortcuts && !searching);
        if let Some(id) = detail {
            blocks.push(self.render_shortcut_detail(id, cx));
        }
        let extension = self.open_extension(cx).filter(|_| !searching);
        if let Some(status) = &extension {
            blocks.extend(self.render_extension_page(status, cx));
        }
        for tab in tabs
            .iter()
            .filter(|_| detail.is_none() && extension.is_none())
            .filter(|tab| page_in_scope(tab.id, self.tab, &query))
        {
            // 默认区只剩一个分组时，标题和页面标题重复，不显示。
            let default_sections = tab
                .sections
                .iter()
                .filter(|section| {
                    section
                        .settings
                        .iter()
                        .any(|setting| !setting.is_advanced(&self.settings))
                })
                .count();
            let expanded = self.advanced_expanded.contains(&tab.id);
            let has_advanced = tab
                .sections
                .iter()
                .flat_map(|section| &section.settings)
                .any(|setting| setting.is_advanced(&self.settings));
            for advanced in [false, true] {
                if advanced && (searching || !has_advanced) {
                    break;
                }
                if advanced {
                    blocks.push(
                        div()
                            .id("preferences-more-options")
                            .role(Role::Button)
                            .aria_label(i18n::t("preferences:controls.moreOptions"))
                            .aria_expanded(expanded)
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(space(2.))
                            .px(space(1.))
                            .py(space(2.))
                            .kp_text(TextSize::Sm)
                            .rounded(theme::radius::MD)
                            .cursor_pointer()
                            .hover(|style| style.bg(tokens.fill.subtle))
                            .focus_visible(|style| style.bg(tokens.fill.subtle))
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(rems(1.))
                                    .when(expanded, |icon| {
                                        icon.rotate(gpui::radians(std::f32::consts::PI))
                                    }),
                            )
                            .child(i18n::t("preferences:controls.moreOptions"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.advanced_expanded.remove(&this.tab) {
                                    this.advanced_expanded.insert(this.tab);
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                    if !expanded {
                        break;
                    }
                }
                for section in &tab.sections {
                    let visible: Vec<&Setting> = section
                        .settings
                        .iter()
                        .filter(|setting| self.setting_visible(setting, cx))
                        .filter(|setting| {
                            searching || setting.is_advanced(&self.settings) == advanced
                        })
                        .collect();
                    if visible.is_empty() {
                        continue;
                    }
                    if !searching {
                        if visible
                            .iter()
                            .any(|setting| matches!(setting.control, Control::StorageOverview))
                        {
                            blocks.push(
                                div()
                                    .id("preferences-overview-anchor")
                                    .anchor_scroll(
                                        self.setting_anchors.get("overview.dashboard").cloned(),
                                    )
                                    .child(self.render_storage_overview(window, cx))
                                    .into_any_element(),
                            );
                            continue;
                        }
                        if visible
                            .iter()
                            .any(|setting| matches!(setting.control, Control::LanSync))
                        {
                            blocks.push(
                                div()
                                    .id("preferences-sync-anchor")
                                    .anchor_scroll(
                                        self.setting_anchors.get("sync.lan.devices").cloned(),
                                    )
                                    .child(self.render_sync_page(cx))
                                    .into_any_element(),
                            );
                            continue;
                        }
                        if visible
                            .iter()
                            .any(|setting| matches!(setting.control, Control::PanelShortcuts))
                        {
                            blocks.push(
                                div()
                                    .id("preferences-panel-shortcuts-anchor")
                                    .anchor_scroll(
                                        self.setting_anchors.get("shortcuts.panel").cloned(),
                                    )
                                    .child(section_block(
                                        Some(text::section_title(section)),
                                        self.render_panel_reset_all(cx),
                                        vec![self.render_panel_shortcuts(cx)],
                                        tokens,
                                    ))
                                    .into_any_element(),
                            );
                            continue;
                        }
                        if tab.id == TabId::Extensions {
                            if section.id == "extensions" {
                                blocks.push(
                                    div()
                                        .id("preferences-extensions-anchor")
                                        .anchor_scroll(
                                            self.setting_anchors.get("extensions.manager").cloned(),
                                        )
                                        .child(self.render_extensions(cx))
                                        .into_any_element(),
                                );
                            }
                            continue;
                        }
                    }
                    let title = if searching {
                        Some(i18n::t_args(
                            "preferences:search.group",
                            &[
                                ("tab", &text::tab_title(tab.id)),
                                ("section", &text::section_title(section)),
                            ],
                        ))
                    } else {
                        let show_titles = if advanced {
                            tab.sections.len() > 1
                        } else {
                            default_sections > 1
                        };
                        show_titles.then(|| text::section_title(section))
                    };
                    // 分组只有一行、行标题又和分组标题一样时，行里不再重复标题，只留说明。
                    let hide_row_title = !searching
                        && visible.len() == 1
                        && title.as_ref() == Some(&text::setting_title(visible[0]));
                    let mut rows = Vec::with_capacity(visible.len());
                    for (index, setting) in visible.into_iter().enumerate() {
                        let row = if searching && search_navigation_only(setting.control) {
                            let id = setting.id;
                            let tab_id = tab.id;
                            setting_row(
                                index == 0,
                                text::setting_title(setting),
                                text::setting_description(setting),
                                Some(
                                    Button::new(
                                        format!("search-open-{id}"),
                                        i18n::t_args(
                                            "preferences:search.openTab",
                                            &[("tab", &text::tab_title(tab_id))],
                                        ),
                                    )
                                    .small()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.navigate_to(tab_id, Some(id), window, cx);
                                    }))
                                    .into_any_element(),
                                ),
                                tokens,
                            )
                        } else {
                            self.render_setting(setting, index == 0, hide_row_title, window, cx)
                        };
                        rows.push(
                            div()
                                .id(format!("preferences-row-{}", setting.id))
                                .anchor_scroll(self.setting_anchors.get(setting.id).cloned())
                                .child(row)
                                .into_any_element(),
                        );
                    }
                    blocks.push(section_block(title, None, rows, tokens));
                }
            }
        }
        if blocks.is_empty() {
            blocks.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space(3.))
                    .pt(space(16.))
                    .child(
                        div()
                            .flex()
                            .size(rems(3.))
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(tokens.fill.subtle)
                            .child(PrefIcon::Search.view(rems(1.5), tokens.text.muted)),
                    )
                    .child(
                        div()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.muted)
                            .child(i18n::t("preferences:search.empty")),
                    )
                    .into_any_element(),
            );
        }
        let content = ScrollArea::new("preferences-scroll", &self.scroll)
            .flex()
            .flex_col()
            .px(space(7.))
            .py(space(6.))
            .gap(space(7.))
            .children(blocks);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(crate::platform::material::shell_surface(
                cx,
                tokens.surface.panel,
            ))
            .child(kwikpaste_ui::TitleBar::new())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(rems(if kwikpaste_ui::DRAWS_TITLE_BAR {
                        3.
                    } else {
                        4.
                    }))
                    .px(space(7.))
                    .border_b_1()
                    .border_color(tokens.border.divider)
                    .child(
                        div()
                            .kp_text(TextSize::Lg)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(if searching {
                                i18n::t("preferences:search.title")
                            } else if let Some(status) = &extension {
                                extensions::name(&status.id)
                            } else {
                                text::tab_title(self.tab)
                            }),
                    )
                    .child(Input::search(&self.search).small().width(rems(16.))),
            )
            .child(div().flex_1().min_h_0().overflow_hidden().child(content))
    }
}

/// 导出弹框的两种产物：可完整恢复的 `.kwikpastebak` 备份包，或给人看的 Excel / Markdown。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Backup,
    Readable,
}

/// 备份包里放哪些记录：全部、只要收藏，或指定分组。
#[derive(Clone, Copy, PartialEq, Eq)]
enum BackupRange {
    All,
    Favorites,
    Groups,
}

/// 备份密码的最短长度，与 core 导出时的校验一致。
const BACKUP_PASSWORD_MIN_CHARS: usize = 8;

/// 「导出」弹框的内容：顶部分段切换导出类型，下面是对应的表单；可读导出沿用 [`ReadableExportDialog`]。
struct ExportDialog {
    kind: ExportKind,
    backup_mode: SelectState,
    password: TextInput,
    backup_range: BackupRange,
    backup_group_ids: Vec<String>,
    backup_include_ungrouped: bool,
    groups: Vec<kwikpaste_core::db::models::ClipboardGroup>,
    readable: gpui::Entity<ReadableExportDialog>,
    _subscriptions: Vec<Subscription>,
}

impl ExportDialog {
    fn new(
        kind: ExportKind,
        core: kwikpaste_core::Core,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let backup_mode = SelectState::new(
            vec![
                SelectOption::new(
                    "encrypted",
                    i18n::t("preferences:backup.export.modeEncrypted"),
                ),
                SelectOption::new("plain", i18n::t("preferences:backup.export.modePlain")),
            ],
            Some("encrypted"),
            window,
            cx,
        );
        let mode_subscription = backup_mode.on_change(cx, |_, _, cx| cx.notify());

        Self {
            kind,
            backup_mode,
            password: TextInput::new(i18n::t("preferences:backup.export.passwordMin"), window, cx),
            backup_range: BackupRange::All,
            backup_group_ids: Vec::new(),
            backup_include_ungrouped: false,
            groups: Vec::new(),
            readable: cx.new(|cx| ReadableExportDialog::new(core, window, cx)),
            _subscriptions: vec![mode_subscription],
        }
    }

    fn backup_encrypted(&self, cx: &App) -> bool {
        self.backup_mode
            .selected_value(cx)
            .is_none_or(|mode| mode != "plain")
    }

    fn backup_scope(&self) -> BackupScope {
        match self.backup_range {
            BackupRange::All => BackupScope::default(),
            BackupRange::Favorites => BackupScope {
                favorites_only: true,
                ..BackupScope::default()
            },
            BackupRange::Groups => BackupScope {
                favorites_only: false,
                group_ids: Some(self.backup_group_ids.clone()),
                include_ungrouped: self.backup_include_ungrouped,
            },
        }
    }

    /// 点导出前的校验：返回要提示的错误，`None` 表示可以导出。
    fn validation_error(&self, cx: &App) -> Option<gpui::SharedString> {
        match self.kind {
            ExportKind::Backup => {
                if self.backup_range == BackupRange::Groups
                    && self.backup_group_ids.is_empty()
                    && !self.backup_include_ungrouped
                {
                    return Some(i18n::t("preferences:readableExport.noGroups"));
                }
                if !self.backup_encrypted(cx) {
                    return None;
                }
                let length = self.password.value(cx).chars().count();
                if length == 0 {
                    Some(i18n::t("preferences:backup.export.passwordRequired"))
                } else if length < BACKUP_PASSWORD_MIN_CHARS {
                    Some(i18n::t("preferences:backup.export.passwordMin"))
                } else {
                    None
                }
            }
            ExportKind::Readable => {
                let readable = self.readable.read(cx);
                let valid = readable.preview.as_ref().is_some_and(|preview| {
                    preview.item_count > 0
                        && (!readable.include_sensitive || readable.sensitive_confirmed)
                });
                (!valid).then(|| i18n::t("preferences:readableExport.previewRequired"))
            }
        }
    }

    /// 备份范围：分段切换全部 / 仅收藏 / 指定分组，选指定分组时下面列出分组勾选框。
    fn render_backup_range(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let tokens = theme::semantic(cx);
        let entity = cx.entity().downgrade();
        let ranges = div()
            .flex()
            .flex_none()
            .gap(space(0.5))
            .p(space(0.5))
            .rounded(theme::radius::MD)
            .bg(tokens.fill.subtle)
            .children(
                [
                    (
                        BackupRange::All,
                        "backup-range-all",
                        "preferences:readableExport.allRecords",
                    ),
                    (
                        BackupRange::Favorites,
                        "backup-range-favorites",
                        "preferences:readableExport.favorites",
                    ),
                    (
                        BackupRange::Groups,
                        "backup-range-groups",
                        "preferences:readableExport.selectedGroups",
                    ),
                ]
                .map(|(range, id, key)| {
                    segment(id, i18n::t(key), self.backup_range == range, cx).on_click(cx.listener(
                        move |dialog, _, _, cx| {
                            if dialog.backup_range != range {
                                dialog.backup_range = range;
                                cx.notify();
                            }
                        },
                    ))
                }),
            );
        let groups = (self.backup_range == BackupRange::Groups).then(|| {
            let rows = self.groups.iter().map(|group| {
                let id = group.id.clone();
                let entity = entity.clone();
                Checkbox::new(format!("backup-group-{id}"))
                    .label(group.name.clone())
                    .checked(self.backup_group_ids.contains(&id))
                    .on_change(move |checked, _, cx| {
                        if let Some(entity) = entity.upgrade() {
                            entity.update(cx, |dialog, cx| {
                                dialog.backup_group_ids.retain(|value| value != &id);
                                if checked {
                                    dialog.backup_group_ids.push(id.clone());
                                }
                                cx.notify();
                            });
                        }
                    })
            });
            div().flex().flex_col().gap(space(1.)).children(rows).child(
                Checkbox::new("backup-ungrouped")
                    .label(i18n::t("preferences:readableExport.ungrouped"))
                    .checked(self.backup_include_ungrouped)
                    .on_change(move |checked, _, cx| {
                        if let Some(entity) = entity.upgrade() {
                            entity.update(cx, |dialog, cx| {
                                dialog.backup_include_ungrouped = checked;
                                cx.notify();
                            });
                        }
                    }),
            )
        });

        div()
            .flex()
            .flex_col()
            .gap(space(2.))
            .child(div().flex().child(ranges))
            .when_some(groups, |field, rows| {
                field.child(list_tile(tokens).px(space(3.)).py(space(2.5)).child(rows))
            })
            .into_any_element()
    }
}

impl Render for ExportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let kinds = div()
            .flex()
            .flex_none()
            .gap(space(0.5))
            .p(space(0.5))
            .rounded(theme::radius::MD)
            .bg(tokens.fill.subtle)
            .children([ExportKind::Backup, ExportKind::Readable].map(|kind| {
                let (id, label) = match kind {
                    ExportKind::Backup => (
                        "export-kind-backup",
                        i18n::t("preferences:backup.export.kindBackup"),
                    ),
                    ExportKind::Readable => (
                        "export-kind-readable",
                        i18n::t("preferences:backup.export.kindReadable"),
                    ),
                };
                segment(id, label, self.kind == kind, cx).on_click(cx.listener(
                    move |dialog, _, _, cx| {
                        if dialog.kind != kind {
                            dialog.kind = kind;
                            cx.notify();
                        }
                    },
                ))
            }));
        let hint = match (self.kind, self.backup_range) {
            (ExportKind::Backup, BackupRange::All) => {
                i18n::t("preferences:backup.export.kindBackupHint")
            }
            (ExportKind::Backup, _) => i18n::t("preferences:backup.export.partialHint"),
            (ExportKind::Readable, _) => i18n::t("preferences:readableExport.notBackup"),
        };
        let body = match self.kind {
            ExportKind::Backup => div()
                .flex()
                .flex_col()
                .gap(space(4.))
                .pb(space(1.))
                .child(form_field(
                    i18n::t("preferences:backup.export.scope"),
                    self.render_backup_range(cx),
                    tokens,
                ))
                .child(form_field(
                    i18n::t("preferences:backup.export.mode"),
                    div()
                        .flex()
                        .child(
                            Select::new(&self.backup_mode)
                                .width(CONTROL_WIDTH)
                                .accessibility_label(i18n::t("preferences:backup.export.mode")),
                        )
                        .into_any_element(),
                    tokens,
                ))
                .map(|form| {
                    if self.backup_encrypted(cx) {
                        form.child(form_field(
                            i18n::t("preferences:backup.export.password"),
                            div()
                                .flex()
                                .flex_col()
                                .gap(space(1.5))
                                .child(Input::new(&self.password))
                                .child(
                                    div()
                                        .kp_text(TextSize::Xs)
                                        .text_color(tokens.text.secondary)
                                        .child(i18n::t("preferences:backup.export.encryptedHint")),
                                )
                                .into_any_element(),
                            tokens,
                        ))
                    } else {
                        form.child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.status.warning.solid)
                                .child(i18n::t("preferences:backup.export.plainWarning")),
                        )
                    }
                })
                .into_any_element(),
            ExportKind::Readable => self.readable.clone().into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .gap(space(4.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(div().flex().child(kinds))
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.secondary)
                            .child(hint),
                    ),
            )
            .child(body)
    }
}

/// 按弹框里的选项导出备份包：先选保存位置，再交给 core 打包（加密时带密码）。
async fn export_backup_file(
    core: kwikpaste_core::Core,
    dialog: gpui::Entity<ExportDialog>,
    cx: &mut gpui::AsyncWindowContext,
) {
    let Ok((encrypted, password, scope)) = cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        (
            dialog.backup_encrypted(cx),
            dialog.password.value(cx).to_string(),
            dialog.backup_scope(),
        )
    }) else {
        return;
    };
    let name = if scope.favorites_only {
        "KwikPaste-favorites.kwikpastebak"
    } else {
        "KwikPaste-history.kwikpastebak"
    };
    let Ok(prompt) = cx.update(|_, cx| {
        let directory = core
            .preference_directory(PreferenceDirectory::Data)
            .unwrap_or_else(|_| std::env::temp_dir());
        clipboard::view::pin::prompt_for_new_path(&directory, name, cx)
    }) else {
        log::warn!("could not open backup save dialog");
        return;
    };
    let Some(path) = prompt.await else {
        return;
    };
    // 明文备份不能带密码（core 会拒绝），切到明文前输过的密码在这里丢掉。
    let options = backup::ExportHistoryBackupOptions {
        mode: if encrypted {
            BackupExportMode::Encrypted
        } else {
            BackupExportMode::Plain
        },
        password: encrypted.then_some(password),
        scope,
    };
    let message = match core.export_history_backup(path, options).await {
        Ok(result) => {
            log::info!("history backup exported: {}", result.path);
            Toast::success(i18n::t_args(
                "commands:messages.backupExported",
                &[
                    ("count", &result.item_count.to_string()),
                    ("size", &text::format_bytes(result.total_bytes)),
                ],
            ))
        }
        Err(error) => {
            log::warn!("history backup export failed: {error:#}");
            Toast::error(i18n::t_args(
                "commands:error",
                &[
                    ("label", &i18n::t("commands:labels.exportBackup")),
                    ("message", &error.to_string()),
                ],
            ))
        }
    };
    let _ = cx.update(|window, cx| toast::show(message, window, cx));
}

/// 按弹框里预览过的选项导出 Excel / Markdown：按分组拆分时选目录，否则选文件。
async fn export_readable_files(
    core: kwikpaste_core::Core,
    dialog: gpui::Entity<ExportDialog>,
    cx: &mut gpui::AsyncWindowContext,
) {
    let Ok((options, fingerprint)) = cx.update(|_, cx| {
        let readable = dialog.read(cx).readable.read(cx);
        (
            readable.export_options(cx),
            readable
                .preview
                .as_ref()
                .map(|preview| preview.fingerprint.clone()),
        )
    }) else {
        return;
    };
    let Some(fingerprint) = fingerprint else {
        log::warn!("readable export confirmed without a preview");
        return;
    };
    let path = if options.split_by_group {
        let Ok(prompt) = cx.update(|_, cx| {
            clipboard::view::pin::prompt_for_paths(
                gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                },
                cx,
            )
        }) else {
            log::warn!("could not open readable export directory dialog");
            return;
        };
        prompt.await.and_then(|paths| paths.into_iter().next())
    } else {
        let Ok(prompt) = cx.update(|_, cx| {
            let directory = core
                .preference_directory(PreferenceDirectory::Data)
                .unwrap_or_else(|_| std::env::temp_dir());
            let name = if options.format == ExportFormat::Markdown {
                "KwikPaste-readable.md"
            } else {
                "KwikPaste-readable.xlsx"
            };
            clipboard::view::pin::prompt_for_new_path(&directory, name, cx)
        }) else {
            log::warn!("could not open readable export save dialog");
            return;
        };
        prompt.await
    };
    let Some(path) = path else {
        return;
    };
    match core.export_readable_data(options, fingerprint, path).await {
        Ok(result) => log::info!("readable export written: {}", result.path),
        Err(error) => {
            log::warn!("readable export failed: {error:#}");
            let _ = cx.update(|window, cx| {
                toast::show(
                    Toast::error(i18n::t_args(
                        "commands:error",
                        &[
                            ("label", &i18n::t("commands:labels.exportReadableData")),
                            ("message", &error.to_string()),
                        ],
                    )),
                    window,
                    cx,
                )
            });
        }
    }
}

struct ReadableExportDialog {
    core: kwikpaste_core::Core,
    format: SelectState,
    _subscriptions: Vec<Subscription>,
    favorites_only: bool,
    include_sensitive: bool,
    sensitive_confirmed: bool,
    groups: Vec<kwikpaste_core::db::models::ClipboardGroup>,
    groups_ready: bool,
    group_ids: Option<Vec<String>>,
    include_ungrouped: bool,
    split_by_group: bool,
    preview: Option<ExportPreview>,
    preview_generation: u64,
    preview_failed: bool,
}

impl ReadableExportDialog {
    fn new(core: kwikpaste_core::Core, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let format = SelectState::new(
            vec![
                SelectOption::new("xlsx", i18n::t("preferences:readableExport.formatXlsx")),
                SelectOption::new(
                    "markdown",
                    i18n::t("preferences:readableExport.formatMarkdown"),
                ),
            ],
            Some("xlsx"),
            window,
            cx,
        );
        let format_subscription = format.on_change(cx, |this, _, cx| {
            this.invalidate_preview(cx);
        });
        Self {
            core,
            format,
            _subscriptions: vec![format_subscription],
            favorites_only: false,
            include_sensitive: false,
            sensitive_confirmed: false,
            groups: Vec::new(),
            groups_ready: false,
            group_ids: None,
            include_ungrouped: true,
            split_by_group: false,
            preview: None,
            preview_generation: 0,
            preview_failed: false,
        }
    }

    fn export_options(&self, cx: &App) -> ExportOptions {
        ExportOptions {
            format: if self
                .format
                .selected_value(cx)
                .is_some_and(|format| format == "markdown")
            {
                ExportFormat::Markdown
            } else {
                ExportFormat::Xlsx
            },
            favorites_only: self.favorites_only,
            group_ids: self.group_ids.clone(),
            include_ungrouped: self.include_ungrouped,
            split_by_group: self.split_by_group,
            include_sensitive: self.include_sensitive,
        }
    }

    fn invalidate_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview = None;
        self.preview_failed = false;
        cx.notify();
    }

    fn prepare_preview(&mut self, cx: &mut Context<Self>) {
        let options = self.export_options(cx);
        let core = self.core.clone();
        self.invalidate_preview(cx);
        let generation = self.preview_generation;
        cx.spawn(async move |this, cx| {
            let result = core.preview_readable_export(options).await;
            let _ = this.update(cx, |dialog, cx| {
                if dialog.preview_generation != generation {
                    return;
                }
                match result {
                    Ok(preview) => dialog.preview = Some(preview),
                    Err(error) => {
                        dialog.preview_failed = true;
                        log::warn!("readable export preview failed: {error:#}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ReadableExportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        let selected_groups = self.group_ids.clone();
        let group_rows = selected_groups.map(|selected| {
            let rows = self.groups.iter().map(|group| {
                let id = group.id.clone();
                let checked = selected.contains(&id);
                let entity = entity.clone();
                Checkbox::new(format!("readable-group-{id}"))
                    .label(group.name.clone())
                    .checked(checked)
                    .disabled(!self.groups_ready)
                    .on_change(move |checked, _, cx| {
                        if let Some(entity) = entity.upgrade() {
                            entity.update(cx, |dialog, cx| {
                                let ids = dialog.group_ids.get_or_insert_with(Vec::new);
                                if checked {
                                    if !ids.contains(&id) {
                                        ids.push(id.clone());
                                    }
                                } else {
                                    ids.retain(|value| value != &id);
                                }
                                dialog.invalidate_preview(cx);
                            });
                        }
                    })
            });
            div().flex().flex_col().gap(space(1.)).children(rows).child(
                Checkbox::new("readable-ungrouped")
                    .label(i18n::t("preferences:readableExport.ungrouped"))
                    .checked(self.include_ungrouped)
                    .on_change({
                        let entity = entity.clone();
                        move |checked, _, cx| {
                            if let Some(entity) = entity.upgrade() {
                                entity.update(cx, |dialog, cx| {
                                    dialog.include_ungrouped = checked;
                                    dialog.invalidate_preview(cx);
                                });
                            }
                        }
                    }),
            )
        });
        let tokens = theme::semantic(cx);
        let preview_summary = self.preview.as_ref().map(|preview| {
            let summary = i18n::t_args(
                "preferences:readableExport.summary",
                &[
                    ("groups", &preview.groups.len().to_string()),
                    ("items", &preview.item_count.to_string()),
                    ("files", &preview.file_count.to_string()),
                ],
            );
            div()
                .flex()
                .flex_col()
                .gap(space(1.))
                .p(space(3.))
                .rounded(theme::radius::MD)
                .bg(tokens.fill.faint)
                .kp_text(TextSize::Xs)
                .text_color(tokens.text.secondary)
                .child(
                    div()
                        .kp_text(TextSize::Sm)
                        .text_color(tokens.text.primary)
                        .child(summary),
                )
                .child(i18n::t_args(
                    "preferences:readableExport.excluded",
                    &[("count", &preview.excluded_sensitive.to_string())],
                ))
                .children(
                    preview
                        .groups
                        .iter()
                        .map(|group| format!("{} · {}", group.name, group.count)),
                )
                .when(preview.item_count == 0, |element| {
                    element.child(
                        div()
                            .text_color(tokens.status.warning.solid)
                            .child(i18n::t("preferences:readableExport.empty")),
                    )
                })
        });
        let selecting_groups = self.group_ids.is_some();
        let groups_mode = div()
            .flex()
            .flex_none()
            .gap(space(0.5))
            .p(space(0.5))
            .rounded(theme::radius::MD)
            .bg(tokens.fill.subtle)
            .children([false, true].map(|selected_mode| {
                let label = if selected_mode {
                    i18n::t("preferences:readableExport.selectedGroups")
                } else {
                    i18n::t("preferences:readableExport.allGroups")
                };
                segment(
                    if selected_mode {
                        "readable-groups-selected"
                    } else {
                        "readable-groups-all"
                    },
                    label,
                    selecting_groups == selected_mode,
                    cx,
                )
                .on_click(cx.listener(move |dialog, _, _, cx| {
                    if dialog.group_ids.is_some() != selected_mode {
                        dialog.group_ids = selected_mode.then(Vec::new);
                        dialog.invalidate_preview(cx);
                    }
                }))
            }));
        // 竖排的表单项：文件格式、分组范围、输出方式、内容范围，最后是预览按钮和预览结果。
        div()
            .flex()
            .flex_col()
            .gap(space(4.))
            .pb(space(1.))
            .child(form_field(
                i18n::t("preferences:readableExport.format"),
                div()
                    .flex()
                    .child(
                        Select::new(&self.format)
                            .width(CONTROL_WIDTH)
                            .accessibility_label(i18n::t("preferences:readableExport.format")),
                    )
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:readableExport.groups"),
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(div().flex().child(groups_mode))
                    .when_some(group_rows, |field, rows| {
                        field.child(list_tile(tokens).px(space(3.)).py(space(2.5)).child(rows))
                    })
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:readableExport.output"),
                Checkbox::new("readable-split")
                    .label(i18n::t("preferences:readableExport.split"))
                    .checked(self.split_by_group)
                    .on_change({
                        let entity = entity.clone();
                        move |checked, _, cx| {
                            if let Some(entity) = entity.upgrade() {
                                entity.update(cx, |dialog, cx| {
                                    dialog.split_by_group = checked;
                                    dialog.invalidate_preview(cx);
                                });
                            }
                        }
                    })
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:readableExport.range"),
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(
                        Checkbox::new("readable-favorites")
                            .label(i18n::t("preferences:readableExport.favorites"))
                            .checked(self.favorites_only)
                            .on_change({
                                let entity = entity.clone();
                                move |checked, _, cx| {
                                    if let Some(entity) = entity.upgrade() {
                                        entity.update(cx, |dialog, cx| {
                                            dialog.favorites_only = checked;
                                            dialog.invalidate_preview(cx);
                                        });
                                    }
                                }
                            }),
                    )
                    .child(
                        Checkbox::new("readable-sensitive")
                            .label(i18n::t("preferences:readableExport.includeSensitive"))
                            .checked(self.include_sensitive)
                            .on_change({
                                let entity = entity.clone();
                                move |checked, _, cx| {
                                    if let Some(entity) = entity.upgrade() {
                                        entity.update(cx, |dialog, cx| {
                                            dialog.include_sensitive = checked;
                                            dialog.sensitive_confirmed = false;
                                            dialog.invalidate_preview(cx);
                                        });
                                    }
                                }
                            }),
                    )
                    .when(self.include_sensitive, |element| {
                        let entity = entity.clone();
                        element.child(
                            Checkbox::new("readable-sensitive-confirm")
                                .label(i18n::t("preferences:readableExport.confirmSensitive"))
                                .checked(self.sensitive_confirmed)
                                .on_change(move |checked, _, cx| {
                                    if let Some(entity) = entity.upgrade() {
                                        entity.update(cx, |dialog, cx| {
                                            dialog.sensitive_confirmed = checked;
                                            cx.notify();
                                        });
                                    }
                                }),
                        )
                    })
                    .into_any_element(),
                tokens,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(
                        div().flex().child(
                            Button::new(
                                "readable-preview",
                                i18n::t("preferences:readableExport.preview"),
                            )
                            .on_click(cx.listener(
                                |dialog, _, _, cx| {
                                    dialog.prepare_preview(cx);
                                },
                            )),
                        ),
                    )
                    .when(self.preview_failed, |element| {
                        element.child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.status.warning.solid)
                                .child(i18n::t("preferences:readableExport.retryPreview")),
                        )
                    })
                    .when_some(preview_summary, |element, summary| element.child(summary)),
            )
    }
}

/// 分段切换里的一段（同预览窗的文本方式切换）：选中段在亮色里是浮起的白块，暗色里亮一档。
fn segment(
    id: impl Into<gpui::ElementId>,
    label: gpui::SharedString,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let tokens = theme::semantic(cx);
    let thumb = match theme::appearance(cx) {
        theme::Appearance::Light => tokens.surface.panel,
        theme::Appearance::Dark => tokens.fill.default,
    };

    div()
        .id(id)
        .role(Role::Tab)
        .aria_selected(selected)
        .flex()
        .items_center()
        .h(rems(1.5))
        .px(space(3.))
        .rounded(theme::radius::SM)
        .kp_text(TextSize::Sm)
        .cursor_pointer()
        .map(|segment| {
            if selected {
                segment
                    .bg(thumb)
                    .shadow(tokens.shadow.card.to_vec())
                    .text_color(tokens.text.primary)
            } else {
                segment
                    .text_color(tokens.text.secondary)
                    .hover(|style| style.text_color(tokens.text.primary))
            }
        })
        .child(label)
}

/// 每个应用一行（同一应用的多个安装版本已在 core 合并）。设置里存的 id 原样保留，可能是旧版本的
/// 路径；勾选状态与增删都按应用比较，见 [`app_ids`]。
struct SourceAppsDialog {
    apps: Vec<kwikpaste_core::ops::ClipboardAppView>,
    selected: Vec<String>,
    /// 应用 id 与显示在它下面的提示（自动分组：已被别的规则收走）。
    claimed: Vec<(String, gpui::SharedString)>,
    icons: gpui::Entity<KpImageCache>,
    search: TextInput,
    _search_subscription: Subscription,
}

/// 应用列表的搜索过滤：按名称或路径做不区分大小写的包含匹配，空查询全部命中。
pub(super) fn app_matches_query(app: &kwikpaste_core::ops::ClipboardAppView, query: &str) -> bool {
    let query = query.trim().to_lowercase();

    query.is_empty()
        || app.name.to_lowercase().contains(&query)
        || app.id.to_lowercase().contains(&query)
}

impl SourceAppsDialog {
    pub(super) fn new(
        apps: Vec<kwikpaste_core::ops::ClipboardAppView>,
        selected: Vec<String>,
        claimed: Vec<(String, gpui::SharedString)>,
        icons: gpui::Entity<KpImageCache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = TextInput::new(
            i18n::t("preferences:schema.settings.source.appTransfer.searchPlaceholder"),
            window,
            cx,
        );
        let search_subscription = search.on_change(cx, |_, _, cx| cx.notify());

        Self {
            apps,
            selected,
            claimed,
            icons,
            search,
            _search_subscription: search_subscription,
        }
    }

    fn set_selected(&mut self, id: &str, checked: bool, cx: &mut Context<Self>) {
        app_ids::set_app_listed(&mut self.selected, id, checked);
        cx.notify();
    }
}

/// 显示来源应用缓存图标；抽取失败时用固定尺寸的中性窗口图标占位。
impl SourceAppsDialog {
    fn cached_app_icon(
        &mut self,
        path: Option<&str>,
        tokens: &kwikpaste_ui::theme::SemanticTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let size = rems(1.25);
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            return div()
                .size(size)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Monitor)
                        .size(rems(1.1))
                        .color(tokens.text.muted),
                )
                .into_any_element();
        };
        let physical = (px_rems(20.).to_pixels(window.rem_size()).as_f32() * window.scale_factor())
            .ceil()
            .max(1.) as u32;
        let state = self.icons.update(cx, |icons, cx| {
            icons.request(
                ImageKey {
                    modified: None,
                    path: path_of(path),
                    width: physical,
                    height: physical,
                    resize: ResizeMode::Contain,
                },
                window,
                cx,
            )
        });
        match state {
            ImageState::Ready(image) => img(ImageSource::Render(image))
                .size(size)
                .flex_none()
                .into_any_element(),
            ImageState::Loading => div().size(size).flex_none().into_any_element(),
            ImageState::Failed => div()
                .size(size)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Monitor)
                        .size(rems(1.1))
                        .color(tokens.text.muted),
                )
                .into_any_element(),
        }
    }
}

/// 在不带缓存上下文的引导/概览行里显示来源应用图标。
pub(super) fn app_icon(
    _path: Option<&str>,
    tokens: &kwikpaste_ui::theme::SemanticTokens,
) -> gpui::AnyElement {
    div()
        .size(rems(1.25))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(IconName::Monitor)
                .size(rems(1.1))
                .color(tokens.text.muted),
        )
        .into_any_element()
}

/// 设置里的顺序在前（去重），缺的项按默认顺序补在末尾，弹框始终列出全部项。
fn normalized_order<T: Copy + PartialEq>(current: &[T], defaults: &[T]) -> Vec<T> {
    let mut order = Vec::new();
    for item in current.iter().chain(defaults) {
        if !order.contains(item) {
            order.push(*item);
        }
    }
    order
}

/// 排序弹框里的一项：图标和文案。
trait ChecklistItem: Copy + PartialEq + 'static {
    fn glyph(self) -> (IconName, SharedString);
}

impl ChecklistItem for ItemAction {
    fn glyph(self) -> (IconName, SharedString) {
        clipboard::view::quick_action_glyph(self)
    }
}

impl ChecklistItem for GroupBarEntry {
    fn glyph(self) -> (IconName, SharedString) {
        clipboard::view::group_bar_glyph(self)
    }
}

#[derive(Clone, Copy)]
struct ChecklistDrag<T> {
    item: T,
}

struct ChecklistPreview {
    icon: IconName,
    label: SharedString,
}

impl Render for ChecklistPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let (icon, label) = (self.icon, self.label.clone());
        div()
            .flex()
            .items_center()
            .gap(space(2.))
            .px(space(3.))
            .py(space(1.5))
            .rounded(theme::radius::SM)
            .border_1()
            .border_color(tokens.accent.solid)
            .bg(tokens.surface.raised)
            .kp_text(TextSize::Sm)
            .child(PrefIcon::Grip.view(rems(1.), tokens.text.faint))
            .child(Icon::new(icon).size(rems(1.)).color(tokens.text.secondary))
            .child(label)
    }
}

struct ChecklistDialog<T> {
    order: Vec<T>,
    enabled: Vec<T>,
}

impl<T: ChecklistItem> ChecklistDialog<T> {
    fn toggle(&mut self, action: T, checked: bool, cx: &mut Context<Self>) {
        if checked {
            if !self.enabled.contains(&action) {
                self.enabled.push(action);
            }
        } else {
            self.enabled.retain(|candidate| *candidate != action);
        }
        cx.notify();
    }

    fn move_to(&mut self, action: T, target: usize, cx: &mut Context<Self>) {
        if target >= self.order.len() {
            return;
        }
        let Some(index) = self.order.iter().position(|candidate| *candidate == action) else {
            return;
        };
        if index == target {
            return;
        }
        let action = self.order.remove(index);
        self.order.insert(target, action);
        cx.notify();
    }
}

impl<T: ChecklistItem> Render for ChecklistDialog<T> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let rows = self.order.iter().enumerate().map(|(index, action)| {
            let action = *action;
            let checked = self.enabled.contains(&action);
            let (icon, label) = action.glyph();
            let entity = cx.entity().downgrade();
            let checkbox_entity = entity.clone();
            let label_entity = entity.clone();
            sortable::row(format!("checklist-{index}"), tokens)
                .when(index > 0, |row| {
                    row.border_t_1().border_color(tokens.border.divider)
                })
                .on_drag(ChecklistDrag { item: action }, |dragged, _, _, cx| {
                    let (icon, label) = dragged.item.glyph();
                    cx.new(|_| ChecklistPreview { icon, label })
                })
                .drag_over::<ChecklistDrag<T>>(move |style, _, _, _| {
                    sortable::drop_target(style, tokens)
                })
                .on_drop(cx.listener(move |this, dragged: &ChecklistDrag<T>, _, cx| {
                    this.move_to(dragged.item, index, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .cursor_grab()
                        .child(PrefIcon::Grip.view(rems(1.), tokens.text.faint)),
                )
                .child(
                    Checkbox::new(format!("checklist-check-{index}"))
                        .checked(checked)
                        .accessibility_label(label.clone())
                        .on_change(move |checked, _, cx| {
                            if let Some(entity) = checkbox_entity.upgrade() {
                                entity.update(cx, |dialog, cx| dialog.toggle(action, checked, cx));
                            }
                        }),
                )
                .child(Icon::new(icon).size(rems(1.)).color(tokens.text.secondary))
                .child(
                    div()
                        .id(format!("checklist-label-{index}"))
                        .flex_1()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            if let Some(entity) = label_entity.upgrade() {
                                entity.update(cx, |dialog, cx| {
                                    let checked = !dialog.enabled.contains(&action);
                                    dialog.toggle(action, checked, cx);
                                });
                            }
                        })
                        .child(label),
                )
                .into_any_element()
        });
        div()
            .id("checklist")
            .max_h(rems(28.))
            .overflow_y_scroll()
            .child(list_tile(tokens).children(rows))
    }
}

impl Render for SourceAppsDialog {
    /// 浅灰列表块里每行一个应用：勾选框、应用图标和应用名，下面一行灰色小字是路径（同引导的忽略应用）。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let search = self.search.clone();
        let query = search.value(cx);
        let apps: Vec<_> = self
            .apps
            .iter()
            .filter(|app| app_matches_query(app, &query))
            .cloned()
            .collect();
        let selected = self.selected.clone();
        let rows = apps.iter().enumerate().map(|(index, app)| {
            let id = app.id.clone();
            let checked = app_ids::contains_app(&selected, &id);
            let name = if app.name.is_empty() {
                id.clone()
            } else {
                app.name.clone()
            };
            let path = (!app.name.is_empty()).then(|| id.clone());
            let claimed = self
                .claimed
                .iter()
                .find(|(claimed, _)| app_ids::same_app(claimed, &id))
                .map(|(_, hint)| hint.clone());
            let entity = cx.entity().downgrade();
            div()
                .flex()
                .flex_col()
                .gap(space(0.5))
                .px(space(3.))
                .py(space(2.))
                .when(index > 0, |row| {
                    row.border_t_1().border_color(tokens.border.divider)
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space(2.))
                        .child(
                            Checkbox::new(format!("excluded-app-{id}"))
                                .accessibility_label(name.clone())
                                .checked(checked)
                                .on_change({
                                    let entity = entity.clone();
                                    let id = id.clone();
                                    move |checked, _, cx| {
                                        if let Some(entity) = entity.upgrade() {
                                            entity.update(cx, |this, cx| {
                                                this.set_selected(&id, checked, cx)
                                            });
                                        }
                                    }
                                }),
                        )
                        .child(
                            div()
                                .id(format!("excluded-app-label-{index}"))
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(space(2.))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    if let Some(entity) = entity.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            this.set_selected(&id, !checked, cx)
                                        });
                                    }
                                })
                                .child(self.cached_app_icon(
                                    app.icon_path.as_deref(),
                                    tokens,
                                    window,
                                    cx,
                                ))
                                .child(div().min_w_0().truncate().child(name)),
                        ),
                )
                .children(path.map(|path| {
                    div()
                        .pl(space(13.))
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.muted)
                        .truncate()
                        .child(path)
                }))
                .children(claimed.map(|hint| {
                    div()
                        .pl(space(13.))
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.status.warning.solid)
                        .child(hint)
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(space(2.))
            .child(Input::new(&search))
            .child(
                div()
                    .id("excluded-apps-list")
                    .max_h(rems(24.))
                    .overflow_y_scroll()
                    .child(list_tile(tokens).children(rows)),
            )
    }
}

/// 应用列表弹框页脚的「添加应用」：选一个应用文件加进列表，已列出的同一应用不重复加。
fn add_app_button(
    adder: WeakEntity<SourceAppsDialog>,
    core: kwikpaste_core::Core,
) -> gpui::AnyElement {
    Button::new(
        "source-app-add",
        i18n::t("preferences:schema.settings.source.appTransfer.addApp"),
    )
    .with_icon(IconName::Plus)
    .ghost()
    .on_click(move |_, window, cx| {
        let window_handle = window.window_handle();
        let prompt = clipboard::view::pin::prompt_for_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            cx,
        );
        let adder = adder.clone();
        let core = core.clone();
        cx.spawn(async move |cx| {
            let Some(path) = prompt.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            match core.add_app_from_path(path).await {
                Ok(app) => {
                    let _ = adder.update(cx, |dialog, cx| {
                        if !dialog
                            .apps
                            .iter()
                            .any(|known| app_ids::same_app(&known.id, &app.id))
                        {
                            dialog.apps.push(app);
                        }
                        cx.notify();
                    });
                }
                Err(error) => {
                    log::warn!("could not add source app: {error:#}");
                    let _ = window_handle.update(cx, |_, window, cx| {
                        toast::show(
                            Toast::error(i18n::t(
                                "preferences:schema.settings.source.appTransfer.notAnApp",
                            )),
                            window,
                            cx,
                        );
                    });
                }
            }
        })
        .detach();
    })
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn open_source_apps_dialog(
    apps: Vec<kwikpaste_core::ops::ClipboardAppView>,
    excluded: Vec<String>,
    core: kwikpaste_core::Core,
    parent: WeakEntity<Preferences>,
    title_key: &'static str,
    settings_path: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let icons = cx.new(|_| KpImageCache::with_capacity(128));
    let dialog = cx.new(|cx| {
        cx.observe(&icons, |_, _, cx| cx.notify()).detach();
        SourceAppsDialog::new(apps, excluded, Vec::new(), icons, window, cx)
    });
    let content = dialog.clone();
    let adder = dialog.downgrade();
    let answer = form_dialog(
        DialogSpec::new(i18n::t(title_key))
            .ok_text(i18n::t("common:actions.save"))
            .cancel_text(i18n::t("common:actions.cancel"))
            .footer_extra(move |_, _| add_app_button(adder.clone(), core.clone())),
        move |_, _| content.clone().into_any_element(),
        window,
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            if !answer.await.unwrap_or(false) {
                return;
            }
            let selected = cx
                .update(|_, cx| dialog.read(cx).selected.clone())
                .unwrap_or_default();
            let _ = parent.update(cx, |preferences, cx| {
                preferences.update(settings_path, json!(selected), cx);
            });
        })
        .detach();
}

#[derive(Clone, Copy)]
struct CaptureOrderDrag {
    kind: CaptureKind,
}

impl Render for CaptureOrderDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        div()
            .flex()
            .items_center()
            .gap(space(2.))
            .px(space(3.))
            .py(space(1.5))
            .rounded(theme::radius::SM)
            .border_1()
            .border_color(tokens.accent.solid)
            .bg(tokens.surface.raised)
            .kp_text(TextSize::Sm)
            .child(PrefIcon::Grip.view(rems(1.), tokens.text.faint))
            .child(capture_kind_icon(self.kind).view(rems(1.), tokens.accent.solid))
            .child(capture_kind_label(self.kind))
    }
}

/// 移动而不是交换两项，保证被跨过的格式保持原来的相对顺序。
fn reorder_capture_kinds(order: &mut Vec<CaptureKind>, kind: CaptureKind, target: usize) -> bool {
    let Some(index) = order.iter().position(|candidate| *candidate == kind) else {
        return false;
    };
    if target >= order.len() || index == target {
        return false;
    }
    let kind = order.remove(index);
    order.insert(target, kind);
    true
}

struct RetentionRuleEditor {
    categories: Vec<ContentCategory>,
    min_size: NumberInputState,
    sensitive_only: bool,
    unused_only: bool,
    keep_value: NumberInputState,
    keep_unit: SelectState,
    _min_size_subscription: Subscription,
}

impl RetentionRuleEditor {
    fn new(rule: &RetentionRule, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let keep_value = NumberInputState::new(
            u64::from(rule.keep.value),
            0,
            u64::from(u32::MAX),
            window,
            cx,
        );
        let keep_unit = SelectState::new(
            retention_unit_options(),
            Some(retention_unit_key(rule.keep.unit)),
            window,
            cx,
        );
        let min_size = NumberInputState::new(
            u64::from(rule.min_size_kb),
            0,
            u64::from(u32::MAX),
            window,
            cx,
        );
        let min_size_subscription = min_size.on_commit(window, cx, |_, _, _, cx| cx.notify());
        Self {
            categories: rule.categories.clone(),
            min_size,
            sensitive_only: rule.sensitive_only,
            unused_only: rule.unused_only,
            keep_value,
            keep_unit,
            _min_size_subscription: min_size_subscription,
        }
    }

    fn to_rule(&self, base: &RetentionRule, cx: &App) -> RetentionRule {
        let mut rule = base.clone();
        rule.categories = self.categories.clone();
        rule.min_size_kb = self.min_size.clamped(cx) as u32;
        rule.sensitive_only = self.sensitive_only;
        rule.unused_only = self.unused_only;
        rule.keep.value = self.keep_value.clamped(cx) as u32;
        rule.keep.unit = self
            .keep_unit
            .selected_value(cx)
            .map(|value| retention_unit_from_key(value.as_ref()))
            .unwrap_or(RetentionUnit::Forever);
        rule
    }
}

impl Render for RetentionRuleEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let entity = cx.entity().downgrade();
        let keep_forever = self
            .keep_unit
            .selected_value(cx)
            .is_some_and(|value| value.as_ref() == "forever");
        let min_size_kb = self.min_size.clamped(cx);
        let files_no_size = min_size_kb > 0 && self.categories.contains(&ContentCategory::Files);
        let categories = ContentCategory::ALL.into_iter().map(|category| {
            let checked = self.categories.contains(&category);
            let entity = entity.clone();
            Checkbox::new(format!("retention-category-{category:?}"))
                .label(category_label(category))
                .checked(checked)
                .on_change(move |checked, _, cx| {
                    if let Some(entity) = entity.upgrade() {
                        entity.update(cx, |editor, cx| {
                            if checked {
                                if !editor.categories.contains(&category) {
                                    editor.categories.push(category);
                                }
                            } else {
                                editor.categories.retain(|item| *item != category);
                            }
                            cx.notify();
                        });
                    }
                })
        });
        let condition_entity = cx.entity().downgrade();
        let sensitive = Checkbox::new("retention-sensitive")
            .label(i18n::t("preferences:retentionRules.form.sensitiveOnly"))
            .checked(self.sensitive_only)
            .on_change(move |checked, _, cx| {
                if let Some(entity) = condition_entity.upgrade() {
                    entity.update(cx, |editor, cx| {
                        editor.sensitive_only = checked;
                        cx.notify();
                    });
                }
            });
        let unused_entity = cx.entity().downgrade();
        let unused = Checkbox::new("retention-unused")
            .label(i18n::t("preferences:retentionRules.form.unusedOnly"))
            .checked(self.unused_only)
            .on_change(move |checked, _, cx| {
                if let Some(entity) = unused_entity.upgrade() {
                    entity.update(cx, |editor, cx| {
                        editor.unused_only = checked;
                        cx.notify();
                    });
                }
            });
        // 竖排的表单项（同新增分组弹框）：标题在上、控件在下，项与项之间 16 px。
        div()
            .flex()
            .flex_col()
            .gap(space(4.))
            .pb(space(1.))
            .child(form_field(
                i18n::t("preferences:retentionRules.form.categories"),
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_2()
                    .children(categories)
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:retentionRules.form.minSize"),
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space(2.))
                            .child(
                                NumberInput::new(&self.min_size)
                                    .width(CONTROL_WIDTH)
                                    .suffix("KB"),
                            )
                            .when(min_size_kb == 0, |row| {
                                row.child(
                                    div()
                                        .kp_text(TextSize::Xs)
                                        .text_color(tokens.text.muted)
                                        .child(i18n::t(
                                            "preferences:retentionRules.form.minSizePlaceholder",
                                        )),
                                )
                            }),
                    )
                    .when(files_no_size, |field| {
                        field.child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.text.muted)
                                .child(i18n::t("preferences:retentionRules.form.filesNoSize")),
                        )
                    })
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:retentionRules.form.conditions"),
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(sensitive)
                    .child(unused)
                    .into_any_element(),
                tokens,
            ))
            .child(form_field(
                i18n::t("preferences:retentionRules.form.keep"),
                div()
                    .flex()
                    .flex_col()
                    .gap(space(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space(2.))
                            .when(!keep_forever, |row| {
                                row.child(NumberInput::new(&self.keep_value).width(rems(6.)))
                            })
                            .child(Select::new(&self.keep_unit).width(rems(8.))),
                    )
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.muted)
                            .child(i18n::t("preferences:retentionRules.form.keepHint")),
                    )
                    .into_any_element(),
                tokens,
            ))
    }
}

/// 弹框里竖排的一个表单项：正文字号的灰色标题，下面是控件。
fn form_field(
    label: gpui::SharedString,
    control: gpui::AnyElement,
    tokens: &SemanticTokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(space(2.))
        .child(
            div()
                .kp_text(TextSize::Sm)
                .text_color(tokens.text.secondary)
                .child(label),
        )
        .child(control)
}

fn capture_kind_label(kind: CaptureKind) -> gpui::SharedString {
    let key = match kind {
        CaptureKind::Text => "text",
        CaptureKind::Html => "html",
        CaptureKind::Rtf => "rtf",
        CaptureKind::Image => "image",
        CaptureKind::Files => "files",
    };
    i18n::t(&format!("preferences:schema.captureKinds.{key}"))
}

fn capture_kind_icon(kind: CaptureKind) -> PrefIcon {
    match kind {
        CaptureKind::Text => PrefIcon::ClipboardType,
        CaptureKind::Html => PrefIcon::FileCode,
        CaptureKind::Rtf => PrefIcon::FileType,
        CaptureKind::Image => PrefIcon::FileImage,
        CaptureKind::Files => PrefIcon::Files,
    }
}

fn retention_label(value: u32, unit: RetentionUnit) -> gpui::SharedString {
    if matches!(unit, RetentionUnit::Forever) || value == 0 {
        return i18n::t("preferences:retentionRules.summary.keepForever");
    }
    let key = match unit {
        RetentionUnit::Minutes => "minutes",
        RetentionUnit::Hours => "hours",
        RetentionUnit::Days => "days",
        RetentionUnit::Weeks => "weeks",
        RetentionUnit::Months => "months",
        RetentionUnit::Forever => "forever",
    };
    i18n::t_args(
        &format!("preferences:retentionRules.durations.{key}"),
        &[("count", &value.to_string())],
    )
}

fn retention_unit_key(unit: RetentionUnit) -> &'static str {
    match unit {
        RetentionUnit::Minutes => "minutes",
        RetentionUnit::Hours => "hours",
        RetentionUnit::Days => "days",
        RetentionUnit::Weeks => "weeks",
        RetentionUnit::Months => "months",
        RetentionUnit::Forever => "forever",
    }
}

fn retention_unit_options() -> Vec<SelectOption> {
    ["minutes", "hours", "days", "weeks", "months", "forever"]
        .into_iter()
        .map(|key| {
            SelectOption::new(
                key,
                i18n::t(&format!("preferences:schema.retentionUnits.{key}")),
            )
        })
        .collect()
}

/// 下拉设置的候选项（值、当前语言的文字）。
pub(super) fn select_options(setting: &Setting) -> Vec<SelectOption> {
    text::options(setting)
        .into_iter()
        .map(|(value, label)| SelectOption::new(value, label))
        .collect()
}

fn startup_group_label(value: &str) -> gpui::SharedString {
    i18n::t(&format!(
        "preferences:schema.settings.window.selectGroupOnOpen.options.{value}"
    ))
}

fn retention_unit_from_key(key: &str) -> RetentionUnit {
    match key {
        "minutes" => RetentionUnit::Minutes,
        "hours" => RetentionUnit::Hours,
        "days" => RetentionUnit::Days,
        "weeks" => RetentionUnit::Weeks,
        "months" => RetentionUnit::Months,
        _ => RetentionUnit::Forever,
    }
}

fn retention_rule_summary(rule: &RetentionRule) -> gpui::SharedString {
    let mut parts = Vec::new();
    if rule.categories.is_empty() {
        parts.push(i18n::t("preferences:retentionRules.summary.all").to_string());
    } else {
        parts.push(
            rule.categories
                .iter()
                .map(|category| category_label(*category).to_string())
                .collect::<Vec<_>>()
                .join("、"),
        );
    }
    if rule.min_size_kb > 0 {
        parts.push(
            i18n::t_args(
                "preferences:retentionRules.summary.larger",
                &[("size", &format!("{} KB", rule.min_size_kb))],
            )
            .to_string(),
        );
    }
    if rule.sensitive_only {
        parts.push(i18n::t("preferences:retentionRules.summary.sensitive").to_string());
    }
    if rule.unused_only {
        parts.push(i18n::t("preferences:retentionRules.summary.unused").to_string());
    }
    parts.join(" · ").into()
}

/// 设置行里的列表块（采集顺序、清理规则）：嵌在分组卡片里，只有细边框和小圆角、沿用卡片的底色
/// （铺不透明的面板色在系统材质上会比卡片更深），行间细分隔线由调用方画。
fn list_tile(tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .rounded(theme::radius::LG)
        .border_1()
        .border_color(tokens.border.subtle)
}

/// 规则列表还空着时的占位：虚线框里一句灰字，不像一个待填的输入框。
pub(super) fn empty_tile(text: gpui::SharedString, tokens: &SemanticTokens) -> gpui::AnyElement {
    div()
        .w_full()
        .px(space(3.))
        .py(space(3.))
        .rounded(theme::radius::LG)
        .border_1()
        .border_dashed()
        .border_color(tokens.border_disabled)
        .kp_text(TextSize::Xs)
        .text_color(tokens.text.muted)
        .child(text)
        .into_any_element()
}

/// 设置分组的卡片：很淡的填充底、细边框、小圆角，行与行之间的分隔线留在卡片内。
fn section_card(tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .px(space(3.))
        .rounded(theme::radius::LG)
        .bg(tokens.fill.faint)
        .border_1()
        .border_color(tokens.border.subtle)
}

/// 设置行右侧下拉框、数字框、文本框的统一宽度，右边缘和左边缘都对齐。
const CONTROL_WIDTH: Rems = Rems(12.);

/// 设置行的外框：左右内边距、最小高度一致，行与行之间一条细分隔线（分组第一行上方不画）。
pub(super) fn row_frame(first: bool, tokens: &SemanticTokens) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(space(4.))
        .px(space(1.))
        .py(space(2.5))
        .min_h(rems(3.5))
        .when(!first, |row| {
            row.border_t_1().border_color(tokens.border.divider)
        })
}

/// 设置行左侧的标题和说明。
pub(super) fn row_label(
    title: gpui::SharedString,
    description: gpui::SharedString,
    tokens: &SemanticTokens,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(space(0.5))
        .flex_1()
        .min_w_0()
        .when(!title.is_empty(), |label| {
            label.child(div().kp_text(TextSize::Sm).child(title))
        })
        .when(!description.is_empty(), |label| {
            label.child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.muted)
                    .child(description),
            )
        })
}

/// 在完整设置行下面展示同一条错误提示；引导窗的可滚动设置列表也复用它。
pub(super) fn row_with_shortcut_feedback(
    row: gpui::AnyElement,
    setting: &Setting,
    settings: &Settings,
    recording: Option<&'static str>,
    cx: &App,
) -> gpui::AnyElement {
    let Some(problem) = shortcut_setting_problem(setting.id, settings, recording, cx) else {
        return row;
    };
    let tokens = theme::semantic(cx);
    div()
        .flex()
        .flex_col()
        .w_full()
        .child(row)
        .child(
            div()
                .kp_text(TextSize::Xs)
                .text_color(tokens.status.danger.solid)
                .px(space(1.))
                .pb(space(2.5))
                .when(setting.parent.is_some(), |note| note.pl(space(5.)))
                .child(problem),
        )
        .into_any_element()
}

/// 一整行设置：标题、说明和右侧控件。
fn setting_row(
    first: bool,
    title: gpui::SharedString,
    description: gpui::SharedString,
    control: Option<gpui::AnyElement>,
    tokens: &SemanticTokens,
) -> gpui::AnyElement {
    row_frame(first, tokens)
        .child(row_label(title, description, tokens))
        .children(control.map(|control| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space(2.))
                .child(control)
        }))
        .into_any_element()
}

/// 分组里的一句说明（空状态、提示、出错）：没有控件，字号与说明一致。
fn note_row(
    first: bool,
    text: gpui::SharedString,
    color: Hsla,
    tokens: &SemanticTokens,
) -> gpui::AnyElement {
    row_frame(first, tokens)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .kp_text(TextSize::Sm)
                .text_color(color)
                .child(text),
        )
        .into_any_element()
}

/// 一个设置分组：小号灰字标题（可带右侧的操作按钮），下面是装在分组卡片里的设置行。
fn section_block(
    title: Option<gpui::SharedString>,
    action: Option<gpui::AnyElement>,
    rows: Vec<gpui::AnyElement>,
    tokens: &SemanticTokens,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(space(1.))
        .when_some(title, |section, title| {
            section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space(2.))
                    .min_h(rems(1.5))
                    .px(space(1.))
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(tokens.text.secondary)
                            .child(title),
                    )
                    .children(action),
            )
        })
        .child(section_card(tokens).children(rows))
        .into_any_element()
}

fn category_label(category: ContentCategory) -> gpui::SharedString {
    let key = match category {
        ContentCategory::Text => "text",
        ContentCategory::Html => "html",
        ContentCategory::Rtf => "rtf",
        ContentCategory::Url => "url",
        ContentCategory::Email => "email",
        ContentCategory::Color => "color",
        ContentCategory::Path => "path",
        ContentCategory::Image => "image",
        ContentCategory::Files => "files",
    };
    i18n::t(&format!("preferences:overview.categories.names.{key}"))
}

fn format_socket_address(address: &str, port: u16) -> String {
    if address.starts_with('[') || !address.contains(':') {
        format!("{address}:{port}")
    } else {
        format!("[{address}]:{port}")
    }
}

fn platform_label(platform: kwikpaste_core::db::models::Platform) -> &'static str {
    match platform {
        kwikpaste_core::db::models::Platform::Windows => "Windows",
        kwikpaste_core::db::models::Platform::Macos => "macOS",
    }
}

impl Render for Preferences {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.relabel_options(window, cx);
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // 下拉框、弹框自己处理的 Esc 不会传到这里；录制快捷键时 Esc 只取消录制，
                // 快捷键二级页里 Esc 先关掉冲突提示，再回到列表。
                if this.recording_panel.is_some() {
                    this.capture_panel_shortcut(event, window, cx);
                    return;
                }
                if this.recording.is_none()
                    && event.keystroke.key.eq_ignore_ascii_case("escape")
                    && !event.keystroke.modifiers.modified()
                {
                    if this.shortcut_conflict.take().is_some() {
                        cx.notify();
                    } else if this.shortcut_detail.is_some() {
                        this.close_shortcut_detail(cx);
                    } else {
                        this.commit_focused_input(window, cx);
                        // 提交事件要在窗口还在时送达，关窗排在它后面。
                        cx.defer_in(window, |_, window, _| window.remove_window());
                    }
                    return;
                }
                this.capture_shortcut(event, window, cx);
            }))
            .flex()
            .overflow_hidden()
            .when(
                !crate::platform::material::current(cx).is_translucent(),
                |root| root.bg(theme::semantic(cx).surface.window),
            )
            .text_color(theme::semantic(cx).text.primary)
            .child(self.render_sidebar(window, cx))
            .child(self.render_page(window, cx))
    }
}

pub(crate) fn shortcut_conflicts(left: &str, right: &str) -> bool {
    fn normalized(value: &str) -> Vec<String> {
        let mut keys: Vec<String> = value
            .split('+')
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(|key| key.to_ascii_lowercase())
            .collect();
        keys.sort_unstable();
        keys
    }

    !left.trim().is_empty() && normalized(left) == normalized(right)
}

/// 找出冲突的另一项设置；快速粘贴按一个设置处理，不与自己的数字组合比较。
pub(crate) fn shortcut_conflicts_with_settings(
    setting_id: &str,
    candidate: &str,
    settings: &Settings,
) -> Option<&'static str> {
    if candidate.trim().is_empty()
        || !matches!(
            setting_id,
            "shortcuts.openClipboard"
                | "shortcuts.openPreference"
                | "shortcuts.pastePlain"
                | "shortcuts.screenshot"
                | "shortcuts.screenshotOcr"
                | "shortcuts.screenshotTranslate"
                | "shortcuts.quickPaste"
                | "shortcuts.quickPasteModifiers"
        )
    {
        return None;
    }
    for (id, shortcut) in [
        (
            "shortcuts.openClipboard",
            settings.shortcuts.open_clipboard.as_str(),
        ),
        (
            "shortcuts.openPreference",
            settings.shortcuts.open_preference.as_str(),
        ),
        (
            "shortcuts.pastePlain",
            settings.shortcuts.paste_plain.as_str(),
        ),
        (
            "shortcuts.screenshot",
            settings.shortcuts.screenshot.as_str(),
        ),
        (
            "shortcuts.screenshotOcr",
            settings.shortcuts.screenshot_ocr.as_str(),
        ),
        (
            "shortcuts.screenshotTranslate",
            settings.shortcuts.screenshot_translate.as_str(),
        ),
    ] {
        if id != setting_id && shortcut_conflicts(candidate, shortcut) {
            return Some(id);
        }
    }
    if !matches!(
        setting_id,
        "shortcuts.quickPaste" | "shortcuts.quickPasteModifiers"
    ) && hotkey::wanted_quick_paste(&settings.shortcuts)
        .iter()
        .any(|(_, offset)| {
            let shortcut = quick_paste_accelerator(settings, *offset);
            shortcut_conflicts(candidate, &shortcut)
        })
    {
        return Some("shortcuts.quickPaste");
    }
    None
}

/// 快速粘贴的序号顺序为 1–9、0，保持设置中的修饰键顺序供显示和冲突比对。
fn quick_paste_accelerator(settings: &Settings, offset: i64) -> String {
    format!(
        "{}+{}",
        settings.shortcuts.quick_paste.modifiers.accelerator(),
        (offset + 1) % 10
    )
}

/// 这些快捷键设置的标题不分平台，与设置行显示的 i18n 标题相同。
fn shortcut_conflict_message(other: &str) -> gpui::SharedString {
    let title = i18n::t(&format!("preferences:schema.settings.{other}.title"));
    i18n::t_args("preferences:controls.shortcutConflict", &[("name", &title)])
}

pub(crate) fn backup_confirmation_required(_: BackupContainerMode) -> bool {
    true
}

pub(crate) fn shortcut_from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let mut modifiers = Vec::new();
    if keystroke.modifiers.platform {
        #[cfg(target_os = "macos")]
        modifiers.push("Command");
        #[cfg(not(target_os = "macos"))]
        modifiers.push("Super");
    }
    if keystroke.modifiers.control {
        modifiers.push("Control");
    }
    if keystroke.modifiers.alt {
        modifiers.push("Alt");
    }
    let (key, shifted) = normalize_recorded_key(keystroke.key.as_str())?;
    if keystroke.modifiers.shift || shifted {
        modifiers.push("Shift");
    }
    if modifiers.is_empty()
        && !key.strip_prefix('F').is_some_and(|number| {
            number
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number))
        })
    {
        return None;
    }
    modifiers.push(key.as_str());
    Some(modifiers.join("+"))
}

pub(super) fn shortcut_path(id: &str) -> Option<&'static str> {
    match id {
        "shortcuts.openClipboard" => Some("shortcuts.openClipboard"),
        "shortcuts.openPreference" => Some("shortcuts.openPreference"),
        "shortcuts.pastePlain" => Some("shortcuts.pastePlain"),
        "shortcuts.screenshot" => Some("shortcuts.screenshot"),
        "shortcuts.screenshotOcr" => Some("shortcuts.screenshotOcr"),
        "shortcuts.screenshotTranslate" => Some("shortcuts.screenshotTranslate"),
        _ => None,
    }
}

/// GPUI 把标点键报成字符本身，Shift+数字/标点报成上档字符并去掉 Shift；
/// 按美式键位还原成 1.x 的主键写法，第二项表示需要补回 Shift。
fn normalize_recorded_key(key: &str) -> Option<(String, bool)> {
    const SHIFTED: [(char, char); 21] = [
        ('~', '`'),
        ('!', '1'),
        ('@', '2'),
        ('#', '3'),
        ('$', '4'),
        ('%', '5'),
        ('^', '6'),
        ('&', '7'),
        ('*', '8'),
        ('(', '9'),
        (')', '0'),
        ('_', '-'),
        ('+', '='),
        ('{', '['),
        ('}', ']'),
        ('|', '\\'),
        (':', ';'),
        ('"', '\''),
        ('<', ','),
        ('>', '.'),
        ('?', '/'),
    ];
    let lower = key.to_ascii_lowercase();
    let mut chars = lower.chars();
    if let (Some(key), None) = (chars.next(), chars.next()) {
        if key.is_ascii_alphanumeric() || "`-=[]\\;',./".contains(key) {
            return Some((key.to_ascii_uppercase().to_string(), false));
        }
        return SHIFTED
            .iter()
            .find(|(shifted, _)| *shifted == key)
            .map(|(_, base)| (base.to_string(), true));
    }
    if let Some(number) = lower.strip_prefix('f')
        && let Ok(number) = number.parse::<u8>()
        && (1..=24).contains(&number)
    {
        return Some((format!("F{number}"), false));
    }
    let name = match lower.as_str() {
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "enter" | "return" => "Enter",
        "escape" | "esc" => "Esc",
        "home" => "Home",
        "end" => "End",
        "insert" => "Insert",
        "pageup" | "page_up" => "PageUp",
        "pagedown" | "page_down" => "PageDown",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "space" => "Space",
        "tab" => "Tab",
        _ => return None,
    };
    Some((name.to_owned(), false))
}

/// 录制按钮的提示和行内提示共用原因；自身冲突优先于系统注册失败。
fn shortcut_recorder_problem(
    id: &str,
    current: &str,
    settings: &Settings,
    recording: bool,
    cx: &App,
) -> Option<gpui::SharedString> {
    if recording || current.trim().is_empty() {
        return None;
    }
    if let Some(other) = shortcut_conflicts_with_settings(id, current, settings) {
        return Some(shortcut_conflict_message(other));
    }
    hotkey::registration_failed(id, cx).then(|| i18n::t("preferences:controls.shortcutInUse"))
}

/// 仅修饰键子行显示快速粘贴的问题；双击修饰键只观察事件，没有可检测的冲突。
fn shortcut_setting_problem(
    id: &str,
    settings: &Settings,
    recording: Option<&'static str>,
    cx: &App,
) -> Option<gpui::SharedString> {
    let current = match id {
        "shortcuts.openClipboard" => &settings.shortcuts.open_clipboard,
        "shortcuts.openPreference" => &settings.shortcuts.open_preference,
        "shortcuts.pastePlain" => &settings.shortcuts.paste_plain,
        "shortcuts.screenshot" => &settings.shortcuts.screenshot,
        "shortcuts.screenshotOcr" => &settings.shortcuts.screenshot_ocr,
        "shortcuts.screenshotTranslate" => &settings.shortcuts.screenshot_translate,
        "shortcuts.quickPasteModifiers" => {
            let status = hotkey::registration_status(cx);
            let mut reasons = Vec::new();
            let mut occupied = Vec::new();
            for (hotkey, offset) in hotkey::wanted_quick_paste(&settings.shortcuts) {
                let shortcut = quick_paste_accelerator(settings, offset);
                let formatted = text::format_shortcut(&shortcut);
                if let Some(other) = shortcut_conflicts_with_settings(id, &shortcut, settings) {
                    reasons.push(format!(
                        "{formatted} — {}",
                        shortcut_conflict_message(other)
                    ));
                } else if status.quick_paste_failed.contains(&hotkey) {
                    occupied.push(formatted);
                }
            }
            let (key_separator, reason_separator) = match i18n::language() {
                i18n::Language::ZhCn => ("、", "；"),
                i18n::Language::EnUs => (", ", "; "),
            };
            if !occupied.is_empty() {
                reasons.push(
                    i18n::t_args(
                        "preferences:controls.quickPasteInUse",
                        &[("keys", &occupied.join(key_separator))],
                    )
                    .to_string(),
                );
            }
            return (!reasons.is_empty()).then(|| reasons.join(reason_separator).into());
        }
        _ => return None,
    };
    shortcut_recorder_problem(id, current, settings, recording == Some(id), cx)
}

/// 偏好设置与首次引导共用的快捷键录制控件外观。
pub(crate) fn shortcut_recorder_button(
    id: &'static str,
    current: &str,
    settings: &Settings,
    recording: bool,
    cx: &App,
) -> Button {
    let problem = shortcut_recorder_problem(id, current, settings, recording, cx);
    let label: gpui::SharedString = if recording {
        i18n::t("preferences:controls.recordShortcut")
    } else if current.trim().is_empty() {
        i18n::t("preferences:controls.shortcutNotSet")
    } else {
        text::format_shortcut(current).into()
    };
    Button::new(format!("shortcut-{id}"), label)
        // 冲突用描边提示，原因在悬停提示和行内说明里：红色实心按钮看起来像「删除」。
        .when(problem.is_some(), |button| button.danger_outline())
        .tooltip(problem.unwrap_or_else(|| i18n::t("preferences:controls.recordShortcut")))
}

/// 搜索非空时包含所有页面，清空后恢复当前页面。
fn page_in_scope(tab: TabId, current: TabId, query: &str) -> bool {
    !query.trim().is_empty() || tab == current
}

/// 搜索与普通页面共用父子可见性，不读取更多选项的展开状态。
fn search_setting_matches(setting: &Setting, settings: &Settings, query: &str) -> bool {
    !setting.is_collapsed(settings)
        && (search_matches(query, &text::setting_title(setting), setting.keywords)
            || search_matches(query, &text::setting_description(setting), &[])
            || text::options(setting)
                .iter()
                .any(|(_, label)| search_matches(query, label, &[])))
}

/// 复杂面板在搜索结果中只提供跳转，普通设置继续使用原控件。
fn search_navigation_only(control: Control) -> bool {
    matches!(
        control,
        Control::LanSync
            | Control::Extensions
            | Control::StorageOverview
            | Control::ImageTextStatus
    )
}

pub(crate) fn search_matches(query: &str, title: &str, keywords: &[&str]) -> bool {
    let query = query.trim().to_ascii_lowercase();
    query.is_empty()
        || title.to_ascii_lowercase().contains(&query)
        || keywords
            .iter()
            .any(|keyword| keyword.to_ascii_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use gpui::{Keystroke, Modifiers};

    use kwikpaste_core::backup::BackupContainerMode;
    use kwikpaste_core::settings::CaptureKind;
    use kwikpaste_core::settings::Settings;

    use super::{
        backup_confirmation_required, format_socket_address, page_in_scope, reorder_capture_kinds,
        search_matches, search_setting_matches, shortcut_conflicts,
        shortcut_conflicts_with_settings, shortcut_from_keystroke,
    };

    #[test]
    fn shortcut_conflicts_ignore_modifier_order() {
        assert!(shortcut_conflicts("Alt+X", "X+Alt"));
        assert!(!shortcut_conflicts("Alt+X", "Alt+C"));
        assert!(!shortcut_conflicts("", "Alt+X"));
    }

    #[test]
    fn shortcut_conflicts_name_the_other_setting_including_quick_paste() {
        let mut settings = Settings::default();
        settings.shortcuts.open_clipboard = "Alt+C".to_owned();
        settings.shortcuts.paste_plain = "Alt+P".to_owned();
        for (id, candidate, expected) in [
            (
                "shortcuts.openClipboard",
                "P+Alt",
                Some("shortcuts.pastePlain"),
            ),
            (
                "shortcuts.openClipboard",
                "X+Alt",
                Some("shortcuts.openPreference"),
            ),
            (
                "shortcuts.openPreference",
                "C+Alt",
                Some("shortcuts.openClipboard"),
            ),
            (
                "shortcuts.pastePlain",
                "X+Alt",
                Some("shortcuts.openPreference"),
            ),
            (
                "shortcuts.pastePlain",
                &settings.shortcuts.screenshot_translate.clone(),
                Some("shortcuts.screenshotTranslate"),
            ),
            (
                "shortcuts.pastePlain",
                &settings.shortcuts.screenshot.clone(),
                Some("shortcuts.screenshot"),
            ),
            ("shortcuts.openClipboard", "Alt+C", None),
            ("shortcuts.openClipboard", "", None),
            ("shortcuts.pastePlain", "Alt+Control+1", None),
        ] {
            assert_eq!(
                shortcut_conflicts_with_settings(id, candidate, &settings),
                expected
            );
        }

        settings.shortcuts.quick_paste.enabled = true;
        settings.shortcuts.quick_paste.modifiers =
            kwikpaste_core::settings::QuickPasteModifiers::ControlAlt;
        for digit in ["1", "3", "9", "0"] {
            assert_eq!(
                shortcut_conflicts_with_settings(
                    "shortcuts.pastePlain",
                    &format!("Alt+Control+{digit}"),
                    &settings
                ),
                Some("shortcuts.quickPaste")
            );
        }
        assert_eq!(
            shortcut_conflicts_with_settings(
                "shortcuts.quickPasteModifiers",
                "Alt+Control+3",
                &settings
            ),
            None
        );
        settings.shortcuts.paste_plain = "Control+Alt+3".to_owned();
        for id in ["shortcuts.quickPaste", "shortcuts.quickPasteModifiers"] {
            assert_eq!(
                shortcut_conflicts_with_settings(id, "Alt+3+Control", &settings),
                Some("shortcuts.pastePlain")
            );
        }
        assert_eq!(
            shortcut_conflicts_with_settings("shortcuts.doubleTap", "Alt+3+Control", &settings),
            None
        );
        assert_eq!(
            shortcut_conflicts_with_settings("shortcuts.doubleTapSide", "Alt+3+Control", &settings),
            None
        );
    }

    #[test]
    fn global_search_includes_advanced_rows_but_not_collapsed_children() {
        use super::schema::{self, TabId};
        let tabs = schema::tabs(false);
        let mut settings = Settings::default();
        assert!(page_in_scope(TabId::Paste, TabId::General, "volume"));
        assert!(!page_in_scope(TabId::Paste, TabId::General, "  "));
        assert!(page_in_scope(TabId::General, TabId::General, ""));
        let volume = tabs
            .iter()
            .flat_map(|tab| &tab.sections)
            .flat_map(|section| &section.settings)
            .find(|setting| setting.id == "copy.sound.volume")
            .unwrap();
        assert!(volume.advanced);
        assert!(!search_setting_matches(volume, &settings, "volume"));
        settings.clipboard.feedback.copy_sound = true;
        assert!(search_setting_matches(volume, &settings, "volume"));
    }

    #[test]
    fn search_matches_descriptions_and_option_labels() {
        use super::schema;
        use kwikpaste_core::settings::ListDensity;
        let tabs = schema::tabs(false);
        let mut settings = Settings::default();
        let find = |id: &str| {
            tabs.iter()
                .flat_map(|tab| &tab.sections)
                .flat_map(|section| &section.settings)
                .find(|setting| setting.id == id)
                .unwrap()
        };
        let image_height = find("appearance.imageMaxHeight");
        assert!(search_setting_matches(image_height, &settings, "20–100"));
        assert!(!search_setting_matches(image_height, &settings, "zzzz"));
        let gap = find("appearance.itemGap");
        settings.clipboard.display.density = ListDensity::Custom;
        assert!(search_setting_matches(gap, &settings, "12 px"));
    }

    #[test]
    fn search_matches_titles_and_keywords() {
        assert!(search_matches(
            "tray",
            "System startup",
            &["tray", "system"]
        ));
        assert!(!search_matches(
            "missing",
            "System startup",
            &["tray", "system"]
        ));
    }

    #[test]
    fn socket_addresses_keep_ipv6_literals_parseable() {
        assert_eq!(format_socket_address("127.0.0.1", 41573), "127.0.0.1:41573");
        assert_eq!(
            format_socket_address("fe80::1%12", 41573),
            "[fe80::1%12]:41573"
        );
        assert_eq!(
            format_socket_address("[fe80::1%12]", 41573),
            "[fe80::1%12]:41573"
        );
    }

    #[test]
    fn recorded_shortcut_uses_1x_modifier_order_and_physical_key() {
        let keystroke = Keystroke {
            modifiers: Modifiers {
                alt: true,
                shift: true,
                ..Modifiers::default()
            },
            key: "x".to_owned(),
            key_char: Some("x".to_owned()),
        };
        assert_eq!(
            shortcut_from_keystroke(&keystroke).as_deref(),
            Some("Alt+Shift+X")
        );
    }

    #[test]
    fn every_onboarding_shortcut_has_a_settings_path() {
        for id in [
            "shortcuts.openClipboard",
            "shortcuts.openPreference",
            "shortcuts.pastePlain",
        ] {
            assert_eq!(super::shortcut_path(id), Some(id));
        }
    }

    #[test]
    fn modifier_free_recording_accepts_only_function_keys() {
        for (key, expected) in [
            ("f", None),
            ("F", None),
            ("f1", Some("F1")),
            ("f24", Some("F24")),
            ("f25", None),
        ] {
            assert_eq!(
                shortcut_from_keystroke(&Keystroke {
                    modifiers: Modifiers::default(),
                    key: key.to_owned(),
                    key_char: None,
                })
                .as_deref(),
                expected
            );
        }
    }

    #[test]
    fn recorded_punctuation_restores_the_shift_gpui_folds_into_the_key() {
        let recorded = |key: &str, shift: bool| {
            shortcut_from_keystroke(&Keystroke {
                modifiers: Modifiers {
                    control: true,
                    shift,
                    ..Modifiers::default()
                },
                key: key.to_owned(),
                key_char: None,
            })
        };
        assert_eq!(recorded("`", false).as_deref(), Some("Control+`"));
        assert_eq!(recorded("~", false).as_deref(), Some("Control+Shift+`"));
        assert_eq!(recorded("!", false).as_deref(), Some("Control+Shift+1"));
        assert_eq!(
            recorded("up", true).as_deref(),
            Some("Control+Shift+ArrowUp")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn recorded_win_key_is_super_not_control() {
        let keystroke = Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Modifiers::default()
            },
            key: "c".to_owned(),
            key_char: None,
        };
        assert_eq!(
            shortcut_from_keystroke(&keystroke).as_deref(),
            Some("Super+C")
        );
    }

    #[test]
    fn every_backup_mode_requires_import_confirmation() {
        assert!(backup_confirmation_required(BackupContainerMode::Plain));
        assert!(backup_confirmation_required(BackupContainerMode::Encrypted));
    }

    #[test]
    fn capture_order_drag_reorders_without_dropping_kinds() {
        let mut order = CaptureKind::default_order();
        let last = order.len() - 1;
        assert!(reorder_capture_kinds(&mut order, CaptureKind::Files, last));
        assert_eq!(order.len(), CaptureKind::default_order().len());
        assert_eq!(order.last(), Some(&CaptureKind::Files));
        assert!(!reorder_capture_kinds(&mut order, CaptureKind::Files, last));
    }
}
