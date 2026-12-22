//! 不开窗口切换剪贴板（`shortcuts.switchPrevious` / `shortcuts.switchNext`）：按一次换一条，光标所在屏幕上的
//! 小窗列出附近几条并标出选中的，停留几秒后淡出，位置和停留时间在设置里改。小窗从不激活，焦点一直在
//! 目标应用里，用户自己按粘贴键；点一下小窗立即收起。

use std::{path::PathBuf, time::Duration};

use async_channel::Receiver;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Context, Entity,
    FontWeight, Global, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, SharedString, Styled as _, StyledImage as _, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, div, img, point, prelude::FluentBuilder as _, px,
    retain_all, size,
};
use kwikpaste_core::{ops::SwitchOutcome, settings::SwitchHintPosition};
use kwikpaste_os::geometry::{Point, Rect, Size, follow_cursor};
use kwikpaste_ui::{
    Icon, IconName, KpStyled as _,
    motion::Transition,
    theme::{self, TextSize, css_color, motion, radius, space},
};

use super::screen_pin::native;
use crate::{
    clipboard::model::item::{ItemKind, ListItem, SubKind},
    core_host,
    i18n::t,
};

/// 小窗最多列几条，选中的尽量居中。
const ROWS: usize = 5;
/// 卡片宽度与每行高度（设计像素，随文字缩放）。
const WIDTH: f32 = 300.;
const ROW_HEIGHT: f32 = 32.;
const PADDING: f32 = 6.;
/// 卡片到窗口边缘的留白：阴影画在这里，也是卡片到工作区边缘的距离。
const MARGIN: f32 = 16.;

/// 依次处理热键送来的步数（负数往更新的方向）。一次还没写完时攒下的按键合成一步，连按不会越拖越久。
pub async fn run(steps: Receiver<i64>, cx: &mut AsyncApp) {
    while let Ok(mut step) = steps.recv().await {
        while let Ok(more) = steps.try_recv() {
            step += more;
        }
        let Some(core) = cx.update(|cx| core_host::core(cx).cloned()) else {
            continue;
        };
        let shown = match core.switch_clipboard(step, ROWS as i64).await {
            Ok(Some(outcome)) => show(outcome, cx),
            Ok(None) => Ok(()),
            Err(err) => Err(err.into()),
        };
        if let Err(err) = shown {
            log::warn!("clipboard switch failed: {err:#}");
        }
    }
}

struct SwitchHint {
    rows: Vec<ListItem>,
    selected: usize,
    /// 条数不满时卡片靠窗口的哪一边。
    at_bottom: bool,
    visible: bool,
    fade: Transition,
    hide: Option<Task<()>>,
}

impl SwitchHint {
    /// 换成新的内容，重新开始计停留时间。
    fn set(&mut self, outcome: SwitchOutcome, stay: Duration, cx: &mut Context<Self>) {
        self.rows = outcome.rows.into_iter().map(ListItem::from).collect();
        self.selected = outcome.selected;
        self.visible = true;
        self.hide_after(stay, cx);
        cx.notify();
    }

    fn hide_after(&mut self, stay: Duration, cx: &mut Context<Self>) {
        self.hide = Some(cx.spawn(async move |hint, cx| {
            cx.background_executor().timer(stay).await;
            let _ = hint.update(cx, |hint, cx| {
                hint.visible = false;
                cx.notify();
            });
            cx.background_executor().timer(motion::MID).await;
            cx.update(close);
        }));
    }

    fn row(&self, index: usize, item: &ListItem, cx: &App) -> AnyElement {
        let tokens = theme::semantic(cx);
        let selected = index == self.selected;

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space(2.5))
            .h(theme::px_rems(ROW_HEIGHT))
            .px(space(2.5))
            .rounded(radius::MD)
            .when(selected, |row| {
                row.bg(tokens.accent.solid)
                    .text_color(tokens.text.on_accent)
                    .font_weight(FontWeight::MEDIUM)
            })
            .child(
                // 缩略图比图标大，占同样的宽度各行文字才对得齐。
                div()
                    .flex()
                    .flex_none()
                    .w(space(6.))
                    .justify_center()
                    .child(lead(
                        item,
                        if selected {
                            tokens.text.on_accent
                        } else {
                            tokens.text.secondary
                        },
                    )),
            )
            .child(div().flex_1().min_w_0().truncate().child(label(item)))
            .into_any_element()
    }
}

