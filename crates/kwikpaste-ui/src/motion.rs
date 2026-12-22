//! 非循环的状态过渡。只在绘制期间取样，结束后不再请求帧。

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Axis, Bounds, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, ParentElement as _, Pixels, Point, Rgba,
    Styled as _, Window, canvas, div, point,
};
use gpui_base::animation::cubic_bezier;

use crate::theme::motion;

/// 入场只改变绘制，不挪动命中区域。按分组错开起点，组与组之间可以重叠。
#[derive(Default, Clone, Copy)]
pub struct Entrance(Option<Instant>);

impl Entrance {
    pub fn start(cx: &App) -> Self {
        Self((!cx.reduce_motion()).then(Instant::now))
    }

    /// 首组还在入场时，连续切页可复用原来的时钟。
    pub fn running(self) -> bool {
        self.0.is_some_and(|start| start.elapsed() < motion::FAST)
    }

    /// 按实际分组数量请求帧。只有一组时在第 100 ms 结束，不为空组继续绘制。
    pub fn sample<const N: usize>(self, window: &Window, cx: &App) -> [f32; N] {
        let Some(start) = self.0.filter(|_| !cx.reduce_motion()) else {
            return [1.; N];
        };
        let values = entrance_progress(start.elapsed());
        if values.last().is_some_and(|value| *value < 1.) {
            window.request_animation_frame();
        }
        values
    }
}

/// 同一帧只读一次时钟，未开始和已结束的分组直接取端点。
fn entrance_progress<const N: usize>(elapsed: Duration) -> [f32; N] {
    std::array::from_fn(|i| {
        let local = elapsed.saturating_sub(motion::STEP * i as u32);
        if local.is_zero() {
            return 0.;
        }
        if local >= motion::FAST {
            return 1.;
        }
        ease_out(local.as_secs_f32() / motion::FAST.as_secs_f32())
    })
}

/// 相邻选项间只移动同一块底色。目标改变时从当前画面接续，不给经过的项排队。
#[derive(Clone, Copy)]
pub struct Glide {
    index: usize,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    start: Instant,
    duration: Duration,
}

impl Glide {
    /// 读取这一帧的实际矩形，达到终点后返回精确布局值。
    pub fn position(self, now: Instant) -> Bounds<Pixels> {
        let elapsed = now.saturating_duration_since(self.start);
        if self.from == self.to || elapsed >= self.duration {
            return self.to;
        }
        let t = ease_out(elapsed.as_secs_f32() / self.duration.as_secs_f32());
        let mix = |a: Pixels, b: Pixels| a + (b - a) * t;
        Bounds::from_corners(
            point(
                mix(self.from.left(), self.to.left()),
                mix(self.from.top(), self.to.top()),
            ),
            point(
                mix(self.from.right(), self.to.right()),
                mix(self.from.bottom(), self.to.bottom()),
            ),
        )
    }

    /// 跨越多项、布局换行或同一项改变尺寸时立即对齐，避免高亮扫过无关内容。
    pub fn follow(
        previous: Option<Self>,
        index: usize,
        target: Bounds<Pixels>,
        axis: Axis,
        now: Instant,
    ) -> Self {
        let mut next = Self {
            index,
            from: target,
            to: target,
            start: now,
            duration: motion::FAST,
        };
        let Some(last) = previous else { return next };
        if last.index == index && last.to == target {
            return last;
        }
        let aligned = match axis {
            Axis::Horizontal => last.to.top() == target.top(),
            Axis::Vertical => last.to.left() == target.left(),
        };
        if aligned && last.index.abs_diff(index) == 1 {
            next.from = last.position(now);
            // 连续扫过或反向时缩短行程，底色不会一直追在指针后面。
            if next.from != last.to {
                next.duration = motion::FAST * 2 / 3;
            }
        }
        next
    }
}

/// 横排控件共用的底层指示器。只跟随相邻选项，滚动、换行和窗口变宽不触发位移。
/// 绝对定位的画布不参与子项排版、命中测试和键盘顺序。
pub fn indicator(
    id: impl Into<ElementId>,
    locate: impl Fn(&[Bounds<Pixels>], &mut Window, &mut App) -> Option<usize> + 'static,
    paint: impl Fn(Bounds<Pixels>, &mut Window, &App) + 'static,
) -> Div {
    let id = id.into();
    let fill = Rc::new(Cell::new(None));
    let painted = fill.clone();
    let layer = canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if let Some(current) = painted.get() {
                paint(current + bounds.origin, window, cx);
            }
        },
    )
    .absolute()
    .inset_0();

    div()
        .relative()
        .child(layer)
        .on_children_prepainted(move |children, window, cx| {
            fill.set(None);
            let Some((layer, options)) = children.split_first() else {
                return;
            };
            let Some(index) = locate(options, window, cx) else {
                return;
            };
            let Some(bounds) = options.get(index) else {
                return;
            };
            let target = *bounds - layer.origin;
            if cx.reduce_motion() || window.last_input_was_keyboard() {
                fill.set(Some(target));
                return;
            }
            window.with_global_id(id.clone(), |id, window| {
                window.with_element_state(id, |previous, window| {
                    let now = Instant::now();
                    let state = Glide::follow(previous, index, target, Axis::Horizontal, now);
                    let current = state.position(now);
                    if current != target {
                        window.request_animation_frame();
                    }
                    fill.set(Some(current));
                    ((), state)
                })
            });
        })
}

