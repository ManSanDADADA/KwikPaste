//! 托盘：tray-icon + muda（1.x 经 Tauri 用的同一系 crate），在主线程创建，由 GPUI 的消息循环派发。
//!
//! 与 1.x 相同：菜单是「打开剪贴板」「偏好设置…」「退出快贴」，文案取 `kwikpaste_core::i18n::tray`，跟随
//! `appearance.language`；显隐跟随 `general.trayIcon`，图标按 `general.trayIconStyle`；Windows 左键
//! 单击按 `general.trayClick` 打开窗口，macOS 按 `general.trayClickMac`，默认弹菜单。事件经专用线程阻塞 `recv()` 转进 `async_channel`，
//! 线程里只转发、不碰 GPUI。
//!
//! 「偏好设置」和 `trayClick = preference` 发 [`HostRequest::OpenPreferences`]，由 UI 打开偏好窗
//! （见 [`super::host`]；UI 还没注册时回退为唤起面板）。

use anyhow::Context as _;
use async_channel::Sender;
use gpui::{App, AsyncApp, Global};
use image::RgbaImage;
use kwikpaste_core::i18n::tray::{self as tray_i18n, Key};
use kwikpaste_core::settings::{Settings, TrayClick, TrayClickMac, TrayIconStyle};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::host::{self, HostRequest, RequestSource};
use super::panel::{PanelCommand, Trigger, TriggerSource};
use crate::core_host;

const TRAY_ID: &str = "app-tray";
const MENU_OPEN: &str = "tray::open";
const MENU_PREFERENCE: &str = "tray::preference";
const MENU_EXIT: &str = "tray::exit";
const ICON: &[u8] = include_bytes!("../../assets/tray.ico");

/// 持有托盘图标：退出前丢弃，任务栏上不留残影。
struct Tray {
    icon: Option<TrayIcon>,
    style: TrayIconStyle,
}

impl Global for Tray {}

enum TrayAction {
    LeftClick,
    OpenClipboard,
    Preference,
    Exit,
}

/// 创建托盘图标和菜单，并启动事件桥。
pub fn create(cx: &mut App, commands: Sender<PanelCommand>) -> anyhow::Result<()> {
    let settings = core_host::core(cx)
        .map(|core| core.settings())
        .unwrap_or_default();
    #[cfg(target_os = "windows")]
    kwikpaste_os::win::menu_theme::allow_dark_menus();
    let style = settings.general.tray_icon_style;
    let (image, template) = load_icon(style, cx)?;
    let icon = TrayIconBuilder::new()
        .with_id(TRAY_ID)
        .with_icon(image)
        .with_icon_as_template(template)
        .with_menu_on_left_click(click_target(&settings).is_none())
        .with_tooltip(crate::identity::display_name())
        .with_menu(Box::new(build_menu(&settings)?))
        .build()?;
    if let Err(err) = icon.set_visible(settings.general.tray_icon) {
        log::warn!("tray icon visibility could not be set: {err}");
    }

    cx.set_global(Tray {
        icon: Some(icon),
        style,
    });
    cx.on_app_quit(|cx| {
        remove(cx);
        async {}
    })
    .detach();

    let (actions, receiver) = async_channel::unbounded();
    bridge_left_click(actions.clone())?;
    std::thread::Builder::new()
        .name("tray-menu-bridge".to_owned())
        .spawn(move || {
            let events = MenuEvent::receiver();
            while let Ok(event) = events.recv() {
                let action = match event.id.as_ref() {
                    MENU_OPEN => TrayAction::OpenClipboard,
                    MENU_PREFERENCE => TrayAction::Preference,
                    MENU_EXIT => TrayAction::Exit,
                    _ => continue,
                };
                if actions.send_blocking(action).is_err() {
                    break;
                }
            }
        })?;

    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(action) = receiver.recv().await {
            match action {
                TrayAction::Exit => cx.update(|cx| cx.quit()),
                TrayAction::Preference => cx.update(|cx| {
                    host::dispatch(
                        cx,
                        HostRequest::OpenPreferences {
                            source: RequestSource::TrayMenu,
                        },
                    );
                }),
                TrayAction::OpenClipboard => {
                    let trigger = Trigger::now(TriggerSource::Tray);
                    let _ = commands.send(PanelCommand::Show(trigger)).await;
                }
                TrayAction::LeftClick => {
                    let target = cx.update(|cx| {
                        core_host::core(cx).and_then(|core| click_target(&core.settings()))
                    });
                    let Some(target) = target else {
                        continue;
                    };
                    if target == TrayClick::Preference {
                        cx.update(|cx| {
                            host::dispatch(
                                cx,
                                HostRequest::OpenPreferences {
                                    source: RequestSource::TrayClick,
                                },
                            );
                        });
                        continue;
                    }
                    let trigger = Trigger::now(TriggerSource::Tray);
                    let _ = commands.send(PanelCommand::Show(trigger)).await;
                }
            }
        }
    })
    .detach();

    Ok(())
}

