//! gpui-component 的隔离层：应用只经这个 crate 使用 gpui-component，它的破坏性升级只改这里。
//!
//! - [`theme`]：角色色板、语义与组件状态 token、字号与度量，明暗切换与文本缩放。
//! - 组件：[`Button`]、[`Checkbox`]、[`Switch`]、[`Input`]、[`TextArea`]、[`Select`]、[`Tag`]、[`Kbd`]、
//!   [`KeyHint`]、Tooltip（[`TooltipExt`]）、[`ListScrollbar`]、[`toast`]、[`confirm()`]、[`form_dialog`]、
//!   下拉与右键菜单（[`MenuTrigger`]、[`context_menu`]）。
//! - 资源：[`Assets`]（组件图标加 1.x 导出的图标），自定义分组图标见 [`group_icon_path`]。
//! - 组件层不带文案：默认文字由应用经 [`set_ui_strings`] 注入。
// 渲染与事件回调里 panic 会让进程直接以 0xC0000409 退出，组件层一律不许 unwrap / expect / 越界下标。
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)
)]

mod assets;
mod button;
mod chrome;
mod confirm;
mod dialog;
mod icon;
mod input;
mod kinsoku;
mod menu;
pub mod motion;
mod number_input;
mod overlay;
mod scroll_area;
mod scrollbar;
mod select;
mod slider;
mod strings;
mod styled;
mod tag;
pub mod theme;
mod title_bar;
pub mod toast;
mod toggle;
mod tooltip;

use gpui::{AnyWindowHandle, App, AppContext, Entity, Render, Window, WindowOptions};

pub use assets::{Assets, group_icon_path, register_svg};
pub use button::{Button, ButtonKind, ButtonSize};
pub use chrome::{Glyph, Look as IconButtonLook, icon_button, separator};
pub use confirm::{ConfirmBody, ConfirmSpec, confirm};
pub use dialog::{DialogSpec, close_dialog, form_dialog, has_dialog};
pub use icon::{Icon, IconName};
pub use input::{
    INPUT_KEY_CONTEXT, Input, InputSize, TextArea, TextAreaInput, TextInput, TextInputEvent,
};
pub use kinsoku::{kinsoku_wrap, wrap_mono_rows, wrap_rows};
pub use menu::{
    MenuCalendar, MenuEntry, MenuIcon, MenuItem, MenuTrigger, Submenu, context_menu, dismiss_menu,
    menu_open,
};
pub use number_input::{NumberInput, NumberInputState};
pub use scroll_area::ScrollArea;
pub use scrollbar::ListScrollbar;
pub use select::{Select, SelectOption, SelectState};
pub use slider::{Slider, SliderState};
pub use strings::{UiLocale, UiStrings, set_ui_strings, ui_strings};
pub use styled::KpStyled;
pub use tag::{Kbd, KeyHint, Shortcut, Tag, TagColor};
pub use title_bar::{DRAWS_TITLE_BAR, TITLE_BAR_HEIGHT, TitleBar, titlebar_options};
pub use toggle::{Checkbox, Radio, Switch};
pub use tooltip::{TooltipBubble, TooltipExt, hide_tooltip};

/// 初始化组件层：gpui-component（连带 gpui-base）、浮层插件、主题。打开任何窗口之前调用一次。
pub fn init(cx: &mut App) {
    gpui_component::init(cx);
    overlay::init(cx);
    theme::init(cx);
}

/// 打开一个以 gpui-base `Root` 包裹的窗口，返回窗口句柄和根视图。
///
/// gpui-component 的弹层、对话框、主题，以及本 crate 的 toast 与 Tooltip 都依赖 `Root`，
/// 所以应用窗口一律经这里打开。窗口同时开始转发系统明暗变化。
pub fn open_window<V: Render>(
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> gpui::Result<(AnyWindowHandle, Entity<V>)> {
    let mut built = None;
    let window = cx.open_window(options, |window, cx| {
        let view = build(window, cx);
        built = Some(view.clone());
        cx.new(|cx| {
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::sync_system_appearance(window, cx);
            })
            .detach();

            gpui_base::Root::new(view, window, cx)
        })
    })?;
    let view = built.ok_or_else(|| anyhow::anyhow!("open_window did not run its build closure"))?;

    Ok((window.into(), view))
}

/// 窗口有系统材质（Mica / 磨砂）时让 `Root` 不画底色：gpui-component 的 Root 插件默认铺一层
/// 不透明的主题 `background`，会把材质整个盖住。半透明底色由应用的根视图自己画。
pub fn set_root_translucent(window: &mut Window, translucent: bool, cx: &mut App) {
    let Some(root) = window.root::<gpui_base::Root>().flatten() else {
        return;
    };
    root.update(cx, |root, cx| {
        use gpui::Styled as _;
        root.style().background = translucent.then(|| theme::transparent().into());
        cx.notify();
    });
}