/// 以主题的 CSS 缓动曲线将归一化时间映射到绘制进度。
pub fn ease_out(t: f32) -> f32 {
    let [x1, y1, x2, y2] = motion::EASE_OUT;
    cubic_bezier(x1, y1, x2, y2)(t)
}

/// 弹簧的响应时间（秒，越小越快）和阻尼比（1 不回弹，小于 1 会略微越过终点再回来）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feel {
    pub response: f32,
    pub damping: f32,
}

impl Feel {
    pub const fn new(response: f32, damping: f32) -> Self {
        Self { response, damping }
    }

    /// 从偏移 `x0`、速度 `v0` 开始，`t` 秒后的偏移和速度（目标为 0）。按时间解析求值，
    /// 掉帧或刷新率不同都落在同一条曲线上。
    fn displacement(self, x0: f32, v0: f32, t: f32) -> (f32, f32) {
        let omega = std::f32::consts::TAU / self.response;
        if self.damping >= 1. {
            let slope = v0 + omega * x0;
            let decay = (-omega * t).exp();
            return (decay * (x0 + slope * t), decay * (v0 - omega * slope * t));
        }
        let rate = self.damping * omega;
        let swing = omega * (1. - self.damping * self.damping).sqrt();
        let b = (v0 + rate * x0) / swing;
        let (sin, cos) = (swing * t).sin_cos();
        let decay = (-rate * t).exp();
        (
            decay * (x0 * cos + b * sin),
            decay * ((swing * b - rate * x0) * cos - (rate * b + swing * x0) * sin),
        )
    }
}

/// 离终点这么近、也几乎不动了，就当作到了，不再请求帧。
fn at_rest((offset, velocity): (f32, f32)) -> bool {
    offset.abs() < 0.001 && velocity.abs() < 0.02
}

/// 0–1 上的弹簧。中途改目标时从当前位置带着当前速度接着走，连点、反向都不会跳。
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    feel: Feel,
    target: f32,
    /// 上次改目标那一刻相对目标的偏移和速度。
    offset: f32,
    velocity: f32,
    /// 静止时为 `None`；带延迟的起点在将来。
    start: Option<Instant>,
}

impl Spring {
    /// 静止在 `value`。
    pub fn at(value: f32, feel: Feel) -> Self {
        Self {
            feel,
            target: value,
            offset: 0.,
            velocity: 0.,
            start: None,
        }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// 朝新目标走；开启“减少动画”时直接到位。
    pub fn to(&mut self, target: f32, cx: &App) {
        self.to_after(target, Duration::ZERO, cx);
    }

    /// 等 `delay` 再动身。
    pub fn to_after(&mut self, target: f32, delay: Duration, cx: &App) {
        if cx.reduce_motion() {
            *self = Self::at(target, self.feel);
        } else {
            self.retarget(target, Instant::now(), delay);
        }
    }

    fn retarget(&mut self, target: f32, now: Instant, delay: Duration) {
        if target == self.target {
            return;
        }
        let (offset, velocity) = self.state(now);
        self.offset = self.target + offset - target;
        self.velocity = velocity;
        self.target = target;
        self.start = Some(now + delay);
    }

    fn state(&self, now: Instant) -> (f32, f32) {
        self.start.map_or((0., 0.), |start| {
            let t = now.saturating_duration_since(start).as_secs_f32();
            self.feel.displacement(self.offset, self.velocity, t)
        })
    }

    /// 这一帧的值；还在动就请求下一帧。
    pub fn sample(&mut self, window: &Window) -> f32 {
        let state = self.state(Instant::now());
        if self.start.is_none() || at_rest(state) {
            self.start = None;
            return self.target;
        }
        window.request_animation_frame();
        self.target + state.0
    }
}

/// 一组内容依次入场：每一项走同一条弹簧，后一项晚一点动身。
#[derive(Clone, Copy, Debug)]
pub struct Cascade {
    feel: Feel,
    step: Duration,
    state: CascadeState,
}

#[derive(Clone, Copy, Debug)]
enum CascadeState {
    Hidden,
    Playing(Instant),
    Shown,
}

impl Cascade {
    /// 还没入场。
    pub fn hidden(feel: Feel, step: Duration) -> Self {
        Self {
            feel,
            step,
            state: CascadeState::Hidden,
        }
    }

    /// 从头播放。
    pub fn play(&mut self, delay: Duration, cx: &App) {
        self.state = if cx.reduce_motion() {
            CascadeState::Shown
        } else {
            CascadeState::Playing(Instant::now() + delay)
        };
    }

