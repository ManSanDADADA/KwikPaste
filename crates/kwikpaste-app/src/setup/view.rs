//! 安装窗口：选择 → 进度，出错时停在原窗口里可重试。骨架同「软件更新」窗口。
//!
//! 「自定义」展开时窗口更高：不调用 `Window::resize`，像更新窗口一样换一个原生窗口、保留同一个视图。

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, ImageSource,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, WindowBounds,
    WindowOptions, div, img, prelude::FluentBuilder as _, px, relative, rems, size,
};
use kwikpaste_setup::plan::{Plan, default_dir};
use kwikpaste_setup::registry::{Scope, SystemRegistry};
use kwikpaste_setup::{
    EXIT_CANCELLED, EXIT_ELEVATION_REQUIRED, EXIT_FAILED, StillRunning, install, process,
};
use kwikpaste_ui::theme::{self, TextSize};
use kwikpaste_ui::{Button, Checkbox, Icon, IconName, KpStyled as _, Radio};

use super::{Kind, Setup, finish};
use crate::i18n::{t, t_args};

const WIDTH: f32 = 520.;
const COMPACT_HEIGHT: f32 = 172.;
const CUSTOM_HEIGHT: f32 = 356.;

enum Stage {
    Choose,
    Installing,
    Failed(SharedString),
}

enum Event {
    Progress(f32),
    Done(anyhow::Result<()>),
}

pub(super) struct SetupView {
    setup: Rc<Setup>,
    stage: Stage,
    custom_open: bool,
    dir: PathBuf,
    dir_edited: bool,
    scope: Scope,
    desktop: bool,
    progress: f32,
    /// 最近一次开始安装的计划，「重试」照它再来一次。
    last_plan: Option<Plan>,
    handle: Option<AnyWindowHandle>,
    window_title: SharedString,
}

pub(super) fn open(setup: Rc<Setup>, cx: &mut App) {
    let scope = setup.options.scope.unwrap_or(Scope::CurrentUser);
    let dir = setup
        .options
        .dir
        .clone()
        .unwrap_or_else(|| default_dir(setup.identity(), scope));
    let dir_edited = setup.options.dir.is_some();
    // 外壳提权后带来的计划，或 `/P`：不问任何问题，直接开始。
    let start = setup.plan.clone().or_else(|| {
        setup
            .options
            .passive
            .then(|| Plan::unattended(setup.identity(), &setup.options, setup.installed.as_ref()))
    });
    let selftest = setup.selftest_state.clone();

    let view = cx.new(|_| SetupView {
        setup,
        stage: Stage::Choose,
        custom_open: false,
        dir,
        dir_edited,
        scope,
        desktop: true,
        progress: 0.,
        last_plan: None,
        handle: None,
        window_title: SharedString::default(),
    });
    match selftest.as_deref() {
        Some("custom") => view.update(cx, |view, _| view.custom_open = true),
        Some("installing" | "updating") => view.update(cx, |view, _| {
            view.stage = Stage::Installing;
            view.progress = 0.62;
        }),
        Some("failed") => view.update(cx, |view, _| {
            view.stage = Stage::Failed(t("common:setup.stillRunning"));
        }),
        _ => {}
    }
    show(&view, cx);
    if let Some(plan) = start {
        view.update(cx, |view, cx| view.start(plan, cx));
    }
}

/// 打开（或换高度后重开）原生窗口，关掉上一个。
fn show(view: &Entity<SetupView>, cx: &mut App) {
    let previous = view.read(cx).handle;
    let height = view.read(cx).height();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(WIDTH), px(height) + kwikpaste_ui::TITLE_BAR_HEIGHT),
            cx,
        ))),
        titlebar: Some(kwikpaste_ui::titlebar_options(t(
            "common:setup.windowTitle",
        ))),
        focus: false,
        is_resizable: false,
        ..Default::default()
    };
    let entity = view.clone();
    let opened = crate::platform::open_window(options, cx, move |window, cx| {
        let weak = entity.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |view, cx| view.should_close(cx))
                .unwrap_or(true)
        });
        entity.update(cx, |view, _| view.window_title = SharedString::default());
        crate::platform::reveal_after_first_frame(window, cx, |window, cx| {
            crate::preferences::view::bring_window_to_front(window, cx);
        });
        entity
    });
    match opened {
        Ok((handle, _)) => {
            view.update(cx, |view, _| view.handle = Some(handle));
            if let Some(previous) = previous {
                let _ = previous.update(cx, |_, window, _| window.remove_window());
            }
        }
        Err(error) => {
            log::error!("the setup window could not be opened: {error:#}");
            finish(EXIT_FAILED, cx);
        }
    }
}

impl SetupView {
    fn height(&self) -> f32 {
        if matches!(self.stage, Stage::Choose) && self.custom_open && self.setup.kind == Kind::Fresh
        {
            CUSTOM_HEIGHT
        } else {
            COMPACT_HEIGHT
        }
    }

