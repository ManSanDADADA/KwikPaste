//! 安装窗口和首次引导共用的界面：同样大小的固定窗口，左边操作、右边舞台（见 [`stage`]）。
//!
//! 两个窗口的第一页版心相同，装好后引导直接接在安装窗口的位置上。动效都走
//! [`kwikpaste_ui::motion`] 的弹簧：中途改主意时从当前画面接着走，静止后不再请求帧。

pub mod stage;

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, ImageSource, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderImage, SharedString, Styled as _, Window, WindowBounds,
    WindowOptions, div, img, point, px, size,
};
use kwikpaste_ui::motion::{Cascade, Feel, Shift, Spring, shift};
use kwikpaste_ui::theme::{self, TextSize, px_rems as unit};
use kwikpaste_ui::{KpStyled as _, TitleBar, kinsoku_wrap};

const WIDTH: f32 = 860.;
const HEIGHT: f32 = 580.;
/// 左栏宽度和左右留白；内容宽 [`CONTENT`]。
const LEFT: f32 = 400.;
pub const PADDING: f32 = 40.;
pub const CONTENT: f32 = LEFT - PADDING * 2.;

/// 第一页图标离窗口顶边的距离：安装窗口和首次引导相同，交接时图标不动。
pub const LOGO_TOP: f32 = 112.;
pub const LOGO_SIZE: f32 = 64.;
/// 图标图片四周留白，往左挪一点才和文字对齐。
pub const LOGO_INSET: f32 = -12.;
/// 装好时波纹流到的位置，首次引导从这里接着流。
pub const HANDOFF_FLOW: f32 = 1.9;

/// 换页时左栏内容横移的距离。
const TURN: f32 = 28.;
/// 入场：一项接一项。
pub const ENTER: Feel = Feel::new(0.55, 0.9);
pub const ENTER_STEP: Duration = Duration::from_millis(45);
/// 等旧页淡得差不多了新页再进来。
const ENTER_DELAY: Duration = Duration::from_millis(90);
const LEAVE: Feel = Feel::new(0.34, 1.);
/// 开关附属的行、提示出现和收起。
pub const GENTLE: Feel = Feel::new(0.42, 1.);
/// 舞台上的窗口、面板：略微越过再回来。
pub const LIVELY: Feel = Feel::new(0.55, 0.78);
/// 波纹随换页缓缓流动。
pub const FLOW: Feel = Feel::new(1.5, 1.);

/// 固定大小、居中的窗口。文字放大时窗口跟着放大，不超过屏幕。
pub fn window_options(title: SharedString, cx: &App) -> WindowOptions {
    let scale = theme::text_scale(cx);
    let mut wanted = size(px(WIDTH * scale), px(HEIGHT * scale));
    if let Some(display) = cx.primary_display() {
        let available = display.visible_bounds().size;
        wanted.width = wanted.width.min(available.width);
        wanted.height = wanted.height.min(available.height);
    }
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, wanted, cx))),
        titlebar: Some(kwikpaste_ui::titlebar_options(title)),
        focus: false,
        is_resizable: false,
        // 失去激活（例如弹出 UAC、唤起剪贴板面板）时动画也照样按屏幕刷新率走。
        inactive_frame_interval: None,
        ..Default::default()
    }
}

/// 整个窗口：左栏、舞台，窗口按钮盖在舞台上。
pub fn frame(left: Vec<AnyElement>, stage: Div, cx: &App) -> Div {
    let tokens = theme::semantic(cx);
    div()
        .size_full()
        .relative()
        .flex()
        .overflow_hidden()
        .bg(tokens.surface.panel)
        .text_color(tokens.text.primary)
        .child(
            div()
                .relative()
                .flex_none()
                .w(unit(LEFT))
                .h_full()
                .overflow_hidden()
                .children(left),
        )
        .child(stage)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .child(TitleBar::new().fixed_size()),
        )
}

/// 左栏的一页。离开时整页淡出并让向一侧，进来时内容逐项滑入；离开到一半又回来会原路返回。
pub struct Page {
    presence: Spring,
    items: Cascade,
    /// 整页让向哪边：-1 左，1 右。
    side: f32,
    /// 内容从哪边滑入。
    from: f32,
}

impl Page {
    /// 不在画面里。
    pub fn away() -> Self {
        Self {
            presence: Spring::at(0., LEAVE),
            items: Cascade::hidden(ENTER, ENTER_STEP),
            side: 1.,
            from: 0.,
        }
    }

    /// 打开窗口时的第一页：内容等窗口显示出来再入场（[`Self::play`]）。
    pub fn first() -> Self {
        Self {
            presence: Spring::at(1., LEAVE),
            ..Self::away()
        }
    }

    /// 第一页入场：从下往上。
    pub fn play(&mut self, cx: &App) {
        self.items.play(Duration::ZERO, cx);
    }