impl Render for SwitchHint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = if cx.reduce_motion() {
            f32::from(self.visible)
        } else {
            let sample = self
                .fade
                .sample(self.visible, std::time::Instant::now(), motion::MID);
            if sample.phase < 1. {
                window.request_animation_frame();
            }
            sample.value
        };
        let tokens = theme::semantic(cx);
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, item)| self.row(index, item, cx))
            .collect();

        div()
            .image_cache(retain_all("switch-hint-images"))
            .size_full()
            .flex()
            .flex_col()
            .when(self.at_bottom, |window| window.justify_end())
            .p(px(MARGIN))
            .opacity(opacity)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(theme::px_rems(PADDING))
                    .rounded(radius::LG)
                    .bg(tokens.surface.overlay)
                    .shadow(tokens.shadow.float())
                    .text_color(tokens.text.primary)
                    .kp_text(TextSize::Sm)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|hint, _, _, cx| hint.hide_after(Duration::ZERO, cx)),
                    )
                    .children(rows),
            )
    }
}

/// 行首：图片用缩略图，颜色用色块，其余用类型图标。
fn lead(item: &ListItem, color: gpui::Hsla) -> AnyElement {
    if let Some(path) = &item.image_thumbnail_path {
        return img(PathBuf::from(&**path))
            .size(space(6.))
            .flex_none()
            .rounded(radius::SM)
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element();
    }
    if let Some(swatch) = item.color_preview.as_deref().and_then(css_color) {
        return div()
            .size(space(4.))
            .flex_none()
            .rounded(radius::SM)
            .border_1()
            .border_color(color)
            .bg(swatch)
            .into_any_element();
    }
    let icon = match (item.kind, item.sub_kind) {
        (ItemKind::Image, _) => IconName::GroupImage,
        (ItemKind::Files, _) => IconName::GroupFiles,
        (ItemKind::Text, Some(SubKind::Url)) => IconName::Link,
        (ItemKind::Text, Some(SubKind::Email)) => IconName::Mail,
        (ItemKind::Text, _) => IconName::GroupText,
    };
    Icon::new(icon)
        .size(space(4.))
        .color(color)
        .into_any_element()
}

/// 一行里的文字：有备注用备注，文本取第一个非空行，文件列文件名，图片写尺寸。
fn label(item: &ListItem) -> SharedString {
    if let Some(note) = &item.note {
        return note.clone().into();
    }
    match item.kind {
        ItemKind::Text => item
            .summary
            .as_deref()
            .and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
            .unwrap_or_default()
            .to_owned()
            .into(),
        ItemKind::Files => item
            .file_rows()
            .iter()
            .map(|row| &*row.name)
            .collect::<Vec<_>>()
            .join(", ")
            .into(),
        ItemKind::Image => match (item.width, item.height) {
            (Some(width), Some(height)) => {
                format!("{} {width} × {height}", t("clipboard:types.image")).into()
            }
            _ => t("clipboard:types.image"),
        },
    }
}

/// 正显示着的小窗。
#[derive(Default)]
struct Shown(Option<(AnyWindowHandle, Entity<SwitchHint>)>);

impl Global for Shown {}

