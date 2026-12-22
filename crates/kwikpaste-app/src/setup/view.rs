//! 安装窗口。大小固定，选项在左栏原地切换；「立即安装」按钮就地变成进度条，装好后界面不关，
//! 等首次引导在同一位置出现再退出。应用内更新（`/P`）只用一个小窗显示进度。
//!
//! 界面始终以普通权限运行：要写的目录需要管理员时，由外壳提权重跑一次只写文件，用户拒绝 UAC
//! 就停在原窗口里。

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Div, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, WindowBounds, WindowOptions, div, point,
    prelude::FluentBuilder as _, px, relative, rems, size,
};
use kwikpaste_setup::plan::{Plan, default_dir};
use kwikpaste_setup::registry::{Scope, SystemRegistry};
use kwikpaste_setup::{Cancelled, EXIT_CANCELLED, EXIT_FAILED, StillRunning, install, process};
use kwikpaste_ui::motion::{Cascade, Feel, Spring, mix};
use kwikpaste_ui::theme::{self, TextSize, px_rems as unit};
use kwikpaste_ui::{Button, ButtonSize, Checkbox, Icon, IconName, Input, KpStyled as _, TextInput};

use super::{Kind, Setup, finish};
use crate::i18n::{t, t_args};
use crate::intro::{self, Page, faded, stage};
use crate::preferences::view::choices::segmented;

const COMPACT_WIDTH: f32 = 440.;
const COMPACT_HEIGHT: f32 = 136.;
/// 主按钮（也是进度条所在的那一行）的高度和离窗口底边的距离。
const ACTION_HEIGHT: f32 = 40.;
const ACTION_BOTTOM: f32 = 40.;
const BAR_HEIGHT: f32 = 6.;

const PROGRESS: Feel = Feel::new(0.65, 1.);
/// 等按钮收成进度条，进度再开始走。
const PROGRESS_DELAY: Duration = Duration::from_millis(260);
/// 进度条走到头要的时间；装完了也等它走完，不会一闪而过。
const PROGRESS_SETTLE: Duration = Duration::from_millis(1100);
/// 「已装好」停留多久。
const DONE_HOLD: Duration = Duration::from_millis(900);
/// 全新安装后等首次引导出现的上限。
const HANDOFF_TIMEOUT: Duration = Duration::from_millis(2500);

#[derive(Clone, PartialEq)]
enum Stage {
    Choose,
    Installing { waiting_for_admin: bool },
    Done,
    Failed,
}

enum Event {
    Progress(f32),
    Done(anyhow::Result<()>),
}

pub(super) struct SetupView {
    setup: Rc<Setup>,
    stage: Stage,
    compact: bool,
    options_open: bool,
    dir: PathBuf,
    dir_edited: bool,
    dir_input: TextInput,
    scope: Scope,
    desktop: bool,
    /// 当前选择需不需要管理员权限；目录或范围变了才重新探测。
    needs_admin: bool,
    /// 最近一次开始安装的计划，「重试」照它再来一次。
    last_plan: Option<Plan>,
    /// 出错或被拒绝授权的原因；淡出期间仍要画，所以不清空。
    message: SharedString,

    main: Page,
    options: Page,
    /// 主按钮和小窗内容的入场。
    entrance: Cascade,
    /// 0 是按钮，1 是进度条。
    bar: Spring,
    progress: Spring,
    /// 进度最早从这一刻开始走。
    progress_from: Instant,
    done: Spring,
    /// 失败时按钮让出左半边给「关闭」。
    split: Spring,
    notice: Spring,
    panel: Spring,
    cards: Cascade,
    /// 开始安装时先收走卡片，再一张张落回来。
    cleared: Spring,
    dealt: Option<Cascade>,
    flow: Spring,
    _subscription: Subscription,
}

