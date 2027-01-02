//! 翻译那一页的设置：引擎、两种语言、两个开关、AI 接口和清除译文。
//!
//! AI 接口的四项存在 core 的扩展状态文件里（不进 settings.json）：单行输入框失焦或回车时保存，
//! 提示词改了就保存。

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, radians, rems,
};
use kwikpaste_core::settings::{Settings, TranslateEngineKind};
use kwikpaste_core::translate::{self, HY_MT_MODELS, TOKENHUB_URL, TranslateAiConfig};
use kwikpaste_ui::{
    Button, DialogSpec, Icon, IconName, Input, KpStyled as _, Select, SelectOption, SelectState,
    TextArea, TextAreaInput, TextInput, form_dialog,
    theme::{self, TextSize, space},
    toast::{self, Toast},
};
use serde_json::json;

use super::{CONTROL_WIDTH, Preferences, row_frame, row_label, section_block, setting_row};
use crate::{clipboard::model::translation::language_name, core_host, i18n};

/// AI 接口预设：标识、地址、建议的模型。选了就填好地址和模型，都可以再改。
const PRESETS: [(&str, &str, &str); 8] = [
    ("hyLite", TOKENHUB_URL, HY_MT_MODELS[0]),
    ("hyPlus", TOKENHUB_URL, HY_MT_MODELS[1]),
    ("hyPro", TOKENHUB_URL, HY_MT_MODELS[2]),
    ("deepseek", "https://api.deepseek.com", "deepseek-flash"),
    (
        "zhipu",
        "https://open.bigmodel.cn/api/paas/v4",
        "glm-4.7-flash",
    ),
    (
        "bailian",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "qwen-flash",
    ),
    (
        "siliconflow",
        "https://api.siliconflow.cn/v1",
        "tencent/Hunyuan-MT-7B",
    ),
    ("ollama", "http://localhost:11434/v1", "translategemma"),
];

fn key(name: &str) -> SharedString {
    i18n::t(&format!("preferences:extensions.translate.{name}"))
}

fn engine_value(engine: TranslateEngineKind) -> &'static str {
    match engine {
        TranslateEngineKind::Free => "free",
        TranslateEngineKind::Google => "google",
        TranslateEngineKind::Microsoft => "microsoft",
        TranslateEngineKind::Volc => "volc",
        TranslateEngineKind::Transmart => "transmart",
        TranslateEngineKind::Ai => "ai",
    }
}

fn engine_options() -> Vec<SelectOption> {
    Vec::from(
        ["free", "google", "microsoft", "volc", "transmart", "ai"]
            .map(|value| SelectOption::new(value, key(&format!("engines.{value}")))),
    )
}

/// 截图页只读显示的当前翻译设置：两种语言和引擎。
pub(super) fn summary(settings: &Settings) -> SharedString {
    let options = &settings.extensions.translate;
    let (first, second) = translate::languages(options, settings.appearance.language);
    i18n::t_args(
        "preferences:extensions.screenshot.translateSummary",
        &[
            ("first", language_name(&first)),
            ("second", language_name(&second)),
            (
                "engine",
                &key(&format!("engines.{}", engine_value(options.engine))),
            ),
        ],
    )
}

/// 语言选项。`follow`：最前面加「跟随界面语言」（值是空串）；`exclude`：去掉这一种。
fn language_options(follow: bool, exclude: Option<&str>) -> Vec<SelectOption> {
    let mut options = Vec::new();
    if follow {
        options.push(SelectOption::new("", key("followInterface")));
    }
    options.extend(
        translate::LANGUAGES
            .iter()
            .copied()
            .filter(|code| Some(*code) != exclude)
            .map(|code| SelectOption::new(code, language_name(code))),
    );
    options
}

/// 预设选项：最前面是「自定义」。
fn preset_options() -> Vec<SelectOption> {
    std::iter::once("custom")
        .chain(PRESETS.iter().map(|(id, _, _)| *id))
        .map(|id| SelectOption::new(id, key(&format!("ai.presets.{id}"))))
        .collect()
}

/// 混元三档共用地址，需要同时匹配模型。其他服务保留原来的地址匹配规则。
fn preset_of(base_url: &str, model: &str) -> &'static str {
    let base_url = base_url.trim().trim_end_matches('/');
    PRESETS
        .iter()
        .find(|(_, url, suggested)| {
            *url == base_url && (base_url != TOKENHUB_URL || *suggested == model.trim())
        })
        .map_or("custom", |(id, _, _)| id)
}

