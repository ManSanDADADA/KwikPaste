//! macOS 的安装窗口：从磁盘映像里直接打开快贴时先出现它，点一下装进「应用程序」并打开装好的那一份。
//! 画面和 Windows 的安装窗口相同（见 [`crate::intro::install`]），没有安装选项。拖进「应用程序」、
//! Homebrew 安装和应用内更新都不经过这里。

use std::cmp::Ordering;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div, point, prelude::FluentBuilder as _, px, rems,
};
use kwikpaste_os::mac::install::{self, Bundle};
use kwikpaste_ui::motion::{Cascade, Spring};
use kwikpaste_ui::theme::{self, TextSize, px_rems as unit};
use kwikpaste_ui::{Button, ButtonSize, Icon, IconName, KpStyled as _};

use crate::i18n::t;
use crate::intro::install::{
    ACTION_BOTTOM, ACTION_HEIGHT, ActionBar, DONE_HOLD, Deck, Kind, PROGRESS, PROGRESS_DELAY,
    PROGRESS_SETTLE, notice,
};
use crate::intro::{self, Page, faded};

/// 复制时没有进度可读，先走到这里等它完成。
const COPYING: f32 = 0.8;

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Choose,
    Installing,
    Done,
    Failed,
}

struct SetupView {
    bundle: Arc<Bundle>,
    destination: PathBuf,
    kind: Kind,
    stage: Stage,
    /// 没装成的原因；淡出期间仍要画，所以不清空。
    message: SharedString,
    page: Page,
    /// 安装位置和主按钮的入场。
    entrance: Cascade,
    /// 0 是按钮，1 是进度条。
    bar: Spring,
    progress: Spring,
    done: Spring,
    notice: Spring,
    deck: Deck,
}

/// 不带参数、从只读的卷上打开时运行安装窗口，窗口关掉后返回 `true`。
pub fn run_if_needed() -> anyhow::Result<bool> {
    if std::env::args_os().len() > 1 {
        return Ok(false);
    }
    let Some(bundle) = install::needs_installing() else {
        return Ok(false);
    };
    let destination = install::destination(&bundle)?;
    let kind = kind_of(install::installed(&destination), &bundle.version);
    intro::install::run(move |cx| open(bundle, destination, kind, cx))?;
    Ok(true)
}

fn kind_of(installed: Option<Bundle>, version: &str) -> Kind {
    let Some(Bundle {
        version: installed, ..
    }) = installed
    else {
        return Kind::Fresh;
    };
    let parse = |text: &str| semver::Version::parse(text).ok();
    match parse(&installed).cmp(&parse(version)) {
        Ordering::Less => Kind::Update { installed },
        Ordering::Equal => Kind::Reinstall,
        Ordering::Greater => Kind::Downgrade { installed },
    }
}

fn open(bundle: Bundle, destination: PathBuf, kind: Kind, cx: &mut App) {
    let options = intro::window_options(t("common:setup.windowTitle"), cx);
    let opened = crate::platform::open_window(options, cx, move |window, cx| {
        let view = cx.new(|_| SetupView::new(bundle, destination, kind));
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let idle = weak
                .update(cx, |view, _| {
                    matches!(view.stage, Stage::Choose | Stage::Failed)
                })
                .unwrap_or(true);
            if idle {
                cx.quit();
            }
            idle
        });
        crate::preferences::view::bring_window_to_front(window, cx);
        view.update(cx, |view, cx| view.begin(cx));
        view
    });
    if let Err(error) = opened {
        log::error!("the setup window could not be opened: {error:#}");
        cx.quit();
    }
}

impl SetupView {
    fn new(bundle: Bundle, destination: PathBuf, kind: Kind) -> Self {
        let gentle = || Spring::at(0., intro::GENTLE);
        Self {
            bundle: Arc::new(bundle),
            destination,
            kind,
            stage: Stage::Choose,
            message: SharedString::default(),
            page: Page::first(),
            entrance: Cascade::hidden(intro::ENTER, intro::ENTER_STEP),
            bar: gentle(),
            progress: Spring::at(0., PROGRESS),
            done: gentle(),
            notice: gentle(),
            deck: Deck::new(),
        }
    }