pub(super) fn open(setup: Rc<Setup>, cx: &mut App) {
    let compact = setup.options.passive || setup.selftest_state.as_deref() == Some("updating");
    let title = if compact && setup.updating() {
        t("common:setup.updatingWindowTitle")
    } else {
        t("common:setup.windowTitle")
    };
    let options = if compact {
        let scale = theme::text_scale(cx);
        let wanted = size(
            px(COMPACT_WIDTH * scale),
            px(COMPACT_HEIGHT * scale) + kwikpaste_ui::TITLE_BAR_HEIGHT,
        );
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, wanted, cx))),
            ..intro::window_options(title, cx)
        }
    } else {
        intro::window_options(title, cx)
    };

    let opened = crate::platform::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| SetupView::new(setup, compact, window, cx));
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |view, cx| view.should_close(cx))
                .unwrap_or(true)
        });
        let revealed = view.downgrade();
        crate::platform::reveal_after_first_frame(window, cx, move |window, cx| {
            crate::preferences::view::bring_window_to_front(window, cx);
            let _ = revealed.update(cx, |view, cx| view.begin(cx));
        });
        view
    });
    if let Err(error) = opened {
        log::error!("the setup window could not be opened: {error:#}");
        finish(EXIT_FAILED, cx);
    }
}

impl SetupView {
    fn new(setup: Rc<Setup>, compact: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scope = setup.options.scope.unwrap_or(Scope::CurrentUser);
        let dir = setup
            .options
            .dir
            .clone()
            .unwrap_or_else(|| default_dir(setup.identity(), scope));
        let dir_input = TextInput::new(t("common:setup.location"), window, cx);
        dir_input.set_value(dir.display().to_string(), window, cx);
        let subscription = dir_input.on_change(cx, |view, value, cx| {
            view.dir = PathBuf::from(value.trim());
            view.dir_edited = true;
            view.probe_admin(cx);
        });
        let gentle = |value| Spring::at(value, intro::GENTLE);
        let mut view = Self {
            dir_edited: setup.options.dir.is_some(),
            setup,
            stage: Stage::Choose,
            compact,
            options_open: false,
            dir,
            dir_input,
            scope,
            desktop: true,
            needs_admin: false,
            last_plan: None,
            message: SharedString::default(),
            main: Page::first(),
            options: Page::away(),
            entrance: Cascade::hidden(intro::ENTER, intro::ENTER_STEP),
            bar: gentle(0.),
            progress: Spring::at(0., PROGRESS),
            progress_from: Instant::now(),
            done: gentle(0.),
            split: gentle(0.),
            notice: gentle(0.),
            panel: Spring::at(0., Feel::new(0.75, 0.82)),
            cards: Cascade::hidden(intro::LIVELY, Duration::from_millis(80)),
            cleared: Spring::at(0., Feel::new(0.3, 1.)),
            dealt: None,
            flow: Spring::at(0., intro::FLOW),
            _subscription: subscription,
        };
        view.probe_admin(cx);
        view
    }

    /// 窗口露出来了：内容入场；`/P` 不问任何问题，直接开始。
    fn begin(&mut self, cx: &mut Context<Self>) {
        self.main.play(cx);
        self.entrance.play(Duration::ZERO, cx);
        self.panel.to_after(1., Duration::from_millis(80), cx);
        self.cards.play(Duration::from_millis(240), cx);
        self.flow.to(1., cx);
        cx.notify();

        if self.setup.options.passive {
            let plan = Plan::unattended(
                self.setup.identity(),
                &self.setup.options,
                self.setup.installed.as_ref(),
            );
            self.start(plan, cx);
        } else if let Some(state) = self.setup.selftest_state.clone() {
            self.show_selftest_state(&state, cx);
        }
    }