    /// 高度变了就换窗口；在本视图的 update 里不能再读它，所以推迟到这次 update 之后。
    fn reopen_if_resized(&self, before: f32, cx: &mut Context<Self>) {
        if self.height() == before {
            return;
        }
        let entity = cx.entity();
        cx.defer(move |cx| show(&entity, cx));
    }

    fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        match self.stage {
            Stage::Installing => false,
            Stage::Choose => {
                log::info!("setup cancelled");
                finish(EXIT_CANCELLED, cx);
                true
            }
            Stage::Failed(_) => {
                finish(EXIT_FAILED, cx);
                true
            }
        }
    }

    fn toggle_custom(&mut self, cx: &mut Context<Self>) {
        let before = self.height();
        self.custom_open = !self.custom_open;
        cx.notify();
        self.reopen_if_resized(before, cx);
    }

    fn choose_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        if !self.dir_edited {
            self.dir = default_dir(self.setup.identity(), scope);
        }
        cx.notify();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        let product = self.setup.identity().product_name.clone();
        cx.spawn(async move |view, cx| {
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
            let _ = view.update(cx, |view, cx| {
                view.dir = dir;
                view.dir_edited = true;
                cx.notify();
            });
        })
        .detach();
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

    fn install_clicked(&mut self, cx: &mut Context<Self>) {
        let plan = self.plan();
        let needs_admin = self.setup.source.is_some()
            && !process::is_elevated()
            && (plan.scope == Scope::AllUsers || !process::dir_writable(&plan.dir));
        if !needs_admin {
            self.start(plan, cx);
            return;
        }
        match self.setup.write_plan(&plan) {
            Ok(()) => {
                log::info!("asking the stub to run the installation elevated");
                finish(EXIT_ELEVATION_REQUIRED, cx);
            }
            Err(error) => self.fail(&error, cx),
        }
    }

    fn start(&mut self, plan: Plan, cx: &mut Context<Self>) {
        let before = self.height();
        self.stage = Stage::Installing;
        self.progress = 0.;
        self.last_plan = Some(plan.clone());
        cx.notify();
        self.reopen_if_resized(before, cx);

        // 自测只演示进度页。
        let Some(source) = self.setup.source.clone() else {
            self.progress = 0.62;
            return;
        };
        let installed = self.setup.installed.clone();
        let (sender, receiver) = async_channel::unbounded::<Event>();
        let spawned = std::thread::Builder::new()
            .name("setup-install".to_owned())
            .spawn(move || {
                let progress = sender.clone();
                let result = install::install(
                    &source,
                    &plan,
                    &SystemRegistry,
                    installed.as_ref(),
                    &mut |value| {
                        let _ = progress.try_send(Event::Progress(value));
                    },
                );
                let _ = sender.try_send(Event::Done(result));
            });
        if let Err(error) = spawned {
            self.fail(&error.into(), cx);
            return;
        }
        cx.spawn(async move |view, cx| {
            while let Ok(event) = receiver.recv().await {
                let done = matches!(event, Event::Done(_));
                if view
                    .update(cx, |view, cx| view.on_event(event, cx))
                    .is_err()
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Progress(value) => {
                self.progress = value;
                cx.notify();
            }
            Event::Done(Ok(())) => finish(0, cx),
            Event::Done(Err(error)) => {
                log::error!("installing failed: {error:#}");
                self.fail(&error, cx);
            }
        }
    }

    fn fail(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        let message = if error.is::<StillRunning>() {
            t("common:setup.stillRunning")
        } else {
            SharedString::from(error.root_cause().to_string())
        };
        let before = self.height();
        self.stage = Stage::Failed(message);
        cx.notify();
        self.reopen_if_resized(before, cx);
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let plan = self.last_plan.clone().unwrap_or_else(|| self.plan());
        self.start(plan, cx);
    }

    fn texts(&self) -> (SharedString, SharedString) {
        let version = self.setup.manifest.version.as_str();
        let updating = self.setup.updating();
        match (&self.stage, &self.setup.kind) {
            (Stage::Installing, _) if updating => (
                t_args("common:setup.updatingTitle", &[("version", version)]),
                t("common:setup.updatingBody"),
            ),
            (Stage::Installing, _) => (
                t("common:setup.installingTitle"),
                t("common:setup.installingBody"),
            ),
            (Stage::Failed(message), _) => (
                if updating {
                    t("common:setup.updateFailedTitle")
                } else {
                    t("common:setup.failedTitle")
                },
                message.clone(),
            ),
            (Stage::Choose, Kind::Fresh) => (
                t_args("common:setup.installTitle", &[("version", version)]),
                t("common:setup.installBody"),
            ),
            (Stage::Choose, Kind::Update { installed }) => (
                t("common:setup.updateTitle"),
                t_args(
                    "common:setup.updateBody",
                    &[("installed", installed), ("version", version)],
                ),
            ),
            (Stage::Choose, Kind::Reinstall) => (
                t("common:setup.reinstallTitle"),
                t_args("common:setup.reinstallBody", &[("version", version)]),
            ),
            (Stage::Choose, Kind::Downgrade { installed }) => (
                t("common:setup.downgradeTitle"),
                t_args(
                    "common:setup.downgradeBody",
                    &[("installed", installed), ("version", version)],
                ),
            ),
        }
    }

    fn primary_label(&self) -> SharedString {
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

    fn render_custom(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let label = |key: &str| {
            div()
                .kp_text(TextSize::Sm)
                .text_color(tokens.text.secondary)
                .child(t(key))
        };
        let weak = cx.entity().downgrade();
        let on_scope = |scope: Scope| {
            let weak = weak.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |view, cx| view.choose_scope(scope, cx));
            }
        };
        let desktop = weak.clone();

        div()
            .mx(px(20.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(tokens.border.subtle)
            .bg(tokens.fill.subtle)
            .child(label("common:setup.location"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(tokens.border.default)
                            .kp_text(TextSize::Sm)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(self.dir.display().to_string()),
                            ),
                    )
                    .child(
                        Button::new("setup-browse", t("common:setup.browse"))
                            .on_click(cx.listener(|view, _, _, cx| view.browse(cx))),
                    ),
            )
            .child(div().mt(px(4.)).child(label("common:setup.scope")))
            .child(
                Radio::new("setup-scope-user", t("common:setup.currentUser"))
                    .checked(self.scope == Scope::CurrentUser)
                    .on_select(on_scope(Scope::CurrentUser)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Radio::new("setup-scope-all", t("common:setup.allUsers"))
                            .checked(self.scope == Scope::AllUsers)
                            .on_select(on_scope(Scope::AllUsers)),
                    )
                    .child(
                        div()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.secondary)
                            .child(t("common:setup.adminHint")),
                    ),
            )
            .child(
                div().mt(px(4.)).child(
                    Checkbox::new("setup-desktop")
                        .label(t("common:setup.desktopShortcut"))
                        .checked(self.desktop)
                        .on_change(move |checked, _, cx| {
                            let _ = desktop.update(cx, |view, cx| {
                                view.desktop = checked;
                                cx.notify();
                            });
                        }),
                ),
            )
    }
}

