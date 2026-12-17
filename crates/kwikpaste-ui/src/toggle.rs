//! 复选框、单选项与开关。都是受控组件：回调收到想要的新值，由调用方保存后重新渲染。
//!
//! 开关与复选框共用正文大小和禁用文字色，交互与动效由 gpui-component 负责。

use std::rc::Rc;

use gpui::{
    App, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_base::h_flex;
use gpui_component::{
    Disableable as _, Sizable as _, checkbox::Checkbox as KitCheckbox, radio::Radio as KitRadio,
    switch::Switch as KitSwitch,
};

use crate::{
    styled::KpStyled as _,
    theme::{self, TextSize, space},
};

type ChangeHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// 复选框：16 px 方框，文字 14 px。
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    checked: bool,
    disabled: bool,
    on_change: Option<ChangeHandler>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            accessibility_label: None,
            checked: false,
            disabled: false,
            on_change: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 没有可见文字时必须给读屏名称（例如多选列表里每行的勾选框）。
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        KitCheckbox::new(self.id)
            .checked(self.checked)
            .disabled(self.disabled)
            .kp_text(TextSize::Sm)
            .map(|checkbox| {
                if self.disabled {
                    checkbox.text_color(theme::semantic(cx).text.disabled)
                } else {
                    checkbox.cursor_pointer()
                }
            })
            .when_some(self.label, |checkbox, label| checkbox.label(label))
            .when_some(self.accessibility_label, |checkbox, label| {
                checkbox.accessibility_label(label)
            })
            .when_some(self.on_change, |checkbox, on_change| {
                checkbox.on_change(move |checked, window, cx| on_change(*checked, window, cx))
            })
    }
}

/// 开关：标准 36×20，紧凑 28×16。
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    checked: bool,
    disabled: bool,
    small: bool,
    on_change: Option<ChangeHandler>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            accessibility_label: None,
            checked: false,
            disabled: false,
            small: false,
            on_change: None,
        }
    }

    /// 开关右侧的文字，点它也会切换。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 没有可见文字时必须给读屏名称（偏好窗里用设置行标题）。
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let accessibility_label = self.accessibility_label.or_else(|| self.label.clone());
        let switch = KitSwitch::new(self.id.clone())
            .checked(checked)
            .color(theme::components(cx).switch.checked)
            .disabled(self.disabled)
            .when(!self.disabled, |switch| switch.cursor_pointer())
            .when(self.small, |switch| switch.small())
            .when_some(accessibility_label, |switch, label| {
                switch.accessibility_label(label)
            })
            .when_some(self.on_change.clone(), |switch, on_change| {
                switch.on_change(move |checked, window, cx| on_change(*checked, window, cx))
            });

        // gpui-component 的开关文字在默认尺寸下是 16 px，这里自己画 14 px 的文字。
        let Some(label) = self.label else {
            return switch.into_any_element();
        };
        let tokens = theme::semantic(cx);

        h_flex()
            .gap(space(2.))
            .items_center()
            .child(switch)
            .child(
                div()
                    .id((self.id, "label"))
                    .kp_text(TextSize::Sm)
                    .text_color(if self.disabled {
                        tokens.text.disabled
                    } else {
                        tokens.text.primary
                    })
                    .when(!self.disabled, |label| {
                        label.when_some(self.on_change, |label, on_change| {
                            label
                                .cursor_pointer()
                                .on_click(move |_, window, cx| on_change(!checked, window, cx))
                        })
                    })
                    .child(label),
            )
            .into_any_element()
    }
}

type SelectHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// 单选项：一组里由调用方决定哪个选中，点没选中的那个时回调。文字 14 px，同复选框。
#[derive(IntoElement)]
pub struct Radio {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    on_select: Option<SelectHandler>,
}

impl Radio {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked: false,
            disabled: false,
            on_select: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Radio {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        KitRadio::new(self.id)
            .checked(checked)
            .disabled(self.disabled)
            .kp_text(TextSize::Sm)
            .map(|radio| {
                if self.disabled {
                    radio.text_color(theme::semantic(cx).text.disabled)
                } else {
                    radio.cursor_pointer()
                }
            })
            .label(self.label)
            .when_some(self.on_select, |radio, on_select| {
                radio.on_click(move |_, window, cx| {
                    if !checked {
                        on_select(window, cx);
                    }
                })
            })
    }
}
