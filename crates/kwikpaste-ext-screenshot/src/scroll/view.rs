//! 长截图两个窗口的内容。
//!
//! - 边框窗口：状态条放在 [`Layout::chip`]，窗口只露出边框环和状态条。Windows 整块铺强调色、靠窗口
//!   区域（状态条量出大小后由 [`BorderView::on_chip`] 并进区域）；macOS 窗口透明，只画边框环。
//! - 控制窗口：长图预览（最新的部分，最后一帧用强调色框出）、尺寸、工具条。

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Hsla, ImageSource, InteractiveElement as _,
    IntoElement, KeyDownEvent, ObjectFit, ParentElement as _, Pixels, Render, SharedString,
    Styled as _, StyledImage as _, Window, div, img, px,
};
use kwikpaste_ui::theme::{self, TextSize, space};
use kwikpaste_ui::{Button, IconName, KpStyled as _};

use super::session::{Command, ScrollSession, Status};
use super::{BORDER, Layout};
use crate::geometry::Rect;
use crate::keys::Key;
use crate::strings::strings;

/// 预览的逻辑大小（不随文字缩放）。
pub const PREVIEW_WIDTH: f32 = 150.;
pub const PREVIEW_HEIGHT: f32 = 200.;
/// 状态条高度（逻辑像素）。
pub const CHIP_HEIGHT: f32 = 22.;

/// 控制窗口的逻辑大小：预览固定，其余随文字缩放。宽度要放下 4 个图标按钮和「复制」。
pub fn control_size(text_scale: f32) -> (f32, f32) {
    (240. * text_scale, PREVIEW_HEIGHT + 84. * text_scale)
}

/// 状态条量出来的屏幕矩形交给它（窗口区域要并上它）。
pub type OnChip = Rc<dyn Fn(Rect, &mut Window, &mut App)>;

pub struct BorderView {
    session: Entity<ScrollSession>,
    layout: Layout,
    /// 上一次交给 `on_chip` 的状态条（窗口里的逻辑像素）。
    chip: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_chip: Option<OnChip>,
}

impl BorderView {
    pub fn new(session: Entity<ScrollSession>, layout: Layout, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            session,
            layout,
            chip: Rc::default(),
            on_chip: None,
        }
    }

    /// 窗口显示之后才知道原生句柄，所以晚一点设；设了就重画一次，好量出状态条。
    pub fn on_chip(&mut self, on_chip: OnChip, cx: &mut Context<Self>) {
        self.on_chip = Some(on_chip);
        self.chip.set(None);
        cx.notify();
    }
}

impl Render for BorderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let session = self.session.read(cx);
        let (text, dot) = status(session, cx);
        let layout = self.layout;
        let scale = layout.scale.max(0.1);
        let origin = (layout.border.left, layout.border.top);
        let at = |screen: i32, origin: i32| px((screen - origin) as f32 / scale);

        let measured = self.chip.clone();
        let on_chip = self.on_chip.clone();
        let outer = layout.outer;
        div()
            .size_full()
            .when(cfg!(target_os = "windows"), |root| {
                root.bg(tokens.accent.solid)
            })
            .when(cfg!(target_os = "macos"), |root| {
                root.child(
                    div()
                        .absolute()
                        .left(at(outer.left, origin.0))
                        .top(at(outer.top, origin.1))
                        .w(px(outer.width() as f32 / scale))
                        .h(px(outer.height() as f32 / scale))
                        .border(px(BORDER as f32 / scale))
                        .border_color(tokens.accent.solid),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(at(layout.chip.x, origin.0))
                    .top(at(layout.chip.y, origin.1))
                    .on_children_prepainted(move |bounds, window, cx| {
                        let (Some(bounds), Some(on_chip)) = (bounds.first(), &on_chip) else {
                            return;
                        };
                        if measured.get() == Some(*bounds) {
                            return;
                        }
                        measured.set(Some(*bounds));
                        let screen = |value: Pixels, origin: i32| {
                            origin + (f32::from(value) * scale).round() as i32
                        };
                        on_chip(
                            Rect {
                                left: screen(bounds.left(), origin.0),
                                top: screen(bounds.top(), origin.1),
                                right: screen(bounds.right(), origin.0),
                                bottom: screen(bounds.bottom(), origin.1),
                            },
                            window,
                            cx,
                        );
                    })
                    // 窗口区域是矩形：状态条不能有圆角和投影，否则角上会露出强调色。
                    .child(
                        div()
                            .h(px(CHIP_HEIGHT))
                            .flex()
                            .items_center()
                            .gap(space(1.5))
                            .px(space(2.))
                            .bg(tokens.surface.overlay)
                            .kp_text(TextSize::Xs)
                            .text_color(tokens.text.primary)
                            .whitespace_nowrap()
                            .children(dot.map(|color| {
                                div().flex_none().size(px(6.)).rounded_full().bg(color)
                            }))
                            .child(text),
                    ),
            )
    }
}