impl Render for SetupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = theme::semantic(cx);
        let (title, body) = self.texts();
        let installing = matches!(self.stage, Stage::Installing);
        let choosing = matches!(self.stage, Stage::Choose);
        let failed = matches!(self.stage, Stage::Failed(_));
        let fresh = self.setup.kind == Kind::Fresh;

        let window_title = if installing && self.setup.updating() {
            t("common:setup.updatingWindowTitle")
        } else {
            t("common:setup.windowTitle")
        };
        if self.window_title != window_title {
            window.set_window_title(&window_title);
            self.window_title = window_title.clone();
        }

        let progress = div()
            .mt(px(10.))
            .h(px(6.))
            .w_full()
            .overflow_hidden()
            .rounded_full()
            .bg(tokens.fill.default)
            .child(
                div()
                    .h_full()
                    .w(relative(self.progress.clamp(0.02, 1.)))
                    .rounded_full()
                    .bg(tokens.accent.solid),
            );
        let header =
            div()
                .flex()
                .gap(px(20.))
                .p(px(20.))
                .child(div().flex_none().w(px(56.)).child(
                    img(ImageSource::Image(crate::clipboard::view::app_logo())).size(px(56.)),
                ))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().kp_text(TextSize::Lg).child(title))
                        .child(
                            div()
                                .kp_text(TextSize::Sm)
                                .text_color(tokens.text.secondary)
                                .child(body),
                        )
                        .when(installing, |column| column.child(progress)),
                );

        let customize_label = t("common:setup.customize");
        let customize = div()
            .id("setup-customize")
            .role(gpui::Role::Button)
            .aria_label(customize_label.clone())
            .flex()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .kp_text(TextSize::Sm)
            .text_color(tokens.text.secondary)
            .hover(|style| style.text_color(tokens.text.primary))
            .child(customize_label)
            .child(
                Icon::new(if self.custom_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(rems(0.875)),
            )
            .on_click(cx.listener(|view, _, _, cx| view.toggle_custom(cx)));

        let footer = div()
            .mt_auto()
            .px(px(20.))
            .pb(px(16.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(if choosing && fresh {
                customize.into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .when(choosing, |buttons| {
                        buttons.child(
                            Button::new("setup-install", self.primary_label())
                                .primary()
                                .on_click(cx.listener(|view, _, _, cx| view.install_clicked(cx))),
                        )
                    })
                    .when(failed, |buttons| {
                        buttons
                            .child(
                                Button::new("setup-close", t("common:setup.close"))
                                    .on_click(|_, _, cx| finish(EXIT_FAILED, cx)),
                            )
                            .child(
                                Button::new("setup-retry", t("common:setup.retry"))
                                    .primary()
                                    .on_click(cx.listener(|view, _, _, cx| view.retry(cx))),
                            )
                    }),
            );

        let show_custom = choosing && fresh && self.custom_open;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(crate::platform::material::preferences_surface(cx))
            .text_color(tokens.text.primary)
            .child(kwikpaste_ui::TitleBar::new().title(window_title))
            .child(header)
            .when(show_custom, |root| root.child(self.render_custom(cx)))
            .child(footer)
    }
}