    fn begin(&mut self, cx: &mut Context<Self>) {
        self.page.play(cx);
        self.entrance.play(Duration::ZERO, cx);
        self.deck.play(cx);
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Installing;
        self.progress = Spring::at(0., PROGRESS);
        self.progress.to_after(COPYING, PROGRESS_DELAY, cx);
        self.bar.to(1., cx);
        self.notice.to(0., cx);
        self.deck.deal(cx);
        cx.notify();

        let (bundle, destination) = (self.bundle.clone(), self.destination.clone());
        cx.spawn(async move |view, cx| {
            let executor = cx.background_executor().clone();
            let target = destination.clone();
            let installed = executor
                .spawn(async move { install::install(&bundle, &target) })
                .await;
            if let Err(error) = installed {
                let _ = view.update(cx, |view, cx| view.fail(&error, cx));
                return;
            }
            let _ = view.update(cx, |view, cx| {
                view.progress.to(1., cx);
                cx.notify();
            });
            executor.timer(PROGRESS_SETTLE).await;
            let _ = view.update(cx, |view, cx| {
                view.stage = Stage::Done;
                view.done.to(1., cx);
                cx.notify();
            });
            let launched = executor
                .spawn(async move { install::launch(&destination) })
                .await;
            if let Err(error) = launched {
                let _ = view.update(cx, |view, cx| view.fail(&error, cx));
                return;
            }
            executor.timer(DONE_HOLD).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn fail(&mut self, error: &io::Error, cx: &mut Context<Self>) {
        self.message = if error.kind() == io::ErrorKind::ResourceBusy {
            t("common:setup.stillRunningMac")
        } else {
            error.to_string().into()
        };
        self.stage = Stage::Failed;
        self.bar.to(0., cx);
        self.done.to(0., cx);
        self.notice.to(1., cx);
        cx.notify();
    }

    fn button_label(&self) -> SharedString {
        if self.stage == Stage::Failed {
            t("common:setup.retry")
        } else {
            self.kind.button(&self.bundle.version)
        }
    }

    fn render_page(&mut self, window: &mut Window, cx: &App) -> Option<AnyElement> {
        let muted = theme::semantic(cx).text.muted;
        let (title, body, version) = self.kind.texts(&self.bundle.version);
        self.page.layer(window, |page, window| {
            let logo = div()
                .ml(unit(intro::LOGO_INSET))
                .child(intro::logo(intro::LOGO_SIZE));
            let version = div()
                .mt(unit(10.))
                .kp_text(TextSize::Sm)
                .text_color(muted)
                .child(version);
            div()
                .pt(unit(intro::LOGO_TOP))
                .child(page.item(0, logo, window))
                .child(page.item(1, intro::title(title).mt(unit(20.)), window))
                .child(page.item(2, intro::lead(body, window, cx).mt(unit(8.)), window))
                .child(page.item(3, version, window))
        })
    }

    fn render_where(&self, cx: &App) -> Div {
        div()
            .flex()
            .items_center()
            .gap(unit(8.))
            .h(unit(24.))
            .mb(unit(10.))
            .kp_text(TextSize::Xs)
            .text_color(theme::semantic(cx).text.muted)
            .child(Icon::new(IconName::Folder).size(rems(0.875)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.destination.display().to_string()),
            )
    }

    fn render_action(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bar = self.bar.sample(window).clamp(0., 1.);
        // 静止时用真正的按钮，过渡中画一块形状相同的底。
        if bar == 0. && matches!(self.stage, Stage::Choose | Stage::Failed) {
            return div().h(unit(ACTION_HEIGHT)).child(
                Button::new("setup-install", self.button_label())
                    .size(ButtonSize::Large)
                    .full_width()
                    .primary()
                    .on_click(cx.listener(|view, _, _, cx| view.start(cx))),
            );
        }
        let status = t(match (self.stage, &self.kind) {
            (Stage::Done, Kind::Fresh) => "common:setup.installed",
            (Stage::Done, _) => "common:setup.updated",
            (_, Kind::Fresh) => "common:setup.installing",
            _ => "common:setup.updating",
        });
        ActionBar {
            bar,
            split: 0.,
            progress: self.progress.sample(window).clamp(0., 1.),
            done: self.done.sample(window).clamp(0., 1.),
        }
        .render(self.button_label(), status, cx)
    }

    fn render_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rem = window.rem_size();
        let below =
            |shown: f32, distance: f32| point(px(0.), unit(distance).to_pixels(rem) * (1. - shown));
        let failed = self.notice.sample(window).clamp(0., 1.);
        let place = (1. - self.bar.sample(window).clamp(0., 1.)) * (1. - failed);
        let shown = [4, 5].map(|index| self.entrance.sample(index, window));
        let action = self.render_action(window, cx);

        div()
            .absolute()
            .left(unit(intro::PADDING))
            .right(unit(intro::PADDING))
            .bottom(unit(ACTION_BOTTOM))
            .flex()
            .flex_col()
            .when(failed > 0., |footer| {
                let danger = theme::semantic(cx).status.danger;
                footer.child(faded(
                    notice(self.message.clone(), danger, IconName::TriangleAlert),
                    failed,
                    below(failed, 8.),
                ))
            })
            .when(place > 0., |footer| {
                footer.child(faded(
                    self.render_where(cx),
                    shown[0] * place,
                    below(shown[0], 18.),
                ))
            })
            .child(faded(action, shown[1], below(shown[1], 18.)))
            .into_any_element()
    }
}

impl Render for SetupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.render_page(window, cx);
        let footer = self.render_footer(window, cx);
        let stage = self.deck.render(window, cx);
        intro::frame(page.into_iter().chain([footer]).collect(), stage, cx)
    }
}
