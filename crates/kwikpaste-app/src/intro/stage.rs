//! 右侧舞台：桌面波纹、迷你剪贴板面板和按键。与「外观与布局」的实时预览同一套配色，内容全是
//! 固定示例。这里只按给定的进度画，时间由调用方掌握。

use gpui::{
    App, Background, Div, FontWeight, Hsla, IntoElement, ParentElement as _, PathBuilder,
    SharedString, Styled as _, canvas, div, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _, px, relative,
};
use kwikpaste_ui::theme::{self, px_rems as unit};
use kwikpaste_ui::{Icon, IconName};

use super::{faded, logo};
use crate::i18n::t;

/// 面板里示例卡片的数量。
pub const CARDS: usize = 3;
const PANEL_WIDTH: f32 = 312.;
const KEY_HEIGHT: f32 = 52.;
/// 键帽离底座的高度，按下时基本贴住。
const KEY_TRAVEL: f32 = 5.;

fn gradient(angle: f32, [start, end]: [Hsla; 2]) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(start, 0.),
        linear_color_stop(end, 1.),
    )
}

/// 桌面。`flow` 变化时波纹跟着流动。
pub fn desktop(flow: f32, cx: &App) -> Div {
    let colors = theme::components(cx).appearance_preview;
    div()
        .relative()
        .flex_1()
        .h_full()
        .overflow_hidden()
        .bg(gradient(120., colors.sky))
        .child(waves(flow, cx))
}

/// 一层波纹：起点高度、向右抬升、起伏幅度（都按舞台高度算）、舞台宽度里的周数、相位、流动快慢。
struct Wave {
    base: f32,
    rise: f32,
    swell: f32,
    cycles: f32,
    phase: f32,
    speed: f32,
}

const WAVES: [Wave; 4] = [
    Wave {
        base: 0.62,
        rise: 0.16,
        swell: 0.045,
        cycles: 0.72,
        phase: 0.4,
        speed: 1.,
    },
    Wave {
        base: 0.7,
        rise: 0.15,
        swell: 0.05,
        cycles: 0.86,
        phase: 2.1,
        speed: 1.35,
    },
    Wave {
        base: 0.86,
        rise: 0.24,
        swell: 0.04,
        cycles: 0.68,
        phase: 3.5,
        speed: 0.8,
    },
    Wave {
        base: 0.98,
        rise: 0.22,
        swell: 0.035,
        cycles: 0.94,
        phase: 5.2,
        speed: 1.15,
    },
];

