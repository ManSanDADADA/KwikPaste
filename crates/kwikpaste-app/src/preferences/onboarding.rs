//! 首次启动引导：欢迎、唤起方式、个人习惯三步，macOS 在中间多一步系统权限。版式与安装窗口相同
//! （见 [`crate::intro`]），装好后在同一位置接着出现。
//!
//! 所有选择立即保存；用标题栏的关闭按钮离开等于跳过，不会再次弹出。

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Div, Entity, FocusHandle, Global,
    ImageSource, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Window, div, img, point, prelude::FluentBuilder as _, px, rems,
};
use kwikpaste_core::app_ids;
use kwikpaste_core::events::CoreEvent;
use kwikpaste_core::ops::ClipboardAppView;
use kwikpaste_core::settings::{DoubleTapKey, MouseTrigger, Settings};
use kwikpaste_ui::motion::{Feel, Spring, mix};
use kwikpaste_ui::theme::{self, TextSize, px_rems as unit};
use kwikpaste_ui::{
    Button, ButtonSize, Checkbox, Icon, IconName, Input, KpStyled as _, ScrollArea, Switch,
    TextInput,
};
use serde_json::json;

use super::{text, values, view};
use crate::clipboard::view::image_cache::{
    ImageKey, ImageState, KpImageCache, ResizeMode, path_of,
};
use crate::i18n::{t, t_args};
use crate::intro::{self, Dissolve, Page, faded, stage};
use crate::platform::{self, PanelCommand, PanelEvent, Trigger, TriggerSource, hotkey};
use crate::{core_host, i18n};

const OPEN_CLIPBOARD: &str = "shortcuts.openClipboard";

/// 底部按钮：高度、离窗口底边的距离、左边次要按钮的宽度。
const ACTION_HEIGHT: f32 = 40.;
const ACTION_BOTTOM: f32 = 40.;
const SECONDARY_WIDTH: f32 = 104.;

/// 演示里按一下的时长、面板打开和收起后各停多久、一共按几下（最后停在打开）。
const PRESS: Duration = Duration::from_millis(150);
const DEMO_OPEN: Duration = Duration::from_millis(2400);
const DEMO_CLOSED: Duration = Duration::from_millis(1000);
const DEMO_PRESSES: usize = 11;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Welcome,
    #[cfg(target_os = "macos")]
    Permissions,
    Shortcut,
    Habits,
}

const STEPS: &[Step] = &[
    Step::Welcome,
    #[cfg(target_os = "macos")]
    Step::Permissions,
    Step::Shortcut,
    Step::Habits,
];

struct OnboardingWindow(AnyWindowHandle);

impl Global for OnboardingWindow {}

/// 打开首次引导窗。窗口不抢焦点，但按偏好窗相同的方式带到前台。
pub fn open(cx: &mut App) -> anyhow::Result<()> {
    if let Some(handle) = cx.try_global::<OnboardingWindow>().map(|host| host.0) {
        return handle.update(cx, |_, window, cx| view::bring_window_to_front(window, cx));
    }
    let options = intro::window_options(t("onboarding:welcome.title"), cx);
    let (handle, view) = platform::open_window(options, cx, |window, cx| {
        let view = cx.new(|cx| Onboarding::new(window, cx));
        let revealed = view.downgrade();
        platform::reveal_after_first_frame(window, cx, move |window, cx| {
            view::bring_window_to_front(window, cx);
            let _ = revealed.update(cx, |view, cx| view.begin(cx));
        });
        let closed = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = closed.update(cx, |view, cx| view.complete(cx));
            true
        });
        view
    })?;
    let owner = view.entity_id();
    cx.set_global(OnboardingWindow(handle));
    cx.on_window_closed(move |cx, closed_id| {
        if closed_id == handle.window_id() {
            hotkey::resume(owner, cx);
            let _ = cx.remove_global::<OnboardingWindow>();
        }
    })
    .detach();
    Ok(())
}

struct Onboarding {
    step: usize,
    settings: Settings,
    focus: FocusHandle,
    recording: bool,
    /// 刚录到的组合为什么不能用；录制继续，可以直接再按一组。
    rejected: Option<SharedString>,
    /// 已经真的呼出过一次剪贴板。
    tried: bool,
    /// 正在选不记录的应用，舞台上是应用列表。
    picking: bool,
    apps: Vec<ClipboardAppView>,
    app_search: TextInput,
    app_scroll: ScrollHandle,
    icons: Entity<KpImageCache>,