pub fn close(cx: &mut App) {
    if let Some((handle, _)) = cx.default_global::<Shown>().0.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// 小窗（含四周留白）放在工作区的哪里；跟随光标时左上角对着光标，放不下就往回推。
fn placed(position: SwitchHintPosition, cursor: Point, work_area: Rect, size: Size) -> Rect {
    use SwitchHintPosition::*;

    let (left, right) = (work_area.left, work_area.right - size.width);
    let (top, bottom) = (work_area.top, work_area.bottom - size.height);
    let middle = left + (right - left) / 2;
    let (x, y) = match position {
        TopLeft => (left, top),
        Top => (middle, top),
        TopRight => (right, top),
        BottomLeft => (left, bottom),
        Bottom => (middle, bottom),
        BottomRight => (right, bottom),
        FollowCursor => return follow_cursor(cursor, work_area, size),
    };
    Rect::from_origin_size(Point { x, y }, size)
}

/// 小窗还开着就换内容，否则按设置的位置打开。原生定位、显示在 GPUI 借用之外进行。
fn show(outcome: SwitchOutcome, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let opened = cx.update(|cx| -> anyhow::Result<_> {
        let shortcuts = core_host::core(cx)
            .map(|core| core.settings().shortcuts)
            .unwrap_or_default();
        let position = shortcuts.switch_hint_position;
        let stay = Duration::from_secs(shortcuts.switch_hint_seconds.max(1).into());
        if let Some((_, view)) = &cx.default_global::<Shown>().0 {
            view.clone()
                .update(cx, |hint, cx| hint.set(outcome, stay, cx));
            return Ok(None);
        }

        let spot = native::spot().ok_or_else(|| anyhow::anyhow!("no screen"))?;
        let mut native = None;
        let options = WindowOptions {
            // 显示前会原生地定位、改大小。
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(WIDTH), px(WIDTH)),
            ))),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let (handle, view) = kwikpaste_ui::open_window(options, cx, |window, cx| {
            native = Some(native::NativePin::attach(window));
            crate::platform::reveal_after_first_frame(window, cx, |_, _| {});
            cx.new(|cx| {
                let mut hint = SwitchHint {
                    rows: Vec::new(),
                    selected: 0,
                    at_bottom: matches!(
                        position,
                        SwitchHintPosition::BottomLeft
                            | SwitchHintPosition::Bottom
                            | SwitchHintPosition::BottomRight
                    ),
                    visible: false,
                    fade: Transition::new(false),
                    hide: None,
                };
                hint.set(outcome, stay, cx);
                hint
            })
        })?;
        cx.global_mut::<Shown>().0 = Some((handle, view));
        handle.update(cx, |_, window, cx| {
            kwikpaste_ui::set_root_translucent(window, true, cx)
        })?;
        let native = native.ok_or_else(|| anyhow::anyhow!("the switch window was not built"))??;

        let text_scale = theme::text_scale(cx);
        let content = (
            WIDTH * text_scale + 2. * MARGIN,
            (ROWS as f32 * ROW_HEIGHT + 2. * PADDING) * text_scale + 2. * MARGIN,
        );
        let side = |logical: f32| (f64::from(logical) * spot.scale).round() as i32;
        let window_size = Size {
            width: side(content.0),
            height: side(content.1),
        };
        let rect = placed(position, spot.cursor, spot.work_area, window_size);
        Ok(Some((native, rect, spot)))
    })?;
    if let Some((native, rect, spot)) = opened {
        #[cfg(target_os = "windows")]
        native.remove_frame();
        native.show(rect, &spot);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_position_stays_inside_the_work_area() {
        let work_area = Rect {
            left: -1000,
            top: 100,
            right: 0,
            bottom: 900,
        };
        let size = Size {
            width: 300,
            height: 200,
        };
        let corner = |position, cursor| {
            let rect = placed(position, cursor, work_area, size);
            (rect.left, rect.top)
        };
        let cursor = Point { x: -500, y: 300 };

        assert_eq!(corner(SwitchHintPosition::TopLeft, cursor), (-1000, 100));
        assert_eq!(corner(SwitchHintPosition::Top, cursor), (-650, 100));
        assert_eq!(corner(SwitchHintPosition::TopRight, cursor), (-300, 100));
        assert_eq!(corner(SwitchHintPosition::BottomLeft, cursor), (-1000, 700));
        assert_eq!(corner(SwitchHintPosition::Bottom, cursor), (-650, 700));
        assert_eq!(corner(SwitchHintPosition::BottomRight, cursor), (-300, 700));
        assert_eq!(
            corner(SwitchHintPosition::FollowCursor, cursor),
            (-500, 300)
        );
        let edge = Point { x: -10, y: 890 };
        assert_eq!(corner(SwitchHintPosition::FollowCursor, edge), (-300, 700));
    }
}
