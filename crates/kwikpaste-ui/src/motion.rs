//! 非循环的状态过渡。只在绘制期间取样，结束后不再请求帧。

use std::time::{Duration, Instant};

use gpui::{App, ElementId, Hsla, Rgba, Window};
use gpui_base::animation::cubic_bezier;

use crate::theme::motion;

/// 以主题的 CSS 缓动曲线将归一化时间映射到绘制进度。
pub fn ease_out(t: f32) -> f32 {
    let [x1, y1, x2, y2] = motion::EASE_OUT;
    cubic_bezier(x1, y1, x2, y2)(t)
}

/// 直接插值 sRGB 通道，避免中性色与彩色之间沿色相环绕行。
pub fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    if t <= 0. {
        return from;
    }
    if t >= 1. {
        return to;
    }
    let a = Rgba::from(from);
    let b = Rgba::from(to);
    a.blend(b.alpha(t)).alpha(a.a + (b.a - a.a) * t).into()
}

#[derive(Clone, Copy)]
pub struct Transition {
    target: bool,
    from: f32,
    start: Option<Instant>,
}

pub struct Sample {
    /// 缓动后的当前值，0 表示关闭，1 表示开启。
    pub value: f32,
    /// 本次过渡的线性时间，静止时为 1。
    pub phase: f32,
}

impl Transition {
    /// 首次出现直接取最终状态，不给已选中的按钮或重新进入视口的行补播动画。
    pub fn new(target: bool) -> Self {
        Self {
            target,
            from: f32::from(target),
            start: None,
        }
    }

    /// 反向时先取旧曲线在同一时刻的值，连点不会跳回端点。
    pub fn sample(&mut self, target: bool, now: Instant, duration: Duration) -> Sample {
        let end = f32::from(self.target);
        let phase = self.start.map_or(1., |start| {
            (now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()).min(1.)
        });
        let value = if phase >= 1. {
            self.start = None;
            end
        } else {
            self.from + (end - self.from) * ease_out(phase)
        };
        if target == self.target {
            return Sample { value, phase };
        }
        self.target = target;
        self.from = value;
        self.start = (value != f32::from(target) && !duration.is_zero()).then_some(now);
        if self.start.is_none() {
            return Sample {
                value: f32::from(target),
                phase: 1.,
            };
        }
        Sample { value, phase: 0. }
    }
}

/// 独立控件按 GPUI 元素路径保存过渡，移除控件或启用“减少动画”后不保留进度。
pub fn toggle(
    id: impl Into<ElementId>,
    active: bool,
    duration: Duration,
    window: &mut Window,
    cx: &App,
) -> f32 {
    if cx.reduce_motion() {
        return f32::from(active);
    }
    window.with_global_id(id.into(), |id, window| {
        window.with_element_state(id, |state: Option<Transition>, window| {
            let mut state = state.unwrap_or_else(|| Transition::new(active));
            let sample = state.sample(active, Instant::now(), duration);
            if sample.phase < 1. {
                window.request_animation_frame();
            }
            (sample.value, state)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_state_is_settled_and_interruption_is_continuous() {
        let start = Instant::now();
        let duration = motion::FAST;
        let mut state = Transition::new(true);
        assert_eq!(state.sample(true, start, duration).phase, 1.);
        assert_eq!(state.sample(false, start, duration).value, 1.);
        let midway = start + duration / 2;
        let value = state.sample(false, midway, duration).value;
        assert!(value > 0. && value < 0.5);
        assert_eq!(state.sample(true, midway, duration).value, value);
        let done = state.sample(true, midway + duration, duration);
        assert_eq!((done.value, done.phase), (1., 1.));
        assert!(state.start.is_none());
    }
}
