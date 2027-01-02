//! 面板几何存档。单双栏分别保存，缺少独立存档时从旧版 clipboard 项起步。
//!
//! - 隐藏时保存：外框左上角（逻辑像素，与 1.x 的 `outer_position` 同义）、内容区尺寸（逻辑像素）和
//!   所在显示器的缩放。
//! - 显示时按设置 `clipboard.window.position` 摆放：跟随光标、居中，或「记住位置」时回到存档位置
//!   （存档位置已不在任何显示器上时居中到光标所在显示器，与 1.x 相同）。尺寸取存档，但不小于
//!   当前文本缩放下的默认尺寸。
//! - 首次启动时把 1.x 的 `window-state.json`（物理像素）按当前显示器列表换算成原生存档。

use gpui::App;
use kwikpaste_core::Core;
use kwikpaste_core::settings::{ListLayout, WindowPosition};
use kwikpaste_core::window_state::{LegacyMonitor, WindowGeometry, legacy_to_logical};

use crate::core_host;

/// 面板在窗口存档里的 label。
const PANEL_LABEL: &str = "clipboard";

fn layout_label(layout: ListLayout) -> &'static str {
    match layout {
        ListLayout::Single => "clipboard-single",
        ListLayout::Split => "clipboard-split",
    }
}

pub fn saved(cx: &App, layout: ListLayout) -> Option<WindowGeometry> {
    core_host::core(cx)?
        .window_state()
        .get(layout_label(layout))
}

/// 在任一布局拥有独立存档前，原有几何属于升级时正在使用的布局。
pub fn initial(cx: &App, layout: ListLayout) -> Option<WindowGeometry> {
    let store = core_host::core(cx)?.window_state();
    saved(cx, layout).or_else(|| {
        if saved(cx, ListLayout::Single).is_none() && saved(cx, ListLayout::Split).is_none() {
            store.get(PANEL_LABEL)
        } else {
            None
        }
    })
}

/// 一次显示要用的摆放方式与存档几何。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelLayout {
    pub position: WindowPosition,
    pub saved: Option<WindowGeometry>,
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            position: WindowPosition::FollowCursor,
            saved: None,
        }
    }
}

/// 当前设置下的摆放方式与面板的存档几何。
pub fn layout(cx: &App) -> PanelLayout {
    let Some(core) = core_host::core(cx) else {
        return PanelLayout::default();
    };

    PanelLayout {
        position: core.settings().clipboard.window.position,
        saved: initial(cx, core.settings().clipboard.display.layout),
    }
}

/// 首次切换增减一栏宽度，其后恢复目标布局的独立尺寸。当前位置不随布局跳变。
pub fn shift_layout_width(
    mut geometry: WindowGeometry,
    old: ListLayout,
    new: ListLayout,
    text_scale: f64,
    target: Option<WindowGeometry>,
) -> WindowGeometry {
    let column = super::panel::panel_default_size(new).0 - super::panel::panel_default_size(old).0;
    let min = super::panel::panel_min_size(new);
    geometry.width = target
        .map_or(geometry.width + column * text_scale, |saved| saved.width)
        .max(min.0 * text_scale);
    geometry.height = target
        .map_or(geometry.height, |saved| saved.height)
        .max(min.1 * text_scale);
    geometry
}

/// 在后台保存面板的几何，失败只记日志。
pub fn save(cx: &App, layout: ListLayout, geometry: WindowGeometry) {
    let Some(core) = core_host::core(cx).cloned() else {
        return;
    };
    cx.background_executor()
        .spawn(async move {
            if let Err(err) = core.window_state().save(layout_label(layout), geometry) {
                log::warn!("the panel geometry could not be saved: {err}");
            }
        })
        .detach();
}

/// 没有原生存档、只有 1.x 存档时换算一次（在主线程上调用：macOS 读显示器要主线程）。
pub fn migrate_legacy(core: &Core) {
    let store = core.window_state();
    if !store.has_pending_legacy() {
        return;
    }
    let monitors = legacy_monitors();
    match store.migrate_legacy(|_, state| legacy_to_logical(state, &monitors)) {
        Ok(migrated) => log::info!(
            "converted {migrated} window state(s) from 1.x with {} monitor(s)",
            monitors.len()
        ),
        Err(err) => log::warn!("the 1.x window state could not be converted: {err}"),
    }
}

/// 1.x（tao）坐标系里的显示器：Windows 是虚拟桌面的物理像素；macOS 是 point 乘该屏的
/// `backingScaleFactor`。
fn legacy_monitors() -> Vec<LegacyMonitor> {
    #[cfg(target_os = "windows")]
    {
        kwikpaste_os::win::monitor::all()
            .into_iter()
            .map(|info| LegacyMonitor {
                x: info.monitor.left,
                y: info.monitor.top,
                width: info.monitor.width().max(0) as u32,
                height: info.monitor.height().max(0) as u32,
                scale: info.scale(),
            })
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        kwikpaste_os::mac::monitor::screens()
            .into_iter()
            .map(|screen| LegacyMonitor {
                x: (screen.x * screen.scale).round() as i32,
                y: (screen.y * screen.scale).round() as i32,
                width: (screen.width * screen.scale).round() as u32,
                height: (screen.height * screen.scale).round() as u32,
                scale: screen.scale,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_each_layout_size_without_moving_the_panel() {
        use ListLayout::{Single, Split};
        let single = WindowGeometry {
            x: -80.,
            y: 20.,
            width: 400.,
            height: 525.,
            scale: 1.25,
        };
        let initial = shift_layout_width(single, Single, Split, 1.25, None);
        assert_eq!(initial.width, 850.);
        assert_eq!(initial.height, single.height);
        let split = WindowGeometry {
            x: 600.,
            y: -100.,
            width: 950.,
            height: 630.,
            scale: 2.0,
        };
        let restored = shift_layout_width(split, Split, Single, 1., Some(single));
        assert_eq!(
            restored,
            WindowGeometry {
                width: 400.,
                height: 525.,
                ..split
            }
        );
        let larger = shift_layout_width(single, Single, Split, 1.5, Some(initial));
        assert_eq!(larger.width, 850.);
        assert_eq!(larger.height, 600.);
        assert_ne!(layout_label(Single), layout_label(Split));
        assert_ne!(layout_label(Single), PANEL_LABEL);
    }
}