/// 左键单击打开哪个窗口；`None` 是弹出菜单（macOS）。
fn click_target(settings: &Settings) -> Option<TrayClick> {
    if cfg!(target_os = "windows") {
        return Some(settings.general.tray_click);
    }
    match settings.general.tray_click_mac {
        TrayClickMac::Menu => None,
        TrayClickMac::Clipboard => Some(TrayClick::Clipboard),
        TrayClickMac::Preference => Some(TrayClick::Preference),
    }
}

/// 删掉托盘图标：退出前、更新交接时调用，任务栏上不留残影。
pub fn remove(cx: &mut App) {
    if cx.has_global::<Tray>() {
        cx.global_mut::<Tray>().icon = None;
    }
}

/// 设置变了：按语言重建菜单，按 `general.trayIcon` 显隐，样式变了换图标。
pub fn apply(settings: &Settings, cx: &mut App) {
    let Some(tray) = cx.try_global::<Tray>() else {
        return;
    };
    let restyle = tray.style != settings.general.tray_icon_style;
    let Some(icon) = tray.icon.as_ref() else {
        return;
    };
    match build_menu(settings) {
        Ok(menu) => icon.set_menu(Some(Box::new(menu))),
        Err(err) => log::warn!("tray menu could not be rebuilt: {err}"),
    }
    icon.set_show_menu_on_left_click(click_target(settings).is_none());
    if let Err(err) = icon.set_visible(settings.general.tray_icon) {
        log::warn!("tray icon visibility could not be set: {err}");
    }
    if restyle {
        set_style(settings.general.tray_icon_style, cx);
    }
}

/// 换成 `style` 的图标；重新导入自定义图片后样式没变，也经这里重新读取。
pub fn set_style(style: TrayIconStyle, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let loaded = load_icon(style, cx);
    let tray = cx.global_mut::<Tray>();
    tray.style = style;
    let (Some(icon), Ok((image, template))) = (tray.icon.as_ref(), loaded) else {
        return;
    };
    // tray-icon 在 Windows 上的 `set_icon_with_as_template` 什么也不做。
    let changed = if cfg!(target_os = "macos") {
        icon.set_icon_with_as_template(Some(image), template)
    } else {
        icon.set_icon(Some(image))
    };
    if let Err(err) = changed {
        log::warn!("tray icon could not be changed: {err}");
    }
}

fn build_menu(settings: &Settings) -> anyhow::Result<Menu> {
    let language = settings.appearance.language;
    let menu = Menu::new();
    menu.append_items(&[
        &MenuItem::with_id(
            MENU_OPEN,
            tray_i18n::label(language, Key::OpenClipboard),
            true,
            None,
        ),
        &MenuItem::with_id(
            MENU_PREFERENCE,
            tray_i18n::label(language, Key::Preference),
            true,
            None,
        ),
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id(MENU_EXIT, tray_i18n::label(language, Key::Exit), true, None),
    ])?;

    Ok(menu)
}

/// 左键单击托盘（松开）。
fn bridge_left_click(actions: Sender<TrayAction>) -> std::io::Result<()> {
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

    std::thread::Builder::new()
        .name("tray-bridge".to_owned())
        .spawn(move || {
            let events = TrayIconEvent::receiver();
            while let Ok(event) = events.recv() {
                let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                else {
                    continue;
                };
                if actions.send_blocking(TrayAction::LeftClick).is_err() {
                    break;
                }
            }
        })?;

    Ok(())
}

/// 按样式取图标，以及 macOS 上要不要当模板图（只看透明度，跟随菜单栏明暗）。
/// 自定义图片读不出来（没导入过、文件坏了）时用默认图标。
fn load_icon(style: TrayIconStyle, cx: &App) -> anyhow::Result<(Icon, bool)> {
    if style == TrayIconStyle::Custom {
        match custom_icon(cx) {
            Ok(image) => return Ok((rgba_icon(image)?, false)),
            Err(err) => log::warn!("custom tray icon is unavailable, using the default: {err:#}"),
        }
    }

    let mut image =
        image::load_from_memory_with_format(ICON, image::ImageFormat::Ico)?.into_rgba8();
    let tint = match style {
        TrayIconStyle::White => Some([255; 3]),
        TrayIconStyle::Black => Some([0; 3]),
        TrayIconStyle::Default | TrayIconStyle::Custom => None,
    };
    if let Some(rgb) = tint {
        for pixel in image.pixels_mut() {
            pixel.0[..3].copy_from_slice(&rgb);
        }
    }
    Ok((
        rgba_icon(image)?,
        cfg!(target_os = "macos") && tint.is_none(),
    ))
}

fn custom_icon(cx: &App) -> anyhow::Result<RgbaImage> {
    let core = core_host::core(cx).context("core is not running")?;
    let path = core.custom_tray_icon_path()?;
    let bytes = std::fs::read(&path).with_context(|| format!("failed to read {path:?}"))?;
    Ok(image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?.into_rgba8())
}

fn rgba_icon(image: RgbaImage) -> anyhow::Result<Icon> {
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}
