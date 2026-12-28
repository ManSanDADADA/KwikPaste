//! 两端安装窗口共用的部分：要说的话、收成进度条的主按钮、舞台上重新落下的卡片。

use std::time::Duration;

use gpui::{
    App, Div, ParentElement as _, SharedString, Styled as _, Window, div, point,
    prelude::FluentBuilder as _, px, relative, rems,
};
use kwikpaste_ui::motion::{Cascade, Feel, Spring, mix};
use kwikpaste_ui::theme::{self, StatusTokens, TextSize, px_rems as unit};
use kwikpaste_ui::{Icon, IconName, KpStyled as _};

use super::{FLOW, HANDOFF_FLOW, LIVELY, faded, stage};
use crate::i18n::{self, t, t_args};

/// 主按钮（也是进度条所在的那一行）的高度和离窗口底边的距离。
pub const ACTION_HEIGHT: f32 = 40.;
pub const ACTION_BOTTOM: f32 = 40.;
pub const BAR_HEIGHT: f32 = 6.;

pub const PROGRESS: Feel = Feel::new(0.65, 1.);
/// 等按钮收成进度条，进度再开始走。
pub const PROGRESS_DELAY: Duration = Duration::from_millis(260);
/// 进度条走到头要的时间；装完了也等它走完，不会一闪而过。
pub const PROGRESS_SETTLE: Duration = Duration::from_millis(1100);
/// 「已装好」停留多久。
pub const DONE_HOLD: Duration = Duration::from_millis(900);

/// 窗口里要展示的情况。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Fresh,
    Update { installed: String },
    Reinstall,
    Downgrade { installed: String },
}

impl Kind {
    /// 标题、说明和版本；`version` 是要装的版本。
    pub fn texts(&self, version: &str) -> (SharedString, SharedString, SharedString) {
        let versions = |installed: &str| SharedString::from(format!("{installed} → {version}"));
        match self {
            Self::Fresh => (
                t("common:setup.installTitle"),
                t("common:setup.installBody"),
                t_args("common:setup.version", &[("version", version)]),
            ),
            Self::Update { installed } => (
                t("common:setup.updateTitle"),
                t("common:setup.keepBody"),
                versions(installed),
            ),
            Self::Reinstall => (
                t("common:setup.reinstallTitle"),
                t("common:setup.keepBody"),
                t_args("common:setup.version", &[("version", version)]),
            ),
            Self::Downgrade { installed } => (
                t("common:setup.downgradeTitle"),
                t("common:setup.downgradeBody"),
                versions(installed),
            ),
        }
    }

    pub fn button(&self, version: &str) -> SharedString {
        match self {
            Self::Fresh => t("common:setup.install"),
            Self::Update { .. } => t_args("common:setup.updateButton", &[("version", version)]),
            Self::Reinstall => t("common:setup.reinstallButton"),
            Self::Downgrade { .. } => {
                t_args("common:setup.downgradeButton", &[("version", version)])
            }
        }
    }
}

/// 建平台、主题和系统语言，跑 GPUI 循环。
pub fn run(start: impl FnOnce(&mut App) + 'static) -> anyhow::Result<()> {
    let platform = crate::platform::create()?;
    let language = if kwikpaste_os::locale::system_locale()
        .is_some_and(|tag| tag.to_ascii_lowercase().starts_with("zh"))
    {
        i18n::Language::ZhCn
    } else {
        i18n::Language::EnUs
    };
    gpui::Application::with_platform(platform)
        .with_assets(kwikpaste_ui::Assets)
        .run(move |cx| {
            kwikpaste_ui::init(cx);
            i18n::set_language(language, cx);
            start(cx);
        });
    Ok(())
}

/// 主按钮和进度条之间的一帧，各项都是 0–1。
pub struct ActionBar {
    /// 0 是按钮，1 是进度条。
    pub bar: f32,
    /// 按钮让出的左半边。
    pub split: f32,
    pub progress: f32,
    pub done: f32,
}