/// 翻译设置用到的控件状态，随偏好窗口存活。
pub(super) struct TranslateControls {
    engine: SelectState,
    first: SelectState,
    second: SelectState,
    preset: SelectState,
    base_url: TextInput,
    api_key: TextInput,
    model: TextInput,
    prompt: TextAreaInput,
    /// 已经存盘的 AI 接口配置，内容没变时不重复写。
    saved: TranslateAiConfig,
    /// 还没写盘的最新 AI 接口配置。同一时间只跑一个写入，写完接着写这里最新的一份，
    /// 盘上最后留下的总是最后一次改的内容。
    pending: Rc<Cell<Option<TranslateAiConfig>>>,
    /// 是否有写入在跑。
    writing: Rc<Cell<bool>>,
    /// 「更多选项」（提示词）是否展开，只在这个窗口存活期间保留。
    /// 展开提示词后只在首次布局时补齐编辑框，手动滚动不再触发。
    prompt_reveal: Option<Rc<Cell<bool>>>,
}

impl TranslateControls {
    pub(super) fn new(
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) -> (Self, Vec<Subscription>) {
        let options = &settings.extensions.translate;
        let (first_language, second_language) =
            translate::languages(options, settings.appearance.language);
        let saved = core_host::core(cx)
            .map(|core| core.translate_ai_config())
            .unwrap_or_default();

        let engine = SelectState::new(
            engine_options(),
            Some(engine_value(options.engine)),
            window,
            cx,
        );
        let first = SelectState::new(
            language_options(true, None),
            Some(options.first_language.as_str()),
            window,
            cx,
        );
        let second = SelectState::new(
            language_options(false, Some(first_language.as_str())),
            Some(second_language.as_str()),
            window,
            cx,
        );
        let preset = SelectState::new(
            preset_options(),
            Some(preset_of(&saved.base_url, &saved.model)),
            window,
            cx,
        );
        let base_url = TextInput::new("https://api.example.com/v1", window, cx);
        base_url.set_value(saved.base_url.clone(), window, cx);
        let api_key = TextInput::new("sk-…", window, cx);
        api_key.set_value(saved.api_key.clone(), window, cx);
        let model = TextInput::new(key("ai.model"), window, cx);
        model.set_value(saved.model.clone(), window, cx);
        // 多行框换不了占位文字，标题和说明就在它上面，不另给占位。
        let prompt = TextAreaInput::new(SharedString::default(), 3, 8, window, cx);
        prompt.set_value(saved.prompt.clone(), window, cx);

        let subscriptions = vec![
            engine.on_change(cx, |this, value, cx| {
                if let Some(value) = value {
                    this.update("extensions.translate.engine", json!(value.as_ref()), cx);
                }
            }),
            first.on_change(cx, |this, value, cx| {
                if let Some(value) = value {
                    this.update(
                        "extensions.translate.firstLanguage",
                        json!(value.as_ref()),
                        cx,
                    );
                }
            }),
            second.on_change(cx, |this, value, cx| {
                if let Some(value) = value {
                    this.update(
                        "extensions.translate.secondLanguage",
                        json!(value.as_ref()),
                        cx,
                    );
                }
            }),
            preset.on_change_in(window, cx, |this, value, window, cx| {
                if let Some(value) = value {
                    this.select_translate_preset(&value, window, cx);
                }
            }),
            base_url.on_commit(window, cx, |this, _, window, cx| {
                this.translate.check_endpoint(window, cx);
                this.save_translate_ai(cx);
                this.translate.sync_preset(window, cx);
            }),
            api_key.on_commit(window, cx, |this, _, _, cx| this.save_translate_ai(cx)),
            model.on_commit(window, cx, |this, _, window, cx| {
                this.save_translate_ai(cx);
                this.translate.sync_preset(window, cx);
            }),
            prompt.on_change(cx, |this, _, cx| this.save_translate_ai(cx)),
        ];
        let controls = Self {
            engine,
            first,
            second,
            preset,
            base_url,
            api_key,
            model,
            prompt,
            saved,
            pending: Rc::default(),
            writing: Rc::default(),
            prompt_reveal: None,
        };
        (controls, subscriptions)
    }