    pages: Vec<Page>,
    /// 每一步的底部按钮，换页时交叉淡入淡出。
    footers: Vec<Spring>,
    dots: Vec<Spring>,
    dots_shown: Spring,
    entrance: Spring,
    mouse_row: Spring,
    success: Spring,

    flow: Spring,
    panel: Spring,
    /// 演示时面板上移，给下面的按键让位。
    lift: Spring,
    document: Spring,
    keys: Spring,
    press: Spring,
    picker: Spring,
    dissolve: Dissolve,
    demo: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Onboarding {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = core_host::core(cx).map_or_else(Settings::default, |core| core.settings());
        let step = if crate::selftest::active() {
            std::env::var("KP_ONBOARDING_STEP")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .map_or(0, |step| step.min(STEPS.len() - 1))
        } else {
            0
        };

        let focus = cx.focus_handle();
        let icons = cx.new(|_| KpImageCache::with_capacity(128));
        let app_search = TextInput::new(
            t("preferences:schema.settings.source.appTransfer.searchPlaceholder"),
            window,
            cx,
        );
        let mut subscriptions = vec![
            cx.observe(&icons, |_, _, cx| cx.notify()),
            app_search.on_change(cx, |_, _, cx| cx.notify()),
            cx.observe_global::<hotkey::RegistrationStatus>(|_, cx| cx.notify()),
            // 录制时按键只送到根节点：切到别的应用或焦点移到别的控件，就结束录制、恢复全局热键。
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.stop_recording(cx);
                }
            }),
            cx.on_blur(&focus, window, |view, _, cx| view.stop_recording(cx)),
        ];
        if let Some(events) = platform::core_events(cx) {
            subscriptions.push(
                cx.subscribe_in(&events, window, |view, _, event, window, cx| {
                    if let CoreEvent::SettingsUpdated { settings, .. } = event {
                        view.settings_changed(settings, window, cx);
                    }
                }),
            );
        }
        if let Some(events) = cx
            .try_global::<platform::Panel>()
            .map(|panel| panel.events().clone())
        {
            subscriptions.push(cx.subscribe(&events, |view, _, event, cx| {
                if *event == PanelEvent::Shown {
                    view.panel_opened(cx);
                }
            }));
        }

        let gentle = |value: bool| Spring::at(f32::from(value), intro::GENTLE);
        let lively = |value: bool| Spring::at(f32::from(value), intro::LIVELY);
        let mut view = Self {
            step,
            focus,
            recording: false,
            rejected: None,
            tried: false,
            picking: false,
            apps: Vec::new(),
            app_search,
            app_scroll: ScrollHandle::new(),
            icons,
            pages: (0..STEPS.len())
                .map(|index| {
                    if index == step {
                        Page::first()
                    } else {
                        Page::away()
                    }
                })
                .collect(),
            footers: (0..STEPS.len())
                .map(|index| gentle(index == step))
                .collect(),
            dots: (0..STEPS.len())
                .map(|index| gentle(index == step))
                .collect(),
            dots_shown: gentle(step > 0),
            entrance: Spring::at(0., intro::ENTER),
            mouse_row: gentle(side_button(&settings).is_some()),
            success: gentle(false),
            flow: Spring::at(intro::HANDOFF_FLOW, intro::FLOW),
            panel: lively(true),
            lift: gentle(false),
            document: gentle(false),
            keys: lively(false),
            press: Spring::at(0., Feel::new(0.16, 1.)),
            picker: lively(false),
            dissolve: Dissolve::new(),
            demo: None,
            settings,
            _subscriptions: subscriptions,
        };
        view.load_apps(cx);
        view
    }

    fn load_apps(&mut self, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        cx.spawn(async move |view, cx| match core.list_all_apps().await {
            Ok(apps) => {
                let _ = view.update(cx, |view, cx| {
                    view.apps = apps;
                    cx.notify();
                });
            }
            Err(error) => log::warn!("could not load onboarding source apps: {error:#}"),
        })
        .detach();
    }

    /// 窗口露出来了：左栏内容入场。
    fn begin(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.pages.get_mut(self.step) {
            page.play(cx);
        }
        self.entrance.to_after(1., Duration::from_millis(160), cx);
        self.arrange(cx);
    }

    fn current(&self) -> Step {
        STEPS.get(self.step).copied().unwrap_or(Step::Welcome)
    }

    fn go(&mut self, to: usize, window: &Window, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        let forward = if to > self.step { 1. } else { -1. };
        if let Some(page) = self.pages.get_mut(self.step) {
            page.leave(-forward, cx);
        }
        if let Some(page) = self.pages.get_mut(to) {
            page.enter(forward, window, cx);
        }
        self.step = to;
        self.arrange(cx);
    }

    /// 圆点、按钮和舞台转到当前这一步的样子。
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let current = self.step;
        for (index, dot) in self.dots.iter_mut().enumerate() {
            dot.to(f32::from(index == current), cx);
        }
        for (index, footer) in self.footers.iter_mut().enumerate() {
            footer.to(f32::from(index == current), cx);
        }
        self.dots_shown.to(f32::from(current > 0), cx);
        self.flow.to(intro::HANDOFF_FLOW + 0.9 * current as f32, cx);

        let shortcut = self.current() == Step::Shortcut;
        self.document.to(f32::from(shortcut), cx);
        self.lift.to(f32::from(shortcut), cx);
        self.pick_apps(false, cx);
        if shortcut {
            self.demonstrate(cx);
        } else {
            self.demo = None;
            self.press.to(0., cx);
            self.keys.to(0., cx);
        }
    }

    /// 舞台上反复按键、面板跟着开合，直到用户自己按成功一次。
    fn demonstrate(&mut self, cx: &mut Context<Self>) {
        let possible = self.trigger().is_some();
        self.demo = None;
        self.press.to(0., cx);
        self.keys.to(f32::from(possible), cx);
        let playing = possible && !self.tried && !cx.reduce_motion();
        self.panel.to(f32::from(!playing), cx);
        cx.notify();
        if !playing {
            return;
        }

        self.demo = Some(cx.spawn(async move |view, cx| {
            for index in 0..DEMO_PRESSES {
                let open = index % 2 == 0;
                let pause = if open { DEMO_CLOSED } else { DEMO_OPEN };
                cx.background_executor().timer(pause).await;
                let pressed = view.update(cx, |view, cx| {
                    view.press.to(1., cx);
                    cx.notify();
                });
                cx.background_executor().timer(PRESS).await;
                let released = view.update(cx, |view, cx| {
                    view.press.to(0., cx);
                    view.panel.to(f32::from(open), cx);
                    cx.notify();
                });
                if pressed.is_err() || released.is_err() {
                    return;
                }
            }
        }));
    }

    /// 用户真的呼出了剪贴板。
    fn panel_opened(&mut self, cx: &mut Context<Self>) {
        if self.current() != Step::Shortcut || self.trigger().is_none() {
            return;
        }
        self.tried = true;
        self.success.to(1., cx);
        self.demonstrate(cx);
    }

    fn pick_apps(&mut self, picking: bool, cx: &mut Context<Self>) {
        self.picking = picking;
        self.panel.to(f32::from(!picking), cx);
        self.picker.to(f32::from(picking), cx);
        cx.notify();
    }

    fn settings_changed(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trigger = self.trigger();
        let language = self.settings.appearance.language;
        self.settings = settings.clone();
        self.mouse_row
            .to(f32::from(side_button(settings).is_some()), cx);
        if self.current() == Step::Shortcut && self.trigger() != trigger {
            self.tried = false;
            self.success.to(0., cx);
            self.demonstrate(cx);
        }
        if settings.appearance.language != language {
            window.set_window_title(&t("onboarding:welcome.title"));
            self.app_search.set_placeholder(
                t("preferences:schema.settings.source.appTransfer.searchPlaceholder"),
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn update_settings(&self, patch: serde_json::Value, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            log::error!("onboarding cannot save settings without the core");
            return;
        };
        cx.spawn(async move |_, _| {
            if let Err(error) = core.update_settings(patch).await {
                log::error!("onboarding settings update failed: {error}");
            }
        })
        .detach();
    }

    /// 换主题或语言：旧画面淡出成新画面。
    fn update_appearance(
        &mut self,
        patch: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dissolve.begin(window, cx);
        self.update_settings(patch, cx);
        cx.notify();
    }

    /// 离开引导（完成、跳过、关闭窗口），以后不再自动弹出。
    fn complete(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(cx);
        if !self.settings.onboarding.completed {
            self.update_settings(json!({ "onboarding": { "completed": true } }), cx);
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.complete(cx);
        platform::request(cx, PanelCommand::Show(Trigger::now(TriggerSource::Ui)));
        window.remove_window();
    }

    fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = true;
        self.rejected = None;
        hotkey::suspend(cx.entity_id(), cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if !self.recording {
            return;
        }
        self.recording = false;
        self.rejected = None;
        hotkey::resume(cx.entity_id(), cx);
        cx.notify();
    }

    fn capture_shortcut(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.recording {
            return;
        }
        let modifiers = event.keystroke.modifiers;
        let plain = !modifiers.modified() && !modifiers.shift;
        let shortcut = match event.keystroke.key.to_ascii_lowercase().as_str() {
            "escape" => return self.stop_recording(cx),
            "backspace" | "delete" if plain => String::new(),
            _ => match view::shortcut_from_keystroke(&event.keystroke) {
                Some(shortcut) => shortcut,
                None => return,
            },
        };
        if let Some(other) =
            view::shortcut_conflicts_with_settings(OPEN_CLIPBOARD, &shortcut, &self.settings)
        {
            self.rejected = Some(view::shortcut_conflict_message(other));
            cx.notify();
            return;
        }
        self.stop_recording(cx);
        self.update_settings(values::patch(OPEN_CLIPBOARD, json!(shortcut)), cx);
    }

    /// 演示和试按用的组合键；只留了双击或侧键时没有。
    fn trigger(&self) -> Option<Vec<String>> {
        let shortcuts = &self.settings.shortcuts;
        if !shortcuts.open_clipboard.trim().is_empty() {
            return Some(text::shortcut_keys(&shortcuts.open_clipboard));
        }
        (cfg!(target_os = "windows") && shortcuts.win_v).then(|| text::shortcut_keys("Super+V"))
    }

    fn set_app_ignored(&mut self, id: &str, ignored: bool, cx: &mut Context<Self>) {
        let ids = &mut self.settings.clipboard.filters.excluded_app_ids;
        app_ids::set_app_listed(ids, id, ignored);
        let patch = json!({ "clipboard": { "filters": { "excludedAppIds": ids } } });
        self.update_settings(patch, cx);
        cx.notify();
    }
}

/// 鼠标侧键唤起选的是哪个键；关闭或选了中键时为 `None`。
fn side_button(settings: &Settings) -> Option<&'static str> {
    match settings.shortcuts.mouse_trigger {
        MouseTrigger::Back => Some("back"),
        MouseTrigger::Forward => Some("forward"),
        MouseTrigger::Disabled | MouseTrigger::Middle => None,
    }
}

// 左栏
impl Onboarding {
    fn render_page(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.pages.get_mut(index)?.present(window) {
            return None;
        }
        let step = STEPS.get(index)?;
        let (top, items) = match step {
            Step::Welcome => (intro::LOGO_TOP, self.welcome(window, cx)),
            #[cfg(target_os = "macos")]
            Step::Permissions => (72., self.permissions(window, cx)),
            Step::Shortcut => (72., self.shortcut(window, cx)),
            Step::Habits => (72., self.habits(window, cx)),
        };
        // 安装窗口交接过来时图标已经在这个位置，不再入场。
        let settled = *step == Step::Welcome;
        self.pages.get_mut(index)?.layer(window, |page, window| {
            let still = settled && page.showing_first();
            div().pb(unit(ACTION_HEIGHT + ACTION_BOTTOM + 12.)).child(
                div()
                    .id(("onboarding-page", index))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    // 横向占满左栏，换页滑动时右侧的开关不会被裁掉。
                    .mx(unit(-intro::PADDING))
                    .px(unit(intro::PADDING))
                    .pt(unit(top))
                    .children(items.into_iter().enumerate().map(|(index, item)| {
                        if still && index == 0 {
                            item.into_any_element()
                        } else {
                            page.item(index, item, window)
                        }
                    })),
            )
        })
    }

    fn welcome(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let entity = cx.entity().downgrade();
        let language = view::choices::segmented(
            "onboarding-language",
            t("onboarding:welcome.language"),
            ["zh-CN", "en-US"]
                .map(|value| {
                    let label = t(&format!(
                        "preferences:schema.settings.appearance.language.options.{value}"
                    ));
                    (value.into(), label)
                })
                .to_vec(),
            Some(match i18n::language() {
                i18n::Language::ZhCn => "zh-CN",
                i18n::Language::EnUs => "en-US",
            }),
            false,
            Rc::new(move |value, window, cx| {
                let patch = json!({ "appearance": { "language": value } });
                let _ = entity.update(cx, |view, cx| view.update_appearance(patch, window, cx));
            }),
            cx,
        );
        vec![
            div()
                .ml(unit(intro::LOGO_INSET))
                .child(intro::logo(intro::LOGO_SIZE)),
            intro::title(t("onboarding:welcome.title")).mt(unit(20.)),
            intro::lead(t("onboarding:welcome.description"), window, cx).mt(unit(8.)),
            div().mt(unit(22.)).flex().child(language),
        ]
    }

    #[cfg(target_os = "macos")]
    fn permissions(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let tokens = theme::semantic(cx);
        let open = Button::new("onboarding-accessibility", t("common:actions.open"))
            .accessibility_label(t(
                "preferences:schema.settings.permissions.accessibility.title",
            ))
            .on_click(|_, _, _| {
                if let Err(error) = kwikpaste_os::mac::permissions::open_accessibility_settings() {
                    log::warn!("accessibility settings could not be opened: {error}");
                }
            });
        vec![
            intro::heading(t("onboarding:permissions.title")),
            intro::lead(t("onboarding:permissions.description"), window, cx).mt(unit(6.)),
            view::row_frame(true, tokens)
                .mt(unit(12.))
                .child(view::row_label(
                    t("preferences:schema.settings.permissions.accessibility.title"),
                    text::paste_permission_description(),
                    tokens,
                ))
                .child(open),
        ]
    }

    fn shortcut(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let mut items = vec![
            intro::heading(t("onboarding:shortcut.title")),
            intro::lead(t("onboarding:shortcut.description"), window, cx).mt(unit(6.)),
            self.recorder_row(cx).mt(unit(8.)),
        ];
        #[cfg(target_os = "windows")]
        items.push(self.switch_row(
            "onboarding-win-v",
            t("onboarding:shortcut.winV"),
            t("onboarding:shortcut.winVDescription"),
            self.settings.shortcuts.win_v,
            |on| json!({ "shortcuts": { "winV": on } }),
            cx,
        ));
        let key = match self.settings.shortcuts.double_tap.key {
            DoubleTapKey::Alt => "Alt",
            DoubleTapKey::Shift => "Shift",
            DoubleTapKey::Command => "Command",
            DoubleTapKey::Control | DoubleTapKey::Disabled => "Control",
        };
        items.push(self.switch_row(
            "onboarding-double-tap",
            t_args(
                "onboarding:shortcut.doubleTap",
                &[("key", &text::format_shortcut(key))],
            ),
            SharedString::default(),
            self.settings.shortcuts.double_tap.key != DoubleTapKey::Disabled,
            |on| {
                let key = if on { "control" } else { "disabled" };
                json!({ "shortcuts": { "doubleTap": { "key": key } } })
            },
            cx,
        ));
        #[cfg(target_os = "windows")]
        items.push(self.side_button_row(window, cx));
        items.push(self.try_box(window, cx));
        items
    }

    fn recorder_row(&self, cx: &mut Context<Self>) -> Div {
        let tokens = theme::semantic(cx);
        let current = &self.settings.shortcuts.open_clipboard;
        let problem = self.rejected.clone().or_else(|| {
            view::shortcut_recorder_problem(
                OPEN_CLIPBOARD,
                current,
                &self.settings,
                self.recording,
                cx,
            )
        });
        let recorder = view::shortcut_recorder_button(
            OPEN_CLIPBOARD,
            current,
            &self.settings,
            self.recording,
            cx,
        )
        .accessibility_label(t("onboarding:shortcut.record"))
        .on_click(cx.listener(|view, _, window, cx| view.start_recording(window, cx)));
        div()
            .child(
                view::row_frame(true, tokens)
                    .child(view::row_label(
                        t("onboarding:shortcut.record"),
                        SharedString::default(),
                        tokens,
                    ))
                    .child(recorder),
            )
            .children(problem.map(|problem| {
                div()
                    .pb(unit(10.))
                    .kp_text(TextSize::Xs)
                    .text_color(tokens.status.danger.text)
                    .child(problem)
            }))
    }

    fn switch_row(
        &self,
        id: &'static str,
        title: SharedString,
        description: SharedString,
        on: bool,
        patch: impl Fn(bool) -> serde_json::Value + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = theme::semantic(cx);
        let entity = cx.entity().downgrade();
        view::row_frame(false, tokens)
            .child(view::row_label(title.clone(), description, tokens))
            .child(
                Switch::new(id)
                    .accessibility_label(title)
                    .checked(on)
                    .on_change(move |on, _, cx| {
                        let _ = entity.update(cx, |view, cx| view.update_settings(patch(on), cx));
                    }),
            )
    }

    /// 鼠标侧键：开关，打开后展开选后退键还是前进键。
    #[cfg(target_os = "windows")]
    fn side_button_row(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        const CHOICES: f32 = 46.;

        let chosen = side_button(&self.settings);
        let open = self.mouse_row.sample(window).clamp(0., 1.);
        let entity = cx.entity().downgrade();
        let row = self.switch_row(
            "onboarding-side-button",
            t("onboarding:shortcut.mouse"),
            t("onboarding:shortcut.mouseDescription"),
            chosen.is_some(),
            |on| {
                let button = if on { "back" } else { "disabled" };
                json!({ "shortcuts": { "mouseTrigger": button } })
            },
            cx,
        );
        div().child(row).when(open > 0., |item| {
            let choices = view::choices::segmented(
                "onboarding-side-button-choice",
                t("onboarding:shortcut.mouse"),
                vec![
                    ("back".into(), t("onboarding:shortcut.mouseBack")),
                    ("forward".into(), t("onboarding:shortcut.mouseForward")),
                ],
                chosen,
                false,
                Rc::new(move |value, _, cx| {
                    let patch = json!({ "shortcuts": { "mouseTrigger": value } });
                    let _ = entity.update(cx, |view, cx| view.update_settings(patch, cx));
                }),
                cx,
            );
            item.child(
                div()
                    .h(unit(CHOICES * open))
                    .overflow_hidden()
                    .opacity(open)
                    .flex()
                    .items_start()
                    .child(choices),
            )
        })
    }

    /// 「现在按一下 … 试试」；真的呼出剪贴板后变成绿色的「成功了」。
    fn try_box(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(keys) = self.trigger() else {
            return div();
        };
        let tokens = theme::semantic(cx);
        let colors = theme::components(cx).onboarding;
        let done = self.success.sample(window).clamp(0., 1.);
        let line = |icon: Icon, color, text: SharedString, opacity: f32| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .gap(unit(10.))
                .px(unit(14.))
                .opacity(opacity)
                .child(icon.size(rems(1.125)).color(color))
                .child(div().flex_1().min_w_0().truncate().child(text))
        };
        let shortcut = if cfg!(target_os = "macos") {
            keys.concat()
        } else {
            keys.join(" + ")
        };
        div()
            .relative()
            .mt(unit(12.))
            .h(unit(44.))
            .rounded(theme::radius::MD)
            .bg(mix(colors.try_background, colors.done_background, done))
            .kp_text(TextSize::Sm)
            .when(done < 1., |item| {
                item.child(line(
                    Icon::new(IconName::Keyboard),
                    tokens.accent.solid,
                    t_args("onboarding:shortcut.try", &[("shortcut", &shortcut)]),
                    1. - done,
                ))
            })
            .when(done > 0., |item| {
                item.child(line(
                    Icon::new(IconName::CircleCheck).scale(done),
                    tokens.status.success.solid,
                    t("onboarding:shortcut.tried"),
                    done,
                ))
            })
    }

    fn habits(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Div> {
        let tokens = theme::semantic(cx);
        let count = self.settings.clipboard.filters.excluded_app_ids.len();
        let ignored = view::row_frame(false, tokens)
            .child(view::row_label(
                t("onboarding:habits.ignored"),
                if count == 0 {
                    t("onboarding:habits.ignoredDescription")
                } else {
                    t_args(
                        "onboarding:habits.ignoredCount",
                        &[("count", &count.to_string())],
                    )
                },
                tokens,
            ))
            .child(
                Button::new(
                    "onboarding-pick-apps",
                    t(if self.picking {
                        "onboarding:actions.done"
                    } else {
                        "onboarding:actions.choose"
                    }),
                )
                .on_click(cx.listener(|view, _, _, cx| view.pick_apps(!view.picking, cx))),
            );
        let entity = cx.entity().downgrade();
        let current = values::get_choice(&values::to_json(&self.settings), "appearance.theme");
        let theme_choice = view::choices::segmented(
            "appearance.theme",
            t("preferences:schema.settings.appearance.theme.title"),
            ["auto", "light", "dark"]
                .map(|value| {
                    let label = t(&format!(
                        "preferences:schema.settings.appearance.theme.options.{value}"
                    ));
                    (value.into(), label)
                })
                .to_vec(),
            current.as_deref(),
            false,
            Rc::new(move |value, window, cx| {
                let patch = json!({ "appearance": { "theme": value } });
                let _ = entity.update(cx, |view, cx| view.update_appearance(patch, window, cx));
            }),
            cx,
        );
        vec![
            intro::heading(t("onboarding:habits.title")),
            intro::lead(t("onboarding:habits.description"), window, cx).mt(unit(6.)),
            self.switch_row(
                "onboarding-autostart",
                t("onboarding:habits.autostart"),
                t("onboarding:habits.autostartDescription"),
                self.settings.general.auto_start,
                |on| json!({ "general": { "autoStart": on } }),
                cx,
            )
            .border_0()
            .mt(unit(8.)),
            ignored,
            view::row_frame(false, tokens)
                .flex_col()
                .items_start()
                .gap(unit(10.))
                .child(
                    div()
                        .kp_text(TextSize::Sm)
                        .child(t("preferences:schema.settings.appearance.theme.title")),
                )
                .child(theme_choice),
        ]
    }

    fn render_dots(&mut self, window: &Window, cx: &App) -> Option<AnyElement> {
        let shown = self.dots_shown.sample(window);
        if shown == 0. {
            return None;
        }
        let tokens = theme::semantic(cx);
        let dots = self.dots.iter_mut().map(|dot| {
            let current = dot.sample(window).clamp(0., 1.);
            div()
                .h(unit(6.))
                .w(unit(6. + 14. * current))
                .rounded_full()
                .bg(mix(tokens.fill.strong, tokens.accent.solid, current))
        });
        Some(
            div()
                .absolute()
                .top(unit(44.))
                .left(unit(intro::PADDING))
                .flex()
                .gap(unit(6.))
                .opacity(shown)
                .children(dots)
                .into_any_element(),
        )
    }

    /// 底部按钮。主按钮的底一直在，换页时只有文字交叉淡变。
    fn render_footer(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let current = self.step;
        let shown: Vec<f32> = self
            .footers
            .iter_mut()
            .map(|footer| footer.sample(window).clamp(0., 1.))
            .collect();
        // 当前这一步放在最上面，点得到。
        let mut order: Vec<usize> = (0..STEPS.len()).filter(|index| *index != current).collect();
        order.push(current);
        let layers: Vec<_> = order
            .into_iter()
            .filter_map(|index| {
                let opacity = shown.get(index).copied().filter(|shown| *shown > 0.)?;
                let [secondary, primary] = self.actions(index, cx);
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .gap(unit(8.))
                        .opacity(opacity)
                        .child(div().w(unit(SECONDARY_WIDTH)).child(secondary))
                        .child(div().flex_1().child(primary)),
                )
            })
            .collect();
        let entrance = self.entrance.sample(window);
        let below = unit(18.).to_pixels(window.rem_size()) * (1. - entrance);
        let row = div()
            .relative()
            .h(unit(ACTION_HEIGHT))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .left(unit(SECONDARY_WIDTH + 8.))
                    .rounded(theme::radius::MD)
                    .bg(theme::semantic(cx).accent.solid),
            )
            .children(layers);
        div()
            .absolute()
            .left(unit(intro::PADDING))
            .right(unit(intro::PADDING))
            .bottom(unit(ACTION_BOTTOM))
            .child(faded(row, entrance, point(px(0.), below)))
            .into_any_element()
    }

    /// 某一步的次要按钮和主按钮。
    fn actions(&self, index: usize, cx: &mut Context<Self>) -> [Button; 2] {
        let button = |name: &str, label: &str| {
            Button::new(format!("onboarding-{name}-{index}"), t(label))
                .size(ButtonSize::Large)
                .full_width()
        };
        let secondary = if index == 0 {
            button("skip", "onboarding:actions.skip")
                .ghost()
                .on_click(cx.listener(|view, _, window, cx| {
                    view.complete(cx);
                    window.remove_window();
                }))
        } else {
            button("back", "onboarding:actions.back")
                .on_click(cx.listener(move |view, _, window, cx| view.go(index - 1, window, cx)))
        };
        let primary = if index + 1 == STEPS.len() {
            button("finish", "onboarding:actions.finish")
                .on_click(cx.listener(|view, _, window, cx| view.finish(window, cx)))
        } else {
            let label = if index == 0 {
                "onboarding:actions.start"
            } else {
                "onboarding:actions.next"
            };
            button("next", label)
                .on_click(cx.listener(move |view, _, window, cx| view.go(index + 1, window, cx)))
        };
        [secondary, primary.primary()]
    }
}