fn waves(flow: f32, cx: &App) -> impl IntoElement + use<> {
    const SEGMENTS: usize = 40;

    let colors = theme::components(cx).appearance_preview;
    let fills = [gradient(74., colors.wave), gradient(158., colors.crest)];
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (index, wave) in WAVES.iter().enumerate() {
                let mut path = PathBuilder::fill();
                path.move_to(bounds.bottom_left());
                for step in 0..=SEGMENTS {
                    let x = step as f32 / SEGMENTS as f32;
                    let angle =
                        std::f32::consts::TAU * wave.cycles * x + wave.phase + flow * wave.speed;
                    let y = wave.base - wave.rise * x + wave.swell * angle.sin();
                    path.line_to(
                        bounds.origin + point(bounds.size.width * x, bounds.size.height * y),
                    );
                }
                path.line_to(bounds.bottom_right());
                path.close();
                match path.build() {
                    Ok(path) => window.paint_path(path, fills[index % 2]),
                    Err(error) => log::warn!("stage wave: {error}"),
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn glyph(name: IconName, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(unit(size)).color(color)
}

/// 舞台上的浮层：面板底、圆角、描边和阴影。
pub fn surface(width: f32, cx: &App) -> Div {
    let colors = theme::components(cx).appearance_preview;
    div()
        .flex()
        .flex_col()
        .w(unit(width))
        .rounded(unit(10.))
        .border_1()
        .border_color(colors.border)
        .bg(colors.panel)
        .shadow(theme::semantic(cx).shadow.overlay.to_vec())
}

/// 迷你剪贴板面板。`cards` 是每张卡片的不透明度和纵向偏移（设计像素）。
pub fn panel(cards: [(f32, f32); CARDS], rem: gpui::Pixels, cx: &App) -> Div {
    let s = theme::semantic(cx);
    let icons = [
        IconName::GroupFavorite,
        IconName::GroupText,
        IconName::GroupImage,
        IconName::Folder,
        IconName::Link,
    ];
    let header = div()
        .flex()
        .items_center()
        .gap(unit(14.))
        .px(unit(3.))
        .child(logo(17.))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .h(unit(26.))
                .gap(unit(6.))
                .px(unit(10.))
                .rounded_full()
                .bg(s.fill.subtle)
                .text_size(unit(12.))
                .text_color(s.text.muted)
                .child(glyph(IconName::Search, 14., s.text.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(t("clipboard:header.searchPlaceholder")),
                )
                .child(glyph(IconName::ListFilter, 15., s.text.muted)),
        )
        .child(glyph(IconName::PinWindow, 16., s.text.secondary));
    let groups = div()
        .flex()
        .items_center()
        .gap(unit(14.))
        .pt(unit(9.))
        .pb(unit(8.))
        .child(
            div()
                .size(unit(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(unit(5.))
                .bg(s.item.selected)
                .child(glyph(IconName::GroupAll, 15., s.text.primary)),
        )
        .children(icons.map(|icon| glyph(icon, 15., s.text.secondary)))
        .child(div().flex_1())
        .child(glyph(IconName::Plus, 16., s.text.secondary));

    surface(PANEL_WIDTH, cx)
        .p(unit(11.))
        .child(header)
        .child(groups)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(unit(2.))
                .children(cards.into_iter().enumerate().map(|(index, (alpha, dy))| {
                    faded(
                        card(index, cx),
                        alpha,
                        point(px(0.), unit(dy).to_pixels(rem)),
                    )
                })),
        )
}

fn card(index: usize, cx: &App) -> Div {
    let s = theme::semantic(cx);
    let (icon, color, kind, time) = match index {
        0 => (
            IconName::GroupText,
            s.status.warning.solid,
            t("preferences:livePreview.notes"),
            t("preferences:livePreview.now"),
        ),
        1 => (
            IconName::Globe,
            s.kinds.link,
            t("clipboard:types.url"),
            t("preferences:livePreview.earlier"),
        ),
        _ => (
            IconName::GroupImage,
            s.hues.purple_6,
            t("clipboard:types.image"),
            "10:42".into(),
        ),
    };
    let text = |text: SharedString| {
        div()
            .mt(unit(3.))
            .text_size(unit(13.))
            .line_height(unit(20.))
            .text_color(s.text.primary)
            .truncate()
            .child(text)
    };
    let body = match index {
        0 => text(t("preferences:livePreview.meeting")),
        1 => text("https://paste.fastthree.com".into()),
        _ => div()
            .mt(unit(6.))
            .h(unit(50.))
            .rounded(unit(5.))
            .bg(gradient(118., [s.hues.purple_6, s.hues.cyan_6]))
            .opacity(theme::components(cx).onboarding.image_opacity),
    };
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .px(unit(8.))
        .pt(unit(7.))
        .pb(unit(8.))
        .rounded(unit(6.))
        .when(index == 0, |card| card.bg(s.item.selected))
        .child(
            div()
                .flex()
                .items_center()
                .gap(unit(6.))
                .text_size(unit(11.5))
                .line_height(unit(16.))
                .text_color(s.text.muted)
                .child(glyph(icon, 14., color))
                .child(div().flex_1().min_w_0().truncate().child(kind))
                .child(time),
        )
        .child(body)
}

/// 别的软件的窗口：演示「在任何软件里按下」时垫在面板后面。
pub fn document(cx: &App) -> Div {
    let s = theme::semantic(cx);
    let line = |width: f32, top: f32| {
        div()
            .mt(unit(top))
            .h(unit(7.))
            .w(relative(width))
            .rounded_full()
            .bg(s.fill.default)
    };
    surface(372., cx)
        .h(unit(300.))
        .overflow_hidden()
        .child(div().h(unit(24.)).bg(s.fill.subtle))
        .child(
            div()
                .px(unit(26.))
                .pt(unit(14.))
                .child(line(0.44, 12.).h(unit(11.)))
                .children([0.92, 0.84, 0.88, 0.52].map(|width| line(width, 14.)))
                .child(line(0.9, 26.))
                .children([0.78, 0.86, 0.4].map(|width| line(width, 14.))),
        )
}

/// 一排键帽，`press` 为 1 时按到底。
pub fn keycaps(keys: Vec<SharedString>, press: f32, rem: gpui::Pixels, cx: &App) -> Div {
    let colors = theme::components(cx).appearance_preview;
    let s = theme::semantic(cx);
    let count = keys.len();
    let mut row = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(unit(12.))
        .text_size(unit(16.))
        .text_color(colors.caption);
    for (index, key) in keys.into_iter().enumerate() {
        let cap = div()
            .flex()
            .items_center()
            .justify_center()
            .h(unit(KEY_HEIGHT))
            .min_w(unit(58.))
            .px(unit(16.))
            .rounded(unit(9.))
            .bg(colors.key)
            .text_size(unit(17.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(s.text.primary)
            .child(key);
        let down = unit((KEY_TRAVEL - 1.) * press).to_pixels(rem);
        row = row
            .child(
                div()
                    .relative()
                    .h(unit(KEY_HEIGHT + KEY_TRAVEL))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(unit(KEY_HEIGHT))
                            .rounded(unit(9.))
                            .bg(colors.key_edge)
                            .shadow(s.shadow.overlay.to_vec()),
                    )
                    .child(faded(cap, 1., point(px(0.), down))),
            )
            .when(index + 1 < count, |row| row.child("+"));
    }
    row
}