    /// 设置变了：下拉跟着当前设置走，第二语言的选项里去掉首选语言。
    pub(super) fn sync(&self, settings: &Settings, window: &mut Window, cx: &mut App) {
        let options = &settings.extensions.translate;
        let (first, second) = translate::languages(options, settings.appearance.language);
        self.engine.set_options(engine_options(), window, cx);
        self.engine
            .set_value(engine_value(options.engine), window, cx);
        self.first
            .set_options(language_options(true, None), window, cx);
        self.first.set_value(&options.first_language, window, cx);
        self.second
            .set_options(language_options(false, Some(first.as_str())), window, cx);
        self.second.set_value(&second, window, cx);
    }

    /// 切换界面语言后：选项和占位文字换成新语言，跟随界面语言的首选语言也跟着变。
    pub(super) fn relabel(&self, settings: &Settings, window: &mut Window, cx: &mut App) {
        self.preset.set_options(preset_options(), window, cx);
        self.model.set_placeholder(key("ai.model"), window, cx);
        self.sync(settings, window, cx);
    }

    /// 关窗前提交正在编辑的单行输入框：移除窗口不会再发失焦。
    pub(super) fn commit_if_focused(&self, window: &Window, cx: &mut App) {
        for input in [&self.base_url, &self.api_key, &self.model] {
            input.commit_if_focused(window, cx);
        }
    }

    /// 扩展装卸之后重读 AI 接口配置：卸载会把状态文件一起删掉。
    pub(super) fn reload_ai(&mut self, window: &mut Window, cx: &mut App) {
        let ai = core_host::core(cx)
            .map(|core| core.translate_ai_config())
            .unwrap_or_default();
        if ai == self.saved {
            return;
        }
        self.base_url.set_value(ai.base_url.clone(), window, cx);
        self.api_key.set_value(ai.api_key.clone(), window, cx);
        self.model.set_value(ai.model.clone(), window, cx);
        self.prompt.set_value(ai.prompt.clone(), window, cx);
        self.saved = ai;
        self.sync_preset(window, cx);
    }

    fn sync_preset(&self, window: &mut Window, cx: &mut App) {
        self.preset.set_value(
            preset_of(&self.saved.base_url, &self.saved.model),
            window,
            cx,
        );
    }

    /// 切换混元档位可复用同一密钥；不能把其他服务的密钥发往腾讯或反过来。
    fn check_endpoint(&self, window: &mut Window, cx: &mut App) {
        let tokenhub = |s: &str| s.trim().trim_end_matches('/') == TOKENHUB_URL;
        if tokenhub(&self.saved.base_url) != tokenhub(&self.base_url.value(cx)) {
            self.api_key.set_value(String::new(), window, cx);
        }
    }
}