impl ActionBar {
    pub fn render(&self, button: SharedString, status: SharedString, cx: &App) -> Div {
        let Self {
            bar,
            split,
            progress,
            done,
        } = *self;
        let tokens = theme::semantic(cx);
        let lerp = |from: f32, to: f32| from + (to - from) * bar;
        let radius = unit(lerp(8., BAR_HEIGHT / 2.));
        let color = mix(tokens.text.secondary, tokens.status.success.text, done);
        let shape = div()
            .absolute()
            .right_0()
            .left(relative(0.5 * split))
            .ml(unit(4. * split))
            .top(unit(lerp(0., ACTION_HEIGHT - BAR_HEIGHT)))
            .h(unit(lerp(ACTION_HEIGHT, BAR_HEIGHT)))
            .rounded(radius)
            .overflow_hidden()
            .bg(mix(tokens.accent.solid, tokens.fill.default, bar))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(relative(progress))
                    .rounded(radius)
                    .opacity(bar)
                    .bg(mix(tokens.accent.solid, tokens.status.success.solid, done)),
            )
            .child(
                div()
                    .kp_text(TextSize::Sm)
                    .whitespace_nowrap()
                    .text_color(tokens.text.on_accent)
                    .opacity((1. - bar * 3.).max(0.))
                    .child(button),
            );
        let caption = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(unit(BAR_HEIGHT + 10.))
            .flex()
            .items_center()
            .justify_between()
            .kp_text(TextSize::Sm)
            .text_color(color)
            .opacity(((bar - 0.5) * 2.).max(0.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(6.))
                    .when(done > 0., |label| {
                        label.child(
                            Icon::new(IconName::CircleCheck)
                                .size(rems(1.))
                                .scale(done)
                                .color(color),
                        )
                    })
                    .child(status),
            )
            .child(format!("{:.0}%", progress * 100.));
        div()
            .relative()
            .h(unit(ACTION_HEIGHT))
            .child(shape)
            .child(caption)
    }
}

/// 主按钮上方的提示：为什么没装成。
pub fn notice(text: SharedString, status: StatusTokens, icon: IconName) -> Div {
    div()
        .flex()
        .gap(unit(8.))
        .mb(unit(12.))
        .px(unit(12.))
        .py(unit(10.))
        .rounded(theme::radius::MD)
        .bg(status.subtle)
        .kp_text(TextSize::Xs)
        .line_height(unit(18.))
        .child(Icon::new(icon).size(rems(1.)).color(status.solid))
        .child(div().flex_1().min_w_0().child(text))
}

/// 右边的舞台：剪贴板面板和里面的卡片。
pub struct Deck {
    panel: Spring,
    cards: Cascade,
    /// 开始安装时先收走卡片，再一张张落回来。
    cleared: Spring,
    dealt: Option<Cascade>,
    pub flow: Spring,
}

impl Deck {
    pub fn new() -> Self {
        Self {
            panel: Spring::at(0., Feel::new(0.75, 0.82)),
            cards: Cascade::hidden(LIVELY, Duration::from_millis(80)),
            cleared: Spring::at(0., Feel::new(0.3, 1.)),
            dealt: None,
            flow: Spring::at(0., FLOW),
        }
    }

    pub fn play(&mut self, cx: &App) {
        self.panel.to_after(1., Duration::from_millis(80), cx);
        self.cards.play(Duration::from_millis(240), cx);
        self.flow.to(1., cx);
    }

    /// 开始安装：卡片重新落下，波纹流到首次引导接手的位置。
    pub fn deal(&mut self, cx: &App) {
        self.cleared.to(1., cx);
        let mut dealt = Cascade::hidden(LIVELY, Duration::from_millis(150));
        dealt.play(Duration::from_millis(230), cx);
        self.dealt = Some(dealt);
        self.flow.to(HANDOFF_FLOW, cx);
    }

    pub fn render(&mut self, window: &mut Window, cx: &App) -> Div {
        let rem = window.rem_size();
        let shown = self.panel.sample(window);
        let cleared = self.cleared.sample(window).clamp(0., 1.);
        let mut cards = [(0., 0.); stage::CARDS];
        for (index, card) in cards.iter_mut().enumerate() {
            // 重新落下时从最下面一张开始，最新的一张最后到。
            let dealt = self
                .dealt
                .as_ref()
                .map_or(0., |dealt| dealt.sample(stage::CARDS - 1 - index, window));
            *card = if dealt > 0. {
                (dealt, -16. * (1. - dealt))
            } else {
                let entered = self.cards.sample(index, window);
                (
                    entered * (1. - cleared),
                    16. * (1. - entered) - 8. * cleared,
                )
            };
        }
        stage::desktop(self.flow.sample(window), cx).child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(faded(
                    stage::panel(cards, rem, cx),
                    shown,
                    point(px(0.), unit(44.).to_pixels(rem) * (1. - shown)),
                )),
        )
    }
}