    /// 截图自测直接跳到某个状态；`fresh` 等初始状态点按钮会走一遍假的安装。
    fn show_selftest_state(&mut self, state: &str, cx: &mut Context<Self>) {
        match state {
            "custom" => {
                self.options_open = true;
                self.options = Page::first();
                self.options.play(cx);
                self.main = Page::away();
            }
            "installing" | "updating" => {
                self.stage = Stage::Installing {
                    waiting_for_admin: false,
                };
                self.bar = Spring::at(1., intro::GENTLE);
                self.progress = Spring::at(0.62, PROGRESS);
            }
            "failed" => self.fail(&StillRunning.into(), cx),
            "refused" => self.fail(&Cancelled.into(), cx),
            _ => {}
        }
    }

    fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        match self.stage {
            Stage::Installing { .. } | Stage::Done => false,
            Stage::Choose => {
                log::info!("setup cancelled");
                finish(EXIT_CANCELLED, cx);
                true
            }
            Stage::Failed => {
                self.give_up(cx);
                true
            }
        }
    }

    /// 没装成就关掉。更新前应用已经退出，这时把原来的版本重新打开。
    fn give_up(&self, cx: &mut Context<Self>) {
        if self.setup.options.restart {
            self.launch();
        }
        finish(EXIT_FAILED, cx);
    }

    fn turn(&mut self, options: bool, window: &Window, cx: &mut Context<Self>) {
        if self.options_open == options || self.stage != Stage::Choose {
            return;
        }
        self.options_open = options;
        if options {
            self.main.leave(-1., cx);
            self.options.enter(1., window, cx);
        } else {
            self.options.leave(1., cx);
            self.main.enter(-1., window, cx);
        }
        self.flow.to(if options { 1.7 } else { 1. }, cx);
        cx.notify();
    }

    fn choose_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.scope = scope;
        if !self.dir_edited {
            self.set_dir(default_dir(self.setup.identity(), scope), window, cx);
        }
        self.probe_admin(cx);
    }

    fn set_dir(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.dir_input
            .set_value(dir.display().to_string(), window, cx);
        self.dir = dir;
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        let product = self.setup.identity().product_name.clone();
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = answer.await else {
                return;
            };
            let Some(mut dir) = paths.into_iter().next() else {
                return;
            };
            let named = dir
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(&product));
            if !named {
                dir.push(&product);
            }
            let _ = view.update_in(cx, |view, window, cx| {
                view.set_dir(dir, window, cx);
                view.dir_edited = true;
                view.probe_admin(cx);
            });
        })
        .detach();
    }

    fn probe_admin(&mut self, cx: &mut Context<Self>) {
        let plan = self.plan();
        self.needs_admin = needs_admin(&plan);
        cx.notify();
    }

    fn plan(&self) -> Plan {
        if let Some(installed) = &self.setup.installed {
            return Plan::reinstall(installed);
        }
        let shortcuts = !self.setup.options.no_shortcuts;
        Plan {
            dir: self.dir.clone(),
            scope: self.scope,
            start_menu_shortcut: shortcuts,
            desktop_shortcut: shortcuts && self.desktop,
        }
    }

    fn install_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.turn(false, window, cx);
        self.start(self.plan(), cx);
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let plan = self.last_plan.clone().unwrap_or_else(|| self.plan());
        self.start(plan, cx);
    }

    fn start(&mut self, plan: Plan, cx: &mut Context<Self>) {
        let needs_admin = needs_admin(&plan);
        self.stage = Stage::Installing {
            waiting_for_admin: needs_admin,
        };
        self.last_plan = Some(plan.clone());
        self.progress = Spring::at(0., PROGRESS);
        self.progress_from = Instant::now() + PROGRESS_DELAY;
        self.bar.to(1., cx);
        self.split.to(0., cx);
        self.notice.to(0., cx);
        self.cleared.to(1., cx);
        let mut dealt = Cascade::hidden(intro::LIVELY, Duration::from_millis(150));
        dealt.play(Duration::from_millis(230), cx);
        self.dealt = Some(dealt);
        self.flow.to(intro::HANDOFF_FLOW, cx);
        cx.notify();

        let source = self.setup.source.clone();
        let installed = self.setup.installed.clone();
        let (sender, receiver) = async_channel::unbounded::<Event>();
        let spawned = std::thread::Builder::new()
            .name("setup-install".to_owned())
            .spawn(move || {
                let progress = sender.clone();
                let result = match source {
                    Some(source) if needs_admin => install::elevated(&source, &plan),
                    Some(source) => install::install(
                        &source,
                        &plan,
                        &SystemRegistry,
                        installed.as_ref(),
                        &mut |value| {
                            let _ = progress.try_send(Event::Progress(value));
                        },
                    ),
                    // 自测没有安装数据，只走一遍界面。
                    None => Ok(()),
                };
                let _ = sender.try_send(Event::Done(result));
            });
        if let Err(error) = spawned {
            self.fail(&error.into(), cx);
            return;
        }
        cx.spawn(async move |view, cx| {
            while let Ok(event) = receiver.recv().await {
                if view
                    .update(cx, |view, cx| view.on_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Progress(value) => self.advance(value, cx),
            Event::Done(Ok(())) => self.complete(cx),
            Event::Done(Err(error)) => {
                log::error!("installing failed: {error:#}");
                self.fail(&error, cx);
            }
        }
    }

    fn advance(&mut self, value: f32, cx: &mut Context<Self>) {
        let delay = self.progress_from.saturating_duration_since(Instant::now());
        self.progress.to_after(value, delay, cx);
        cx.notify();
    }

    /// 文件已经装好：进度条走完，打开快贴，等首次引导接上再退出。
    fn complete(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Installing {
            waiting_for_admin: false,
        };
        self.advance(1., cx);
        cx.spawn(async move |view, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(PROGRESS_SETTLE).await;
            let Ok(opening) = view.update(cx, |view, cx| {
                view.stage = Stage::Done;
                view.done.to(1., cx);
                cx.notify();
                let options = &view.setup.options;
                let launched = (options.interactive() || options.restart)
                    .then(|| view.launch())
                    .flatten();
                launched.filter(|_| view.setup.kind == Kind::Fresh)
            }) else {
                return;
            };
            if let Some(pid) = opening {
                let deadline = Instant::now() + HANDOFF_TIMEOUT;
                while Instant::now() < deadline && !kwikpaste_os::win::apps::window_on_screen(pid) {
                    executor.timer(Duration::from_millis(30)).await;
                }
                executor.timer(Duration::from_millis(150)).await;
            } else {
                executor.timer(DONE_HOLD).await;
            }
            cx.update(|cx| finish(0, cx));
        })
        .detach();
    }

    /// 启动装好的快贴，返回进程号。
    fn launch(&self) -> Option<u32> {
        self.setup.source.as_ref()?;
        let parameters = self.setup.options.args.as_deref().unwrap_or_default();
        install::launch(self.setup.identity(), parameters)
            .inspect_err(|error| log::error!("{error:#}"))
            .ok()
    }

    fn fail(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        let refused = error.is::<Cancelled>();
        self.message = if error.is::<StillRunning>() {
            t("common:setup.stillRunning")
        } else if refused && self.setup.updating() {
            t("common:setup.adminRefusedUpdate")
        } else if refused {
            t("common:setup.adminRefused")
        } else {
            SharedString::from(error.root_cause().to_string())
        };
        // 只是没给权限：什么都没发生，回到可以重新选择的样子。
        self.stage = if refused && !self.compact {
            Stage::Choose
        } else {
            Stage::Failed
        };
        self.bar.to(0., cx);
        self.split.to(f32::from(self.stage == Stage::Failed), cx);
        self.notice.to(1., cx);
        cx.notify();
    }

    fn texts(&self) -> (SharedString, SharedString, SharedString) {
        let version = self.setup.manifest.version.as_str();
        let versions = |installed: &str| SharedString::from(format!("{installed} → {version}"));
        match &self.setup.kind {
            Kind::Fresh => (
                t("common:setup.installTitle"),
                t("common:setup.installBody"),
                t_args("common:setup.version", &[("version", version)]),
            ),
            Kind::Update { installed } => (
                t("common:setup.updateTitle"),
                t("common:setup.keepBody"),
                versions(installed),
            ),
            Kind::Reinstall => (
                t("common:setup.reinstallTitle"),
                t("common:setup.keepBody"),
                t_args("common:setup.version", &[("version", version)]),
            ),
            Kind::Downgrade { installed } => (
                t("common:setup.downgradeTitle"),
                t("common:setup.downgradeBody"),
                versions(installed),
            ),
        }
    }

    fn primary_label(&self) -> SharedString {
        if self.stage == Stage::Failed {
            return t("common:setup.retry");
        }
        let version = self.setup.manifest.version.as_str();
        match &self.setup.kind {
            Kind::Fresh => t("common:setup.install"),
            Kind::Update { .. } => t_args("common:setup.updateButton", &[("version", version)]),
            Kind::Reinstall => t("common:setup.reinstallButton"),
            Kind::Downgrade { .. } => {
                t_args("common:setup.downgradeButton", &[("version", version)])
            }
        }
    }

    fn status_label(&self) -> SharedString {
        let updating = self.setup.updating();
        t(match self.stage {
            Stage::Done if updating => "common:setup.updated",
            Stage::Done => "common:setup.installed",
            Stage::Installing {
                waiting_for_admin: true,
            } => "common:setup.waitingForAdmin",
            _ if updating => "common:setup.updating",
            _ => "common:setup.installing",
        })
    }

    fn render_main(&mut self, window: &mut Window, cx: &App) -> Option<AnyElement> {
        let muted = theme::semantic(cx).text.muted;
        let (title, body, version) = self.texts();
        self.main.layer(window, |page, window| {
            let logo = div()
                .ml(unit(intro::LOGO_INSET))
                .child(intro::logo(intro::LOGO_SIZE));
            let lead = intro::lead(body, window, cx).mt(unit(8.));
            let version = div()
                .mt(unit(10.))
                .kp_text(TextSize::Sm)
                .text_color(muted)
                .child(version);
            div()
                .pt(unit(intro::LOGO_TOP))
                .child(page.item(0, logo, window))
                .child(page.item(1, intro::title(title).mt(unit(20.)), window))
                .child(page.item(2, lead, window))
                .child(page.item(3, version, window))
        })
    }

    fn render_options(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let back = self.render_back(cx);
        let location = self.render_location(cx);
        let scope = self.render_scope(cx);
        let weak = cx.entity().downgrade();
        let desktop = div().mt(unit(18.)).flex().child(
            Checkbox::new("setup-desktop")
                .label(t("common:setup.desktopShortcut"))
                .checked(self.desktop)
                .on_change(move |checked, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.desktop = checked;
                        cx.notify();
                    });
                }),
        );

        self.options.layer(window, |page, window| {
            let heading = intro::heading(t("common:setup.options")).mt(unit(12.));
            div()
                .pt(unit(44.))
                .child(page.item(0, div().flex().child(back), window))
                .child(page.item(0, heading, window))
                .child(page.item(1, location, window))
                .child(page.item(2, scope, window))
                .child(page.item(3, desktop, window))
        })
    }

    fn render_back(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = theme::semantic(cx);
        let (hover, primary) = (tokens.fill.hover, tokens.text.primary);
        div()
            .id("setup-back")
            .role(gpui::Role::Button)
            .aria_label(t("common:setup.back"))
            .tab_index(0)
            .flex()
            .items_center()
            .gap(unit(4.))
            .ml(unit(-8.))
            .h(unit(28.))
            .pl(unit(4.))
            .pr(unit(10.))
            .rounded(theme::radius::SM)
            .kp_text(TextSize::Sm)
            .text_color(tokens.text.secondary)
            .cursor_pointer()
            .hover(move |style| style.bg(hover).text_color(primary))
            .focus_visible(move |style| style.bg(hover))
            .child(Icon::new(IconName::ChevronLeft).size(rems(1.)))
            .child(t("common:setup.back"))
            .on_click(cx.listener(|view, _, window, cx| view.turn(false, window, cx)))
    }

    fn render_location(&self, cx: &mut Context<Self>) -> Div {
        let danger = theme::semantic(cx).status.danger.text;
        let browse = Button::icon(
            "setup-browse",
            IconName::FolderOpen,
            t("common:setup.browse"),
        )
        .on_click(cx.listener(|view, _, window, cx| view.browse(window, cx)));
        div()
            .mt(unit(22.))
            .child(caption(t("common:setup.location"), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(8.))
                    .child(div().flex_1().min_w_0().child(
                        Input::new(&self.dir_input).accessibility_label(t("common:setup.location")),
                    ))
                    .child(browse),
            )
            .child(if self.dir.is_absolute() {
                hint(SharedString::default(), cx)
            } else {
                hint(t("common:setup.invalidDir"), cx).text_color(danger)
            })
    }

    fn render_scope(&self, cx: &mut Context<Self>) -> Div {
        let weak = cx.entity().downgrade();
        let all_users = self.scope == Scope::AllUsers;
        let control = segmented(
            "setup-scope",
            t("common:setup.scope"),
            vec![
                ("user".into(), t("common:setup.currentUser")),
                ("all".into(), t("common:setup.allUsers")),
            ],
            Some(if all_users { "all" } else { "user" }),
            false,
            Rc::new(move |value, window, cx| {
                let scope = if value == "all" {
                    Scope::AllUsers
                } else {
                    Scope::CurrentUser
                };
                let _ = weak.update(cx, |view, cx| view.choose_scope(scope, window, cx));
            }),
            cx,
        );
        div()
            .mt(unit(4.))
            .child(caption(t("common:setup.scope"), cx))
            .child(div().flex().child(control))
            .child(hint(
                t(if self.needs_admin {
                    "common:setup.adminHint"
                } else {
                    "common:setup.noAdminHint"
                }),
                cx,
            ))
    }

    /// 「…\Programs\KwikPaste · 仅我」和「更改」；只在全新安装的首页出现。
    fn render_where(&self, cx: &mut Context<Self>) -> Div {
        let tokens = theme::semantic(cx);
        let parts: Vec<_> = self.dir.iter().map(|part| part.to_string_lossy()).collect();
        let short = match parts.as_slice() {
            [_, _, .., parent, name] => format!("…\\{parent}\\{name}"),
            _ => self.dir.display().to_string(),
        };
        let who = t(if self.scope == Scope::AllUsers {
            "common:setup.allUsers"
        } else {
            "common:setup.currentUser"
        });
        let icon = if self.needs_admin {
            IconName::Shield
        } else {
            IconName::Folder
        };
        div()
            .flex()
            .items_center()
            .gap(unit(8.))
            .h(unit(24.))
            .mb(unit(10.))
            .kp_text(TextSize::Xs)
            .text_color(tokens.text.muted)
            .child(Icon::new(icon).size(rems(0.875)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{short} · {who}")),
            )
            .child(
                Button::new("setup-change", t("common:setup.change"))
                    .xsmall()
                    .link()
                    .on_click(cx.listener(|view, _, window, cx| view.turn(true, window, cx))),
            )
    }

    fn render_message(&self, cx: &App) -> Div {
        let tokens = theme::semantic(cx);
        let (status, icon) = if self.stage == Stage::Failed {
            (tokens.status.danger, IconName::TriangleAlert)
        } else {
            (tokens.status.warning, IconName::Shield)
        };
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
            .child(div().flex_1().min_w_0().child(self.message.clone()))
    }

    /// 底部一行：平时是主按钮，安装时原地收成进度条，出错时再变回按钮并让出左半边给「关闭」。
    fn render_action(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bar = self.bar.sample(window).clamp(0., 1.);
        let split = self.split.sample(window).clamp(0., 1.);
        // 静止时用真正的按钮，过渡中画一块形状相同的底。
        if bar == 0. && matches!(self.stage, Stage::Choose | Stage::Failed) {
            return self.render_buttons(split, cx);
        }

        let tokens = theme::semantic(cx);
        let done = self.done.sample(window).clamp(0., 1.);
        let progress = self.progress.sample(window).clamp(0., 1.);
        let lerp = |from: f32, to: f32| from + (to - from) * bar;
        let radius = unit(lerp(8., BAR_HEIGHT / 2.));
        let status = mix(tokens.text.secondary, tokens.status.success.text, done);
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
                    .child(self.primary_label()),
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
            .text_color(status)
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
                                .color(status),
                        )
                    })
                    .child(self.status_label()),
            )
            .child(format!("{:.0}%", progress * 100.));
        div()
            .relative()
            .h(unit(ACTION_HEIGHT))
            .child(shape)
            .child(caption)
    }

    fn render_buttons(&self, split: f32, cx: &mut Context<Self>) -> Div {
        let failed = self.stage == Stage::Failed;
        let close = Button::new("setup-close", t("common:setup.close"))
            .size(ButtonSize::Large)
            .full_width()
            .on_click(cx.listener(|view, _, _, cx| view.give_up(cx)));
        let primary = Button::new("setup-install", self.primary_label())
            .size(ButtonSize::Large)
            .full_width()
            .primary()
            .when(!failed && self.needs_admin, |button| {
                button.with_icon(IconName::Shield)
            })
            .disabled(!failed && !self.dir.is_absolute())
            .on_click(cx.listener(move |view, _, window, cx| {
                if failed {
                    view.retry(cx);
                } else {
                    view.install_clicked(window, cx);
                }
            }));
        div()
            .flex()
            .gap(unit(8.))
            .h(unit(ACTION_HEIGHT))
            .when(failed, |row| {
                row.child(div().flex_1().opacity(split).child(close))
            })
            .child(div().flex_1().child(primary))
    }

    fn render_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rem = window.rem_size();
        let notice = self.notice.sample(window);
        let bar = self.bar.sample(window).clamp(0., 1.);
        let home = 1. - self.options.presence(window);
        let split = self.split.sample(window).clamp(0., 1.);
        let place = home * (1. - bar) * (1. - split);
        let fresh = self.setup.kind == Kind::Fresh && self.stage != Stage::Failed;
        let below =
            |shown: f32, distance: f32| point(px(0.), unit(distance).to_pixels(rem) * (1. - shown));
        let shown = [4, 5].map(|index| self.entrance.sample(index, window));
        let action = self.render_action(window, cx);

        div()
            .absolute()
            .left(unit(intro::PADDING))
            .right(unit(intro::PADDING))
            .bottom(unit(ACTION_BOTTOM))
            .flex()
            .flex_col()
            .when(notice > 0. && home > 0., |footer| {
                footer.child(faded(
                    self.render_message(cx),
                    notice * home,
                    below(notice, 8.),
                ))
            })
            .when(fresh && place > 0., |footer| {
                footer.child(faded(
                    self.render_where(cx),
                    shown[0] * place,
                    below(shown[0], 18.),
                ))
            })
            .child(faded(action, shown[1], below(shown[1], 18.)))
            .into_any_element()
    }

    fn render_stage(&mut self, window: &mut Window, cx: &App) -> Div {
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

    /// 应用内更新的小窗：只有进度；没更新成时说明原因，可以重试。
    fn render_compact(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tokens = theme::semantic(cx);
        let updating = self.setup.updating();
        let version = self.setup.manifest.version.as_str();
        let failed = self.stage == Stage::Failed;
        let done = self.done.sample(window).clamp(0., 1.);
        let progress = self.progress.sample(window).clamp(0., 1.);
        let notice = self.notice.sample(window).clamp(0., 1.);
        let title = match (&self.stage, updating) {
            (Stage::Failed, true) => t("common:setup.updateFailedTitle"),
            (Stage::Failed, false) => t("common:setup.failedTitle"),
            (Stage::Done, _) => self.status_label(),
            (_, true) => t_args("common:setup.updatingTitle", &[("version", version)]),
            (_, false) => t("common:setup.installing"),
        };
        let percent_color = mix(tokens.text.secondary, tokens.status.success.text, done);
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .kp_text(TextSize::Base)
            .child(div().min_w_0().truncate().child(title))
            .when(!failed, |row| {
                row.child(
                    div()
                        .kp_text(TextSize::Sm)
                        .text_color(percent_color)
                        .child(format!("{:.0}%", progress * 100.)),
                )
            });
        let content = if failed {
            div()
                .flex()
                .flex_col()
                .gap(unit(10.))
                .opacity(notice)
                .child(
                    div()
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .child(self.message.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(unit(8.))
                        .child(
                            Button::new("setup-retry", t("common:setup.retry"))
                                .small()
                                .primary()
                                .on_click(cx.listener(|view, _, _, cx| view.retry(cx))),
                        )
                        .child(
                            Button::new("setup-close", t("common:setup.close"))
                                .small()
                                .on_click(cx.listener(|view, _, _, cx| view.give_up(cx))),
                        ),
                )
        } else {
            div()
                .mt(unit(4.))
                .h(unit(BAR_HEIGHT))
                .w_full()
                .overflow_hidden()
                .rounded_full()
                .bg(tokens.fill.default)
                .child(div().h_full().w(relative(progress)).rounded_full().bg(mix(
                    tokens.accent.solid,
                    tokens.status.success.solid,
                    done,
                )))
        };
        let rem = window.rem_size();
        let rise = |shown: f32| point(px(0.), unit(10.).to_pixels(rem) * (1. - shown));
        let [logo, text] = [0, 1].map(|index| self.entrance.sample(index, window));

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(tokens.surface.panel)
            .text_color(tokens.text.primary)
            .child(kwikpaste_ui::TitleBar::new().fixed_size())
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(unit(18.))
                    .px(unit(28.))
                    .pb(unit(20.))
                    .child(faded(div().child(intro::logo(48.)), logo, rise(logo)))
                    .child(
                        div().flex_1().min_w_0().child(faded(
                            div()
                                .flex()
                                .flex_col()
                                .gap(unit(6.))
                                .child(heading)
                                .child(content),
                            text,
                            rise(text),
                        )),
                    ),
            )
    }
}