impl Preferences {
    /// 在隔离偏好窗口中走同一个预设回调。测试只使用虚构的输入，不调用任何线上接口。
    #[cfg(all(debug_assertions, target_os = "windows"))]
    pub(super) fn test_translation_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let original = self.translate.saved.clone();
        let mut passed = true;
        let mut settings = self.settings.clone();
        settings.extensions.translate.engine = TranslateEngineKind::Ai;
        self.settings = super::values::Snapshot::new(settings);
        self.translate.sync(&self.settings, window, cx);
        self.select_translate_preset("deepseek", window, cx);
        for (id, expected, expected_key) in [
            ("hyLite", HY_MT_MODELS[0], ""),
            ("hyPlus", HY_MT_MODELS[1], "fixture"),
            ("hyPro", HY_MT_MODELS[2], "fixture"),
            ("deepseek", "deepseek-flash", ""),
        ] {
            self.translate.api_key.set_value("fixture", window, cx);
            self.translate.preset.set_value(id, window, cx);
            self.select_translate_preset(id, window, cx);
            self.translate.sync_preset(window, cx);
            passed &= self.translate.preset.selected_value(cx).as_deref() == Some(id)
                && self.translate.model.value(cx).as_ref() == expected
                && (self.translate.base_url.value(cx).as_ref() == TOKENHUB_URL)
                    == (id != "deepseek")
                && self.translate.api_key.value(cx).as_ref() == expected_key
                && self.render_translate(cx).len() == 4
                && self.translate_ai_rows(cx).len() >= 5;
        }
        self.translate
            .base_url
            .set_value(original.base_url, window, cx);
        self.translate
            .api_key
            .set_value(original.api_key, window, cx);
        self.translate.model.set_value(original.model, window, cx);
        self.save_translate_ai(cx);
        let writing = self.translate.writing.clone();
        cx.spawn(async move |_, cx| {
            for _ in 0..100 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                if !writing.get() {
                    break;
                }
            }
            if !passed || writing.get() {
                log::error!("translation preset test failed");
                std::process::exit(1);
            }
            eprintln!("translation presets passed");
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// 选择预设只更新用户选中的接口，不改变翻译引擎和自定义提示词。
    fn select_translate_preset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, url, model)) = PRESETS.iter().find(|(preset, _, _)| *preset == id) {
            self.translate.base_url.set_value(*url, window, cx);
            self.translate.model.set_value(*model, window, cx);
            self.translate.check_endpoint(window, cx);
            self.save_translate_ai(cx);
        }
    }

    /// 把输入框里的内容存成 AI 接口配置；和已存的一样就不写。
    ///
    /// 提示词每敲一个字都会来一次，并行写盘时旧内容可能最后落盘，所以写入排成一个：
    /// 正在写时只记下最新的一份，写完再写它。写入任务不随窗口关闭取消。
    fn save_translate_ai(&mut self, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let controls = &self.translate;
        let ai = TranslateAiConfig {
            base_url: controls.base_url.value(cx).trim().to_owned(),
            api_key: controls.api_key.value(cx).trim().to_owned(),
            model: controls.model.value(cx).trim().to_owned(),
            prompt: controls.prompt.value(cx).to_string(),
        };
        if ai == controls.saved {
            return;
        }
        self.translate.saved = ai.clone();
        self.translate.pending.set(Some(ai));
        if self.translate.writing.replace(true) {
            return;
        }
        let pending = self.translate.pending.clone();
        let writing = self.translate.writing.clone();
        cx.spawn(async move |_, _| {
            while let Some(ai) = pending.take() {
                if let Err(err) = core.set_translate_ai_config(ai).await {
                    log::warn!("translate AI config was not saved: {err}");
                }
            }
            writing.set(false);
        })
        .detach();
    }

    /// 用稳定的字段名追踪焦点，让键盘进入下一组时滚动到对应的整行。
    fn translation_row(
        &self,
        first: bool,
        name: &'static str,
        description: SharedString,
        control: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = setting_row(
            first,
            key(name),
            description,
            Some(control),
            theme::semantic(cx),
        );
        self.target_row(name, row, cx)
    }

    /// 先选择引擎和语言，AI 配置紧随其后。显示行为和批量清理分别操作。
    pub(super) fn render_translate(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tokens = theme::semantic(cx);
        let controls = &self.translate;
        let options = &self.settings.extensions.translate;
        let select = |state: &SelectState, label: SharedString| {
            Select::new(state)
                .width(CONTROL_WIDTH)
                .accessibility_label(label)
                .into_any_element()
        };
        let none = SharedString::default;

        let languages = vec![
            self.translation_row(
                true,
                "engine",
                if options.engine == TranslateEngineKind::Ai {
                    none()
                } else {
                    key("engineDescription")
                },
                select(&controls.engine, key("engine")),
                cx,
            ),
            self.translation_row(
                false,
                "firstLanguage",
                key("firstLanguageDescription"),
                select(&controls.first, key("firstLanguage")),
                cx,
            ),
            self.translation_row(
                false,
                "secondLanguage",
                none(),
                select(&controls.second, key("secondLanguage")),
                cx,
            ),
        ];
        let mut blocks = vec![section_block(
            Some(key("languageGroup")),
            None,
            languages,
            tokens,
        )];
        if options.engine == TranslateEngineKind::Ai {
            blocks.push(section_block(
                Some(key("engines.ai")),
                None,
                self.translate_ai_rows(cx),
                tokens,
            ));
        }
        let behavior = vec![
            self.translation_row(
                true,
                "showOnCards",
                key("showOnCardsDescription"),
                self.render_lan_switch(
                    "extensions.translate.showOnCards",
                    options.show_on_cards,
                    key("showOnCards"),
                    cx,
                ),
                cx,
            ),
            self.translation_row(
                false,
                "auto",
                key("autoDescription"),
                self.render_lan_switch("extensions.translate.auto", options.auto, key("auto"), cx),
                cx,
            ),
        ];
        blocks.push(section_block(
            Some(key("behaviorGroup")),
            None,
            behavior,
            tokens,
        ));

        let clear = {
            let entity = cx.entity().downgrade();
            Button::new("translate-clear", key("clearConfirm")).on_click(move |_, window, cx| {
                if let Some(entity) = entity.upgrade() {
                    entity.update(cx, |this, cx| this.clear_translations(window, cx));
                }
            })
        };
        let clear = self.translation_row(
            true,
            "clear",
            key("clearDescription"),
            clear.into_any_element(),
            cx,
        );
        blocks.push(section_block(None, None, vec![clear], tokens));
        blocks
    }

    /// 接口预设和凭据只在选择 AI 引擎时显示，提示词按需展开。
    fn translate_ai_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tokens = theme::semantic(cx);
        let controls = &self.translate;
        let input = |state: &TextInput, label: SharedString| {
            Input::new(state)
                .width(CONTROL_WIDTH)
                .accessibility_label(label)
                .into_any_element()
        };
        let mut rows = vec![
            self.translation_row(
                true,
                "ai.preset",
                key("ai.presetDescription"),
                Select::new(&controls.preset)
                    .width(CONTROL_WIDTH)
                    .accessibility_label(key("ai.preset"))
                    .into_any_element(),
                cx,
            ),
            self.translation_row(
                false,
                "ai.baseUrl",
                key("ai.baseUrlDescription"),
                input(&controls.base_url, key("ai.baseUrl")),
                cx,
            ),
            self.translation_row(
                false,
                "ai.apiKey",
                SharedString::default(),
                input(&controls.api_key, key("ai.apiKey")),
                cx,
            ),
            self.translation_row(
                false,
                "ai.model",
                key("ai.modelDescription"),
                input(&controls.model, key("ai.model")),
                cx,
            ),
        ];
        let expanded = controls.prompt_reveal.is_some();
        rows.push(
            self.target_row(
                "extensions.translate.expandPrompt",
                row_frame(false, tokens)
                    .child(
                        div()
                            .id("translate-more-options")
                            .role(gpui::Role::Button)
                            .aria_label(key("ai.prompt"))
                            .aria_expanded(expanded)
                            .tab_index(0)
                            .rounded(theme::radius::MD)
                            .hover(|style| style.bg(tokens.fill.faint))
                            .focus_visible(|style| style.bg(tokens.accent.subtle))
                            .mx(space(-1.))
                            .px(space(1.))
                            .min_h(space(8.))
                            .flex()
                            .items_center()
                            .gap(space(2.))
                            .flex_1()
                            .cursor_pointer()
                            .kp_text(TextSize::Sm)
                            .text_color(tokens.text.secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.translate.prompt_reveal = this
                                    .translate
                                    .prompt_reveal
                                    .is_none()
                                    .then(|| Rc::new(Cell::new(true)));
                                cx.notify();
                            }))
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(rems(1.))
                                    .color(tokens.text.muted)
                                    .when(!expanded, |icon| {
                                        icon.rotate(radians(-std::f32::consts::FRAC_PI_2))
                                    }),
                            )
                            .child(key("ai.prompt")),
                    )
                    .into_any_element(),
                cx,
            ),
        );
        if let Some(reveal) = controls.prompt_reveal.clone() {
            let scroll = self.detail_scroll.clone();
            rows.push(
                self.target_row(
                    "extensions.translate.prompt",
                    row_frame(false, tokens)
                        .on_children_prepainted(move |bounds, window, _| {
                            if reveal.replace(false)
                                && let Some(editor) = bounds.first()
                            {
                                super::search::scroll_row_into_view(&scroll, *editor, None, window);
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(space(2.))
                                .child(row_label(
                                    SharedString::default(),
                                    key("ai.promptDescription"),
                                    tokens,
                                ))
                                .child(
                                    TextArea::new(&controls.prompt)
                                        .accessibility_label(key("ai.prompt")),
                                ),
                        )
                        .into_any_element(),
                    cx,
                ),
            );
        }
        rows
    }

    /// 确认后删掉所有译文，结果用提示告知。
    fn clear_translations(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(core) = core_host::core(cx).cloned() else {
            return;
        };
        let answer = form_dialog(
            DialogSpec::new(key("clear"))
                .ok_text(key("clearConfirm"))
                .cancel_text(i18n::t("common:actions.cancel"))
                .danger(),
            move |_, _| {
                div()
                    .kp_text(TextSize::Sm)
                    .child(key("clearContent"))
                    .into_any_element()
            },
            window,
            cx,
        );
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                let result = core.clear_translations().await;
                let _ = entity.update_in(cx, |_, window, cx| {
                    let toast = match result {
                        Ok(()) => Toast::success(key("cleared")),
                        Err(error) => Toast::error(error.to_string()),
                    };
                    toast::show(toast, window, cx);
                });
            })
            .detach();
    }
}
