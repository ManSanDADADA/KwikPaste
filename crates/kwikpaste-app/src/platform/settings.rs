//! core 事件进 GPUI，以及平台层跟随设置：热键、托盘、界面语言、开机自启与管理员启动。
//!
//! core 在自己的 runtime 线程上发事件，这里转进 channel，由主线程任务从 [`CoreEvents`] 实体
//! 发出；平台层和 UI 都订阅这个实体。

use async_channel::Receiver;
use gpui::{App, AppContext as _, Entity, EventEmitter, Global};
use kwikpaste_core::CoreEvent;
use kwikpaste_core::settings::{Language, PAUSE_IN_FULLSCREEN, Theme};
use kwikpaste_os::dialogs::{self, DialogButton};

use super::panel::{Panel, PanelCommand};
use super::{autostart, hotkey, material, mouse, screenshot, tray, trigger_pause};
use crate::i18n::t;
use crate::{core_host, fonts};

/// core 事件的发送者：订阅它即可收到 [`CoreEvent`]（设置变更、记录入库、清理……）。
pub struct CoreEvents;

impl EventEmitter<CoreEvent> for CoreEvents {}

struct CoreEventsHub(Entity<CoreEvents>);

impl Global for CoreEventsHub {}

/// core 事件实体；平台层启动之前（或展示窗模式下）为 `None`。
pub fn core_events(cx: &App) -> Option<Entity<CoreEvents>> {
    cx.try_global::<CoreEventsHub>().map(|hub| hub.0.clone())
}

/// 把 core 的事件流接到 [`CoreEvents`] 实体上，并在退出前关闭 core（数据库借此做 WAL checkpoint）。
pub fn serve(cx: &mut App, events: Receiver<CoreEvent>) {
    let hub = cx.new(|_| CoreEvents);
    cx.set_global(CoreEventsHub(hub.clone()));

    let emitter = hub.clone();
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| emitter.update(cx, |_, cx| cx.emit(event)));
        }
    })
    .detach();

    apply_appearance(cx);
    if let Some(core) = core_host::core(cx) {
        crate::clipboard::view::rebind(&core.settings().shortcuts, cx);
    }
    cx.on_app_quit(|cx| {
        let core = core_host::core(cx)
            .filter(|_| !core_host::is_shut_down())
            .cloned();
        async move {
            if let Some(core) = core
                && let Err(err) = core.shutdown().await
            {
                log::warn!("core did not shut down cleanly: {err}");
            }
        }
    })
    .detach();
}

/// 本机被组里另一台设备移出：之后的复制不再同步，偏好窗口通常没开着，用原生对话框告知（同截图失败）。
fn remote_sync_revoked(cx: &mut App) {
    let title = t("preferences:remoteSync.views.remote").to_string();
    let body = t("preferences:remoteSync.revokedNotice").to_string();
    let buttons = vec![DialogButton::new(t("common:ui.ok"))];
    cx.background_executor()
        .spawn(async move {
            dialogs::show(&title, &body, &buttons);
        })
        .detach();
}