    pub fn enter(&mut self, from: f32, window: &Window, cx: &App) {
        if self.presence.sample(window) == 0. {
            self.presence = Spring::at(1., LEAVE);
            self.from = from;
            self.items.play(ENTER_DELAY, cx);
        } else {
            self.presence.to(1., cx);
        }
    }

    pub fn leave(&mut self, side: f32, cx: &App) {
        self.side = side;
        self.presence.to(0., cx);
    }

    /// 还在画面里（包括正在离开）。
    pub fn present(&mut self, window: &Window) -> bool {
        self.presence.target() > 0. || self.presence.sample(window) > 0.
    }

    /// 还没有离开过：显示的是打开窗口时的那一次。
    pub fn showing_first(&self) -> bool {
        self.from == 0.
    }

    /// 整页在画面里的程度，0–1。
    pub fn presence(&mut self, window: &Window) -> f32 {
        self.presence.sample(window).clamp(0., 1.)
    }

    /// 第 `index` 项，按入场进度淡入、滑入。
    pub fn item(&self, index: usize, child: Div, window: &Window) -> AnyElement {
        let t = self.items.sample(index, window);
        let rest = 1. - t;
        let offset = if self.from == 0. {
            point(px(0.), unit(18.).to_pixels(window.rem_size()) * rest)
        } else {
            point(
                unit(TURN).to_pixels(window.rem_size()) * (rest * self.from),
                px(0.),
            )
        };
        faded(child, t, offset).into_any_element()
    }

    /// 把一页的内容铺满左栏；不在画面里时为 `None`。
    pub fn layer(
        &mut self,
        window: &mut Window,
        content: impl FnOnce(&Self, &mut Window) -> Div,
    ) -> Option<AnyElement> {
        if !self.present(window) {
            return None;
        }
        let present = self.presence.sample(window);
        let page = content(self, window)
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .px(unit(PADDING))
            // 正在离开的页在下面，点击不会穿过去。
            .occlude();
        let away = unit(TURN).to_pixels(window.rem_size()) * ((1. - present) * self.side);
        Some(faded(page, present * present, point(away, px(0.))).into_any_element())
    }
}

/// 淡入淡出并整体挪动。
pub fn faded(child: Div, opacity: f32, offset: gpui::Point<gpui::Pixels>) -> Shift {
    shift(child.opacity(opacity.clamp(0., 1.)), offset)
}

/// 换主题或语言时，把换之前的画面叠在上面淡出，颜色和文字不会突然跳变。
pub struct Dissolve {
    image: Option<Arc<RenderImage>>,
    fade: Spring,
}

impl Dissolve {
    pub fn new() -> Self {
        Self {
            image: None,
            fade: Spring::at(0., Feel::new(0.6, 1.)),
        }
    }

    /// 在改设置之前调用。拿不到画面就直接切换。
    pub fn begin(&mut self, window: &mut Window, cx: &mut App) {
        if cx.reduce_motion() {
            return;
        }
        let mut pixels = match window.render_to_image() {
            Ok(pixels) => pixels,
            Err(error) => {
                log::warn!("the window could not be captured for the cross-fade: {error:#}");
                return;
            }
        };
        // GPUI 的图片是 BGRA；窗口底色不透明，读回来的 alpha 没有意义。
        for pixel in pixels.pixels_mut() {
            let [r, g, b, _] = pixel.0;
            pixel.0 = [b, g, r, u8::MAX];
        }
        self.end(window, cx);
        self.image = Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
        self.fade = Spring::at(1., Feel::new(0.6, 1.));
        // 设置要先落盘，新的颜色和文字晚几帧才到。
        self.fade.to_after(0., Duration::from_millis(60), cx);
    }

    fn end(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(image) = self.image.take() {
            cx.drop_image(image, Some(window));
        }
    }

    pub fn layer(&mut self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let opacity = self.fade.sample(window);
        if opacity == 0. {
            self.end(window, cx);
            return None;
        }
        let image = self.image.clone()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .opacity(opacity)
                .child(img(ImageSource::Render(image)).size_full())
                .into_any_element(),
        )
    }
}

pub fn logo(points: f32) -> gpui::Img {
    img(ImageSource::Image(crate::clipboard::view::app_logo()))
        .flex_none()
        .size(unit(points))
}

/// 第一页的大标题。
pub fn title(text: SharedString) -> Div {
    div()
        .text_size(unit(28.))
        .line_height(unit(36.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// 其余页的标题。
pub fn heading(text: SharedString) -> Div {
    div()
        .text_size(unit(20.))
        .line_height(unit(28.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// 标题下的一句说明，标点不落在行首。
pub fn lead(text: SharedString, window: &Window, cx: &App) -> Div {
    let rem = window.rem_size();
    div()
        .kp_text(TextSize::Sm)
        .line_height(unit(22.))
        .text_color(theme::semantic(cx).text.secondary)
        .child(kinsoku_wrap(
            &text,
            unit(CONTENT).to_pixels(rem),
            TextSize::Sm.font_size().to_pixels(rem),
            cx,
        ))
}
