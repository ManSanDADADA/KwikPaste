//! 列表行的绘制反馈。状态跟随记录而非行号，离开渲染范围后由 GPUI 回收。

use std::{sync::Arc, time::Instant};

use gpui::{SharedString, Window};
use kwikpaste_ui::{
    motion::{Glide, Transition, ease_out},
    theme::motion,
};

use super::card::Visual;

struct RowTransitions {
    actions: Transition,
    favorite: Transition,
    image: Option<Transition>,
}

#[derive(Clone, Copy)]
pub(super) struct Effects {
    pub actions: f32,
    pub favorite: f32,
    pub star_scale: f32,
    pub image: f32,
    pub moving: bool,
}

impl Effects {
    pub fn settled(hovered: bool, favorite: bool) -> Self {
        Self {
            actions: f32::from(hovered),
            favorite: f32::from(favorite),
            star_scale: 1.,
            image: 1.,
            moving: false,
        }
    }

    /// 工具图标从左到右轻微放大。整排共享原有的 100 ms，不推迟命中或等待上一项结束。
    pub fn action_scale(self, index: usize) -> f32 {
        if self.actions >= 1. {
            return 1.;
        }
        let delay = index.min(5) as f32 * 0.13;
        let phase = ((self.actions - delay) / (1. - delay)).clamp(0., 1.);
        0.78 + 0.22 * phase
    }
}

/// 收藏只在进入时放大，峰值在 42%，取消时仅褪色。
fn star_scale(phase: f32) -> f32 {
    if phase >= 1. {
        return 1.;
    }
    let pop = if phase < 0.42 {
        ease_out(phase / 0.42)
    } else {
        1. - ease_out((phase - 0.42) / 0.58)
    };
    1. + 0.18 * pop
}

/// 同一列表的所有行共用渲染时钟，每帧至多申请一次重绘。
#[derive(Default)]
pub(super) struct RowAnimations {
    now: Option<Instant>,
    requested: bool,
    pub(super) highlight: Option<Glide>,
    pub(super) moving: bool,
}

impl RowAnimations {
    pub fn begin(&mut self, now: Instant, enabled: bool) {
        self.now = enabled.then_some(now);
        self.requested = false;
        self.moving = false;
    }

    /// 滚动、拖动或减少动画时跳过状态表；首帧命中图片缓存时不播入场。
    pub fn sample(
        &mut self,
        id: &Arc<str>,
        hovered: bool,
        favorite: bool,
        image: Option<&Visual>,
        window: &mut Window,
    ) -> Effects {
        let Some(now) = self.now else {
            return Effects::settled(hovered, favorite);
        };
        window.with_global_id(SharedString::from(id).into(), |id, window| {
            window.with_element_state(id, |state: Option<RowTransitions>, window| {
                let mut state = state.unwrap_or_else(|| RowTransitions {
                    actions: Transition::new(hovered),
                    favorite: Transition::new(favorite),
                    image: None,
                });
                let actions = state.actions.sample(hovered, now, motion::FAST);
                let star = state.favorite.sample(favorite, now, motion::SWITCH);
                let opacity = match image {
                    Some(Visual::Loading) => {
                        state.image = Some(Transition::new(false));
                        1.
                    }
                    Some(Visual::Ready(_)) => state
                        .image
                        .as_mut()
                        .map_or(1., |fade| fade.sample(true, now, motion::SWITCH).value),
                    _ => {
                        state.image = None;
                        1.
                    }
                };
                if !self.requested && (actions.phase < 1. || star.phase < 1. || opacity < 1.) {
                    self.requested = true;
                    window.request_animation_frame();
                }
                let effects = Effects {
                    moving: self.moving,
                    actions: actions.value,
                    favorite: star.value,
                    star_scale: if favorite { star_scale(star.phase) } else { 1. },
                    image: opacity,
                };
                (effects, state)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_share_the_original_deadline_and_resting_size() {
        let mut effects = Effects::settled(true, false);
        effects.actions = 0.5;
        assert!(effects.action_scale(0) > effects.action_scale(3));
        effects.actions = 1.;
        assert_eq!(effects.action_scale(30), 1.);
    }

    #[test]
    fn favorite_peaks_once_and_returns_to_original_size() {
        assert_eq!(star_scale(0.), 1.);
        assert!((star_scale(0.42) - 1.18).abs() < 0.0001);
        assert!(star_scale(0.25) < star_scale(0.42));
        assert!(star_scale(0.75) < star_scale(0.42));
        assert_eq!(star_scale(1.), 1.);
    }
}