/// 平台层跟随设置变更：快捷键重新注册，语言变了重建托盘菜单，托盘显隐，开机自启与管理员启动。
pub fn follow(cx: &mut App) {
    let Some(hub) = core_events(cx) else {
        return;
    };
    cx.subscribe(&hub, |_, event: &CoreEvent, cx| {
        let CoreEvent::SettingsUpdated { settings, delta } = event else {
            match event {
                CoreEvent::ExtensionsChanged => hotkey::reregister(cx),
                CoreEvent::PinImage { image, original } => {
                    crate::clipboard::view::screen_pin::open_png(
                        image.clone(),
                        original.clone(),
                        cx,
                    );
                }
                CoreEvent::ScreenshotCaptureFailed { permission } => {
                    screenshot::capture_failed(*permission, cx);
                }
                CoreEvent::RemoteSyncRevoked => remote_sync_revoked(cx),
                _ => {}
            }
            return;
        };
        if delta.touches("shortcuts.panel") {
            crate::clipboard::view::rebind(&settings.shortcuts, cx);
        }
        if delta.touches(kwikpaste_core::settings::paths::LAYOUT)
            && let Some(panel) = cx.try_global::<Panel>()
        {
            panel.request(PanelCommand::SetLayout(settings.clipboard.display.layout));
        }
        if delta.touches("shortcuts.openClipboard")
            || delta.touches("shortcuts.openPreference")
            || delta.touches("shortcuts.pastePlain")
            || delta.touches("shortcuts.switchPrevious")
            || delta.touches("shortcuts.switchNext")
            || delta.touches("shortcuts.screenshot")
            || delta.touches("shortcuts.screenshotOcr")
            || delta.touches("shortcuts.screenshotTranslate")
            || delta.touches("shortcuts.quickPaste")
        {
            hotkey::apply(&settings.shortcuts, cx);
        }
        // 停留时间可能很长，开着的提示小窗先收起，下次切换按新设置显示。
        if delta.touches("shortcuts.switchHintPosition")
            || delta.touches("shortcuts.switchHintSeconds")
        {
            crate::clipboard::view::switch_hint::close(cx);
        }
        if delta.touches(PAUSE_IN_FULLSCREEN) || delta.touches("shortcuts.pauseAppIds") {
            trigger_pause::apply(&settings.shortcuts);
        }
        let language_changed = delta.touches("appearance.language");
        if language_changed {
            apply_language(cx);
        }
        if delta.touches("appearance.theme") {
            apply_appearance_value(settings.appearance.theme, cx);
        }
        if delta.touches("appearance.fontFamily") {
            fonts::set_ui_family(&settings.appearance.font_family, cx);
        }
        if delta.touches("appearance.textSize") {
            let scale = super::system::apply_text_size(settings.appearance.text_size, cx);
            if let Some(panel) = cx.try_global::<Panel>() {
                panel.request(PanelCommand::SetTextScale(scale));
            }
        }
        if language_changed
            || delta.touches("general.trayIcon")
            || delta.touches("general.trayClickMac")
            || delta.touches("general.trayIconStyle")
        {
            tray::apply(settings, cx);
        }
        autostart::apply(settings, delta);
        #[cfg(target_os = "macos")]
        if delta.touches("general.dockIcon")
            && let Err(err) =
                kwikpaste_os::mac::panel::set_dock_icon_visible(settings.general.dock_icon)
        {
            log::warn!("could not update Dock icon visibility: {err}");
        }
        if delta.touches("shortcuts.winV")
            || delta.touches("shortcuts.mouseTrigger")
            || delta.touches("shortcuts.doubleTap")
        {
            mouse::apply(&settings.shortcuts);
        }
        if delta.touches("appearance.material")
            || delta.touches("appearance.theme")
            || delta.touches("appearance.accent")
            || delta.touches("appearance.transparency")
        {
            material::apply(cx);
        }
    })
    .detach();
}

fn apply_appearance(cx: &mut App) {
    let Some(core) = core_host::core(cx) else {
        return;
    };
    let appearance = core.settings().appearance;
    apply_appearance_value(appearance.theme, cx);
    fonts::set_ui_family(&appearance.font_family, cx);
}

fn apply_appearance_value(theme: Theme, cx: &mut App) {
    let preference = match theme {
        Theme::Auto => kwikpaste_ui::theme::ThemePreference::System,
        Theme::Light => kwikpaste_ui::theme::ThemePreference::Light,
        Theme::Dark => kwikpaste_ui::theme::ThemePreference::Dark,
    };
    kwikpaste_ui::theme::set_preference(preference, cx);
}

/// 界面语言跟随设置 `appearance.language`。
pub fn apply_language(cx: &mut App) {
    let Some(core) = core_host::core(cx) else {
        return;
    };
    let language = match core.language() {
        Language::ZhCN => crate::i18n::Language::ZhCn,
        Language::EnUS => crate::i18n::Language::EnUs,
    };
    if crate::i18n::language() != language {
        crate::i18n::set_language(language, cx);
    }
}