// 舞台
impl Onboarding {
    fn render_stage(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let rem = window.rem_size();
        let down = |distance: f32| point(px(0.), unit(distance).to_pixels(rem));
        let flow = self.flow.sample(window);
        let document = self.document.sample(window);
        let lift = self.lift.sample(window);
        let panel = self.panel.sample(window);
        let keys = self.keys.sample(window);
        let press = self.press.sample(window).clamp(0., 1.);
        let picker = self.picker.sample(window);
        let centered = || {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
        };

        stage::desktop(flow, cx)
            .when(document > 0., |stage| {
                let faint = theme::components(cx).onboarding.document_opacity;
                stage.child(centered().child(faded(
                    stage::document(cx),
                    document * faint,
                    down(-58. + 24. * (1. - document)),
                )))
            })
            .when(panel > 0., |stage| {
                stage.child(centered().child(faded(
                    stage::panel([(1., 0.); stage::CARDS], rem, cx),
                    // 先显出来再滑到位，半透明的时间短，后面的文档不会一直透着。
                    panel * 1.8,
                    down(-40. * lift + 26. * (1. - panel)),
                )))
            })
            .when_some(self.trigger().filter(|_| keys > 0.), |stage, trigger| {
                let trigger = trigger.into_iter().map(SharedString::from).collect();
                stage.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(unit(48.))
                        .flex()
                        .justify_center()
                        .child(faded(
                            stage::keycaps(trigger, press, rem, cx),
                            keys,
                            down(24. * (1. - keys)),
                        )),
                )
            })
            .when(picker > 0., |stage| {
                let list = self.render_picker(window, cx);
                stage.child(centered().child(faded(list, picker * 1.8, down(26. * (1. - picker)))))
            })
    }

    /// 选不记录的应用：搜索框和应用列表，点一行就切换。
    fn render_picker(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tokens = theme::semantic(cx);
        let query = self.app_search.value(cx);
        let ignored = &self.settings.clipboard.filters.excluded_app_ids;
        let rows: Vec<_> = self
            .apps
            .iter()
            .filter(|app| view::app_matches_query(app, &query))
            .map(|app| {
                let id = app.id.clone();
                let name = if app.name.is_empty() { &id } else { &app.name };
                let name = SharedString::from(name.clone());
                let checked = app_ids::contains_app(ignored, &id);
                let entity = cx.entity().downgrade();
                let toggle = Rc::new(move |cx: &mut App| {
                    let _ = entity.update(cx, |view, cx| view.set_app_ignored(&id, !checked, cx));
                });
                let clicked = toggle.clone();
                div()
                    .id(SharedString::from(format!("onboarding-app-{}", app.id)))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(unit(10.))
                    .h(unit(36.))
                    .px(unit(8.))
                    .rounded(theme::radius::SM)
                    .cursor_pointer()
                    .hover(|style| style.bg(tokens.fill.hover))
                    .on_click(move |_, _, cx| clicked(cx))
                    .child(self.app_icon(app.icon_path.as_deref(), window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .kp_text(TextSize::Sm)
                            .child(name.clone()),
                    )
                    .child(
                        Checkbox::new(format!("onboarding-ignore-{}", app.id))
                            .accessibility_label(name)
                            .checked(checked)
                            .on_change(move |_, _, cx| toggle(cx)),
                    )
            })
            .collect();
        stage::surface(320., cx)
            .occlude()
            .h(unit(400.))
            .child(div().p(unit(12.)).child(Input::search(&self.app_search)))
            .child(
                ScrollArea::new("onboarding-apps", &self.app_scroll)
                    .flex_1()
                    .px(unit(8.))
                    .pb(unit(8.))
                    .children(rows),
            )
    }

    /// 应用图标只解码到物理显示尺寸。
    fn app_icon(
        &self,
        path: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = rems(1.25);
        let tokens = theme::semantic(cx);
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            return view::app_icon(None, tokens);
        };
        let physical = (size.to_pixels(window.rem_size()).as_f32() * window.scale_factor()).ceil();
        let key = ImageKey {
            modified: None,
            path: path_of(path),
            width: physical as u32,
            height: physical as u32,
            resize: ResizeMode::Contain,
        };
        match self
            .icons
            .update(cx, |icons, cx| icons.request(key, window, cx))
        {
            ImageState::Ready(image) => img(ImageSource::Render(image))
                .size(size)
                .into_any_element(),
            ImageState::Loading => div().size(size).into_any_element(),
            ImageState::Failed => view::app_icon(None, tokens),
        }
    }
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.step;
        // 正在离开的页垫在下面。
        let mut left: Vec<AnyElement> = (0..STEPS.len())
            .filter(|index| *index != current)
            .chain([current])
            .filter_map(|index| self.render_page(index, window, cx))
            .collect();
        left.extend(self.render_dots(window, cx));
        left.push(self.render_footer(window, cx));
        let stage = self.render_stage(window, cx);
        div()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event, _, cx| view.capture_shortcut(event, cx)))
            .child(intro::frame(left, stage, cx))
            .children(self.dissolve.layer(window, cx))
    }
}
