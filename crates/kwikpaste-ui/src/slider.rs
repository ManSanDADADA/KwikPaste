//! 整数滑块：拖动时只更新显示，松手时提交，避免每次鼠标移动都写设置文件。

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Rems, RenderOnce, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::slider::{Slider as KitSlider, SliderEvent, SliderState as KitSliderState};

/// 由视图长期持有的整数滑块状态；上游组件类型不穿透隔离层。
#[derive(Clone)]
pub struct SliderState {
    state: Entity<KitSliderState>,
    min: u8,
    max: u8,
}

impl SliderState {
    pub fn new(value: u8, min: u8, max: u8, cx: &mut App) -> Self {
        let max = max.max(min);
        let state = cx.new(|_| {
            KitSliderState::new()
                .min(f32::from(min))
                .max(f32::from(max))
                .step(1.0)
                .default_value(f32::from(value.clamp(min, max)))
        });
        Self { state, min, max }
    }

    pub fn value(&self, cx: &App) -> u8 {
        integer_value(self.state.read(cx).value().end(), self.min, self.max)
    }

    /// 外部设置更新时同步滑块，不触发用户提交。
    pub fn set_value(&self, value: u8, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| {
            state.set_value(f32::from(value.clamp(self.min, self.max)), window, cx);
        });
    }

    /// 拖动事件只用于更新显示；返回的订阅须由视图保存。
    pub fn on_change<V: 'static>(
        &self,
        cx: &mut Context<V>,
        handler: impl Fn(&mut V, &mut Context<V>) + 'static,
    ) -> Subscription {
        cx.subscribe(&self.state, move |view, _, event: &SliderEvent, cx| {
            if matches!(event, SliderEvent::Change(_)) {
                handler(view, cx);
            }
        })
    }

    /// 松手时只提交一次最终整数值，包含拖到控件外再松手的路径。
    pub fn on_commit<V: 'static>(
        &self,
        cx: &mut Context<V>,
        handler: impl Fn(&mut V, u8, &mut Context<V>) + 'static,
    ) -> Subscription {
        let (min, max) = (self.min, self.max);
        cx.subscribe(&self.state, move |view, _, event: &SliderEvent, cx| {
            if let SliderEvent::Release(value) = event {
                handler(view, integer_value(value.end(), min, max), cx);
            }
        })
    }
}

/// 只允许范围内的整数；异常浮点值也不能传到设置模型。
fn integer_value(value: f32, min: u8, max: u8) -> u8 {
    (value.round() as u8).clamp(min, max.max(min))
}

/// 水平滑块，使用组件主题的轨道与手柄颜色。
#[derive(IntoElement)]
pub struct Slider {
    state: SliderState,
    width: Rems,
    disabled: bool,
    accessibility_label: SharedString,
}

impl Slider {
    pub fn new(state: &SliderState) -> Self {
        Self {
            state: state.clone(),
            width: gpui::rems(10.),
            disabled: false,
            accessibility_label: SharedString::default(),
        }
    }

    pub fn width(mut self, width: Rems) -> Self {
        self.width = width;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = label.into();
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.clone();
        let tokens = crate::theme::semantic(cx);
        div()
            .id(("integer-slider", self.state.state.entity_id()))
            .role(Role::Slider)
            .aria_label(self.accessibility_label)
            .aria_numeric_value(f64::from(self.state.value(cx)))
            .aria_numeric_value_step(1.)
            .when(!self.disabled, |element| {
                element
                    .tab_index(0)
                    .focus_visible(|style| style.bg(tokens.accent.subtle))
                    .on_key_down(move |event, window, cx| {
                        let key = &event.keystroke;
                        if key.modifiers.control || key.modifiers.platform || key.modifiers.alt {
                            return;
                        }
                        let before = state.value(cx);
                        let Some(next) = adjusted_value(
                            before,
                            &key.key,
                            key.modifiers.shift,
                            state.min,
                            state.max,
                        ) else {
                            return;
                        };
                        cx.stop_propagation();
                        window.prevent_default();
                        if next != before {
                            state.state.update(cx, |inner, cx| {
                                inner.set_value(f32::from(next), window, cx);
                                cx.emit(SliderEvent::Release(inner.value()));
                            });
                        }
                    })
            })
            .w(self.width)
            .max_w_full()
            .child(KitSlider::new(&self.state.state).disabled(self.disabled))
    }
}

/// 方向键微调，Shift 加速。键盘和鼠标松手共用同一条提交路径。
fn adjusted_value(value: u8, key: &str, shift: bool, min: u8, max: u8) -> Option<u8> {
    let step = if shift { 5 } else { 1 };
    Some(match key {
        "left" | "down" => value.saturating_sub(step).max(min),
        "right" | "up" => value.saturating_add(step).min(max),
        "home" => min,
        "end" => max,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{adjusted_value, integer_value};

    #[test]
    fn keyboard_steps_never_cross_the_pane_limits() {
        assert_eq!(adjusted_value(64, "right", false, 30, 70), Some(65));
        assert_eq!(adjusted_value(66, "right", true, 30, 70), Some(70));
        assert_eq!(adjusted_value(32, "left", true, 30, 70), Some(30));
        assert_eq!(adjusted_value(54, "home", false, 30, 70), Some(30));
        assert_eq!(adjusted_value(54, "tab", false, 30, 70), None);
    }

    #[test]
    fn slider_values_are_rounded_and_clamped() {
        assert_eq!(integer_value(80.1, 0, 100), 80);
        assert_eq!(integer_value(80.6, 0, 100), 81);
        assert_eq!(integer_value(-1.0, 0, 100), 0);
        assert_eq!(integer_value(255.0, 0, 100), 100);
        assert_eq!(integer_value(f32::NAN, 0, 100), 0);
    }
}