/// 状态条的文字和前面的圆点。
fn status(session: &ScrollSession, cx: &App) -> (SharedString, Option<Hsla>) {
    let tokens = theme::semantic(cx);
    let strings = strings(cx);
    match session.status {
        Status::Stitching => ((strings.scroll_status)(session.frames).into(), None),
        Status::TooFast => (
            strings.scroll_too_fast.into(),
            Some(tokens.status.warning.solid),
        ),
        Status::Full => (
            strings.scroll_full.into(),
            Some(tokens.status.warning.solid),
        ),
        Status::Failed => (
            strings.capture_failed.into(),
            Some(tokens.status.danger.solid),
        ),
    }
}

pub struct ControlView {
    session: Entity<ScrollSession>,
    focus: FocusHandle,
}

impl ControlView {
    pub fn new(
        session: Entity<ScrollSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { session, focus }
    }

    fn button(&self, command: Command, enabled: bool, cx: &App) -> impl IntoElement {
        let strings = strings(cx);
        let auto = self.session.read(cx).auto;
        let id = ("scroll", command as usize);
        let button = match command {
            Command::Auto if auto => Button::icon(id, IconName::Pause, strings.stop),
            Command::Auto => Button::icon(id, IconName::Play, strings.auto_scroll),
            Command::Pin => Button::icon(id, IconName::PushPin, strings.pin),
            Command::Save => Button::icon(id, IconName::Download, strings.save),
            Command::Cancel => Button::icon(id, IconName::Close, strings.close),
            Command::Copy => Button::new(id, strings.copy)
                .primary()
                .with_icon(IconName::Copy),
        };
        let session = self.session.clone();
        button
            .disabled(!enabled)
            .on_click(move |_, _, cx| session.update(cx, |session, cx| session.run(command, cx)))
    }
}

impl Render for ControlView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let session = self.session.read(cx);
        let size = session.size;
        let has_image = size.is_some();
        let full = session.status == Status::Full;
        let preview = session
            .preview
            .as_ref()
            .zip(size)
            .map(|(preview, (width, _))| {
                // 长图一个像素在预览里的逻辑像素。
                let k = PREVIEW_WIDTH / width.max(1) as f32;
                let shown = preview.rows as f32 * k;
                let frame = (session.frame_height as f32 * k).min(shown);
                (preview.image.clone(), shown, frame)
            });
        let label = size.map(|(width, height)| format!("{width} × {height}"));

        div()
            .size_full()
            .track_focus(&self.focus)
            // macOS 没有键盘钩子：控制窗口被点过、成为 key window 后按键从这里来，没点过只能用按钮。
            // Windows 的控制窗口不激活，按键由钩子转发（`scroll::key`）。
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = match event.keystroke.key.as_str() {
                    "escape" => Key::Escape,
                    "enter" => Key::Enter,
                    "space" => Key::Space,
                    _ => return,
                };
                cx.stop_propagation();
                this.session.update(cx, |session, cx| session.key(key, cx));
            }))
            .flex()
            .flex_col()
            .items_center()
            .gap(space(1.5))
            .p(space(2.))
            .bg(tokens.surface.overlay)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(PREVIEW_WIDTH))
                    .h(px(PREVIEW_HEIGHT))
                    .overflow_hidden()
                    .bg(tokens.fill.subtle)
                    .when_some(preview, |preview_box, (image, shown, frame)| {
                        preview_box
                            .child(
                                img(ImageSource::Render(image))
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .w(px(PREVIEW_WIDTH))
                                    .h(px(shown))
                                    .object_fit(ObjectFit::Fill),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(shown - frame))
                                    .w(px(PREVIEW_WIDTH))
                                    .h(px(frame))
                                    .border_2()
                                    .border_color(tokens.accent.solid),
                            )
                    }),
            )
            .child(
                div()
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.text.secondary)
                    .child(label.unwrap_or_default()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space(0.5))
                    .child(self.button(Command::Auto, !full, cx))
                    .child(self.button(Command::Pin, has_image, cx))
                    .child(self.button(Command::Save, has_image, cx))
                    .child(self.button(Command::Cancel, true, cx))
                    .child(self.button(Command::Copy, has_image, cx)),
            )
    }
}
