//! 确认框：图标、标题、说明和操作区，危险操作的图标与确定按钮使用警示色。
//!
//! 外壳用 gpui-component 的 Dialog（遮罩、Esc、Enter、焦点陷阱），内容和按钮自己画。

use futures::channel::oneshot;
use gpui::{
    App, Div, IntoElement, ParentElement as _, Rems, RenderOnce, SharedString, Styled as _, Window,
    div, prelude::FluentBuilder as _, rems,
};
use gpui_base::{h_flex, v_flex};
use gpui_component::WindowExt as _;

use crate::{
    Icon, IconName,
    button::Button,
    dialog::{Answer, DIALOG_GAP, DIALOG_PADDING, dialog_actions, dialog_frame, dialog_width},
    kinsoku::kinsoku_wrap,
    strings::ui_strings,
    styled::KpStyled as _,
    theme::{self, TextSize, space},
};

/// 确认框的内容。
#[derive(Clone, Debug)]
pub struct ConfirmSpec {
    title: SharedString,
    content: Option<SharedString>,
    ok_text: Option<SharedString>,
    cancel_text: Option<SharedString>,
    danger: bool,
}

impl ConfirmSpec {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            content: None,
            ok_text: None,
            cancel_text: None,
            danger: false,
        }
    }

    pub fn content(mut self, content: impl Into<SharedString>) -> Self {
        self.content = Some(content.into());
        self
    }

    /// 确定按钮文字；不给时用注入的默认文案（`UiStrings::ok`）。
    pub fn ok_text(mut self, text: impl Into<SharedString>) -> Self {
        self.ok_text = Some(text.into());
        self
    }

    /// 取消按钮文字；不给时用注入的默认文案（`UiStrings::cancel`）。
    pub fn cancel_text(mut self, text: impl Into<SharedString>) -> Self {
        self.cancel_text = Some(text.into());
        self
    }

    /// 危险操作：确定按钮为红色（antd `okButtonProps: { danger: true }`）。
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// 打开确认框。确定得到 `true`；取消、Esc 得到 `false`；窗口关闭时接收端收到取消错误。
///
/// ```ignore
/// let answer = kwikpaste_ui::confirm(spec, window, cx);
/// cx.spawn(async move |_, _| if answer.await.unwrap_or(false) { /* 执行 */ }).detach();
/// ```
pub fn confirm(spec: ConfirmSpec, window: &mut Window, cx: &mut App) -> oneshot::Receiver<bool> {
    let (answer, receiver) = Answer::channel();
    let entrance = crate::motion::Entrance::start(cx);

    window.open_dialog(cx, move |dialog, window, cx| {
        let strings = ui_strings(cx);
        let body = ConfirmBody {
            spec: spec.clone(),
            ok_text: spec.ok_text.clone().unwrap_or(strings.ok),
            cancel_text: spec.cancel_text.clone().unwrap_or(strings.cancel),
            answer: Some(answer.clone()),
        };
        let on_ok = answer.clone();
        let on_cancel = answer.clone();

        // 保留独立操作区，较长的确认说明不会把按钮挤到可见区域外。
        let [_, _, buttons] = entrance.sample(window, cx);
        let fade = theme::components(cx).entrance.confirm_actions;
        dialog_frame(dialog, dialog_width(CONFIRM_WIDTH, window), cx)
            .footer(
                body.actions()
                    .when(buttons < 1., |row| row.opacity(fade.at(buttons))),
            )
            .content(move |content, window, cx| content.child(body.message(window, cx)))
            .on_ok(move |_, _, _| {
                on_ok.send(true);
                true
            })
            .on_cancel(move |_, _, _| {
                on_cancel.send(false);
                true
            })
    });

    receiver
}

/// 确认框的内容与按钮。组件展示时 `answer` 为空，按钮不做事。
#[derive(Clone, IntoElement)]
pub struct ConfirmBody {
    spec: ConfirmSpec,
    ok_text: SharedString,
    cancel_text: SharedString,
    answer: Option<Answer>,
}

impl ConfirmBody {
    /// 静态展示（组件展示窗用）。
    pub fn preview(spec: ConfirmSpec, cx: &App) -> Self {
        let strings = ui_strings(cx);

        Self {
            ok_text: spec.ok_text.clone().unwrap_or(strings.ok),
            cancel_text: spec.cancel_text.clone().unwrap_or(strings.cancel),
            spec,
            answer: None,
        }
    }
}

const CONFIRM_WIDTH: Rems = rems(26.);
const ICON_SIZE: Rems = space(5.);
const ICON_GAP: Rems = space(2.5);

impl ConfirmBody {
    /// 图标、标题和说明在同一行内排成两列；中文避头尾计算扣除边距与图标列。
    fn message(&self, window: &Window, cx: &App) -> Div {
        let tokens = theme::semantic(cx);
        let rem_size = window.rem_size();
        let width = dialog_width(CONFIRM_WIDTH, window)
            - DIALOG_PADDING.to_pixels(rem_size) * 2.
            - ICON_SIZE.to_pixels(rem_size)
            - ICON_GAP.to_pixels(rem_size);
        let content = self.spec.content.as_ref().map(|content| {
            kinsoku_wrap(
                content,
                width,
                TextSize::Sm.font_size().to_pixels(rem_size),
                cx,
            )
        });
        let (icon, status) = if self.spec.danger {
            (IconName::TriangleAlert, tokens.status.danger)
        } else {
            (IconName::Info, tokens.status.info)
        };

        h_flex()
            .items_start()
            .gap(ICON_GAP)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .mt(space(0.5))
                    .child(Icon::new(icon).size(ICON_SIZE).color(status.text)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(space(1.5))
                    .child(
                        div()
                            .kp_text(TextSize::Base)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(tokens.text.primary)
                            .child(self.spec.title.clone()),
                    )
                    .children(content.map(|content| {
                        div()
                            .kp_text(TextSize::Sm)
                            .line_height(rems(1.375))
                            .text_color(tokens.text.secondary)
                            .child(content)
                    })),
            )
    }

    /// 组件展示与实际对话框共用同一套按钮，展示时没有应答通道。
    fn actions(&self) -> Div {
        let ok_answer = self.answer.clone();
        let cancel_answer = self.answer.clone();
        let ok = Button::new("kp-confirm-ok", self.ok_text.clone())
            .kind(if self.spec.danger {
                crate::ButtonKind::Danger
            } else {
                crate::ButtonKind::Primary
            })
            .on_click(move |_, window, cx| {
                if let Some(answer) = &ok_answer {
                    answer.send(true);
                    window.close_dialog(cx);
                }
            });
        let cancel = Button::new("kp-confirm-cancel", self.cancel_text.clone()).on_click(
            move |_, window, cx| {
                if let Some(answer) = &cancel_answer {
                    answer.send(false);
                    window.close_dialog(cx);
                }
            },
        );

        dialog_actions().child(cancel).child(ok)
    }
}

impl RenderOnce for ConfirmBody {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        v_flex()
            .gap(DIALOG_GAP)
            .child(self.message(window, cx))
            .child(self.actions())
    }
}