    /// 第 `index` 项这一帧的入场进度，0 是还没出现。
    pub fn sample(&self, index: usize, window: &Window) -> f32 {
        let start = match self.state {
            CascadeState::Hidden => return 0.,
            CascadeState::Shown => return 1.,
            CascadeState::Playing(start) => start + self.step * index as u32,
        };
        let t = Instant::now()
            .saturating_duration_since(start)
            .as_secs_f32();
        let state = self.feel.displacement(-1., 0., t);
        if at_rest(state) {
            return 1.;
        }
        window.request_animation_frame();
        1. + state.0
    }
}

/// 只在绘制时整体挪动子元素：不重新排版，按整像素移动，里面的文字和边线不会各自抖动。
pub struct Shift {
    child: AnyElement,
    offset: Point<Pixels>,
}

pub fn shift(child: impl IntoElement, offset: Point<Pixels>) -> Shift {
    Shift {
        child: child.into_any_element(),
        offset,
    }
}

impl IntoElement for Shift {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Shift {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let offset = point(
            window.pixel_snap(self.offset.x),
            window.pixel_snap(self.offset.y),
        );
        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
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
    fn entrance_staggers_groups_and_finishes_at_their_deadlines() {
        assert_eq!(entrance_progress::<3>(Duration::ZERO), [0.; 3]);
        let [first, second, last] = entrance_progress(motion::STEP * 2);
        assert!(first > second && second > last && last == 0.);
        assert_eq!(entrance_progress::<1>(motion::FAST), [1.]);
        assert_eq!(
            entrance_progress::<3>(motion::FAST + motion::STEP * 2),
            [1.; 3]
        );
    }

    #[test]
    fn highlight_retargets_from_current_bounds_and_skips_distant_rows() {
        let row = |y: f32, h: f32| {
            Bounds::from_corners(
                point(gpui::px(0.), gpui::px(y)),
                point(gpui::px(320.), gpui::px(y + h)),
            )
        };
        let (first, next) = (row(0., 60.), row(66., 98.));
        let start = Instant::now();
        let a = Glide::follow(None, 0, first, Axis::Vertical, start);
        let b = Glide::follow(Some(a), 1, next, Axis::Vertical, start);
        assert_eq!(b.position(start), first);
        let mid = start + motion::FAST / 3;
        let pos = b.position(mid);
        assert!(pos.top() > first.top() && pos.top() < next.top());
        assert!(pos.size.height > first.size.height && pos.size.height < next.size.height);
        let back = Glide::follow(Some(b), 0, first, Axis::Vertical, mid);
        assert_eq!(back.position(mid), pos);
        assert_eq!(back.position(start + motion::FAST), first);
        let far = row(310., 32.);
        assert_eq!(
            Glide::follow(Some(b), 4, far, Axis::Vertical, mid).position(mid),
            far
        );
        assert_eq!(
            Glide::follow(Some(a), 1, next, Axis::Horizontal, mid).position(mid),
            next
        );
        assert_eq!(
            Glide::follow(Some(a), 0, next, Axis::Vertical, mid).position(mid),
            next
        );
    }

    #[test]
    fn spring_keeps_position_and_speed_when_the_target_changes() {
        let start = Instant::now();
        let mut spring = Spring::at(0., Feel::new(0.5, 0.8));
        spring.retarget(1., start, Duration::ZERO);
        assert_eq!(spring.target + spring.state(start).0, 0.);

        let turn = start + Duration::from_millis(120);
        let (offset, velocity) = spring.state(turn);
        let value = spring.target + offset;
        assert!(value > 0. && value < 1. && velocity > 0.);
        spring.retarget(0., turn, Duration::ZERO);
        let after = spring.state(turn);
        assert!((spring.target + after.0 - value).abs() < 1e-5);
        assert!((after.1 - velocity).abs() < 1e-3);
        assert!(at_rest(spring.state(turn + Duration::from_secs(3))));
    }

    #[test]
    fn spring_velocity_matches_the_curve() {
        for feel in [Feel::new(0.5, 1.), Feel::new(0.6, 0.8)] {
            let h = 0.001;
            for t in [0.02, 0.1, 0.3] {
                let (before, _) = feel.displacement(-1., 2., t - h);
                let (after, _) = feel.displacement(-1., 2., t + h);
                let (_, velocity) = feel.displacement(-1., 2., t);
                assert!((velocity - (after - before) / (2. * h)).abs() < 0.05);
            }
        }
    }

    #[test]
    fn delayed_spring_waits_in_place() {
        let start = Instant::now();
        let mut spring = Spring::at(0., Feel::new(0.4, 1.));
        spring.retarget(1., start, Duration::from_millis(200));
        assert_eq!(spring.state(start + Duration::from_millis(200)), (-1., 0.));
        assert!(spring.state(start + Duration::from_millis(260)).0 > -1.);
    }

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