/// 要写的目录需要管理员，而当前进程不是。
fn needs_admin(plan: &Plan) -> bool {
    !process::is_elevated()
        && (plan.scope == Scope::AllUsers
            || (plan.dir.is_absolute() && !process::dir_writable(&plan.dir)))
}

/// 选项上方的小标题。
fn caption(text: SharedString, cx: &App) -> Div {
    div()
        .mb(unit(8.))
        .kp_text(TextSize::Sm)
        .text_color(theme::semantic(cx).text.secondary)
        .child(text)
}

/// 选项下方的说明；没有内容时也占着一行，出现时版面不动。
fn hint(text: SharedString, cx: &App) -> Div {
    div()
        .mt(unit(8.))
        .min_h(unit(18.))
        .kp_text(TextSize::Xs)
        .text_color(theme::semantic(cx).text.muted)
        .child(text)
}

impl Render for SetupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.compact {
            return self.render_compact(window, cx);
        }
        let main = self.render_main(window, cx);
        let options = self.render_options(window, cx);
        let footer = self.render_footer(window, cx);
        // 正在离开的一页垫在下面。
        let pages = if self.options_open {
            [main, options]
        } else {
            [options, main]
        };
        let left = pages.into_iter().flatten().chain([footer]).collect();
        let stage = self.render_stage(window, cx);
        intro::frame(left, stage, cx)
    }
}
