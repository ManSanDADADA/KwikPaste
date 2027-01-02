//! 「字体」下拉框：默认字体、可按需安装的 MiSans VF、推荐中文字体和其余系统字体。

use gpui::{Context, SharedString, Window};
use kwikpaste_ui::{
    SelectOption, SelectState,
    toast::{self, Toast},
};
use kwikpaste_updater::misans::FAMILY as MISANS_VF;
use serde_json::json;

use super::Preferences;
use crate::{
    core_host,
    fonts::{self, State},
    i18n,
};

pub(super) const ID: &str = "appearance.fontFamily";
const DOWNLOAD: &str = "download-misans";

/// 排在前面的中文字体（英文家族名）。
const RECOMMENDED: &[&str] = &[
    "Noto Sans SC",
    "Source Han Sans CN",
    "Source Han Sans SC",
    "LXGW WenKai",
    "LXGW WenKai Lite",
    "HarmonyOS Sans SC",
    "MiSans",
];

/// 本机的一个字体家族。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Family {
    /// 存进设置的名字。
    name: String,
    /// 显示的名字。
    label: String,
    chinese: bool,
}

/// 中文界面选了不带中文的字体，只有字母和数字会变，看起来像没切换，所以不列；正在用的那款除外，
/// 否则下拉框显示的和实际用的对不上。
fn listed(family: &Family, current: &str, language: i18n::Language) -> bool {
    language != i18n::Language::ZhCn || family.chinese || family.name == current
}

/// 系统安装与快贴内安装的同名字体只列一次；两者都没有时才列下载动作。
fn options(
    families: &[Family],
    current: &str,
    language: i18n::Language,
    state: State,
) -> Vec<SelectOption> {
    let (mut recommended, mut rest): (Vec<_>, Vec<_>) = families
        .iter()
        .filter(|family| family.name != MISANS_VF && listed(family, current, language))
        .partition(|family| RECOMMENDED.contains(&family.name.as_str()));
    recommended.sort_by_key(|family| RECOMMENDED.iter().position(|item| *item == family.name));
    rest.sort_by_cached_key(|family| family.label.to_lowercase());

    let option = |family: &Family| SelectOption::new(family.name.clone(), family.label.clone());
    let mut options = vec![SelectOption::new("", default_label())];
    if state.installed() || families.iter().any(|family| family.name == MISANS_VF) {
        options.push(SelectOption::new(MISANS_VF, MISANS_VF));
    } else if !state.busy() {
        options.push(SelectOption::new(DOWNLOAD, label("download")));
    }
    options.extend(recommended.iter().copied().map(option));
    options.extend(rest.into_iter().map(option));
    options
}

fn label(key: &str) -> SharedString {
    i18n::t(&format!("preferences:schema.settings.{ID}.{key}"))
}

/// 下载中仍显示原来选中的字体，进度和可重试的失败提示放在设置行下方。
pub(super) fn status(state: State) -> SharedString {
    match state {
        State::Downloading(Some(100)) => label("installing"),
        State::Downloading(Some(percent)) => format!("{} {percent}%", label("downloading")).into(),
        State::Downloading(None) => label("downloading"),
        State::Failed => label("failed"),
        State::SaveFailed => label("saveFailed"),
        _ => SharedString::default(),
    }
}

/// 默认字体的名字；存着的字体已经卸载时下拉框也显示它，因为界面用的就是默认字体。
pub(super) fn default_label() -> SharedString {
    label("default")
}

/// 本机的字体，显示名用界面语言。在后台线程调用。
#[cfg(target_os = "windows")]
fn installed(_: &gpui::TextSystem) -> Vec<Family> {
    match kwikpaste_os::win::fonts::families(i18n::language().tag()) {
        Ok(families) => families
            .into_iter()
            .map(|family| Family {
                name: family.name,
                label: family.label,
                chinese: family.chinese,
            })
            .collect(),
        Err(error) => {
            log::warn!("installed fonts could not be listed: {error}");
            Vec::new()
        }
    }
}

/// 本机的字体，在后台线程调用。点开头的是系统内部字体。
#[cfg(target_os = "macos")]
fn installed(text_system: &gpui::TextSystem) -> Vec<Family> {
    text_system
        .all_font_names()
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .filter(|name| name != MISANS_VF || kwikpaste_os::mac::fonts::installed_family(name))
        .map(|name| Family {
            label: name.clone(),
            chinese: kwikpaste_os::mac::fonts::has_chinese(&name),
            name,
        })
        .collect()
}

impl Preferences {
    pub(super) fn misans_installed(&self, cx: &gpui::App) -> bool {
        State::current(cx).installed() || self.fonts.iter().any(|family| family.name == MISANS_VF)
    }

    pub(super) fn font_source(&self, cx: &gpui::App) -> SharedString {
        let current = &self.settings.appearance.font_family;
        if current == MISANS_VF && State::current(cx).installed() {
            return super::design::label("fontDownloaded");
        }
        if current.is_empty()
            || (!self.fonts.is_empty() && !self.fonts.iter().any(|f| f.name == *current))
        {
            return default_label();
        }
        super::design::label("fontInstalled")
    }

    /// 不切换到未安装的字体，也不自动联网。卸载必须在明确选择移除后执行。
    pub(super) fn open_font_sample(&self, window: &mut Window, cx: &mut Context<Self>) {
        use super::design::label;
        use gpui::{
            IntoElement as _, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _,
        };
        use kwikpaste_ui::{
            Button, DialogSpec, KpStyled as _, form_dialog,
            theme::{self, TextSize, space},
        };
        let installed = State::current(cx).installed();
        let source = if installed {
            label("fontDownloaded")
        } else if self.fonts.iter().any(|f| f.name == MISANS_VF) {
            label("fontInstalled")
        } else {
            label("fontAvailable")
        };
        let font = theme::ui_family(cx);
        let dialog = DialogSpec::new(i18n::t(
            "preferences:schema.settings.appearance.fontSample.title",
        ));
        let dialog = if installed {
            dialog.danger().ok_text(label("fontRemove"))
        } else {
            dialog.without_cancel()
        };
        let answer = form_dialog(
            dialog,
            move |_, cx| {
                let tokens = theme::semantic(cx);
                div()
                    .flex()
                    .flex_col()
                    .gap(space(3.))
                    .child(div().kp_text(TextSize::Sm).child(font.clone()))
                    .child(
                        div()
                            .p(space(3.))
                            .rounded(theme::radius::MD)
                            .bg(tokens.fill.subtle)
                            .text_size(space(4.5))
                            .line_height(space(7.))
                            .child(label("fontSample")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .justify_between()
                            .gap(space(1.))
                            .child(format!("{MISANS_VF} · {source}"))
                            .child(
                                Button::new("font-license", label("fontLicense"))
                                    .link()
                                    .small()
                                    .on_click(|_, _, cx| fonts::open_license(cx)),
                            ),
                    )
                    .when(installed, |body| {
                        body.child(
                            div()
                                .kp_text(TextSize::Xs)
                                .text_color(tokens.text.secondary)
                                .child(label("fontRemoveHint")),
                        )
                    })
                    .into_any_element()
            },
            window,
            cx,
        );
        let handle = self.window_handle;
        window
            .spawn(cx, async move |cx| {
                if answer.await.unwrap_or(false) && installed {
                    cx.update(|_, cx| fonts::remove(handle, cx)).ok();
                }
            })
            .detach();
    }

    /// 系统字体由 [`Self::refresh_fonts`] 在后台补上，期间先显示当前选择。
    pub(super) fn font_select(
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (SelectState, gpui::Subscription) {
        fonts::restore(cx);
        let mut options = options(&[], current, i18n::language(), State::current(cx));
        if !current.is_empty() && current != MISANS_VF {
            options.push(SelectOption::new(current.to_owned(), current.to_owned()));
        }
        let state = SelectState::searchable(options, Some(current), window, cx);
        let subscription = state.on_change_in(window, cx, |this, value, window, cx| {
            let Some(value) = value else {
                return;
            };
            if value == DOWNLOAD {
                this.sync_font_options(window, cx);
                if let Some(core) = core_host::core(cx)
                    && let Err(error) = core.ensure_online()
                {
                    toast::show(Toast::error(error.to_string()), window, cx);
                    return;
                }
                fonts::install(cx);
                return;
            }
            this.update(ID, json!(value.as_ref()), cx);
        });
        (state, subscription)
    }

    /// 重新读本机字体。打开窗口、切回窗口和切换界面语言时调用，刚装好的字体不用重启就能选。
    pub(super) fn refresh_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text_system = cx.text_system().clone();
        let fonts = cx
            .background_executor()
            .spawn(async move { installed(&text_system) });
        cx.spawn_in(window, async move |this, cx| {
            let fonts = fonts.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.fonts != fonts {
                    this.fonts = fonts;
                    this.sync_font_options(window, cx);
                }
            });
        })
        .detach();
    }

    /// 按当前字体列表和界面语言重建选项，选中项回到设置里的字体。
    pub(super) fn sync_font_options(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(state), Some(core)) = (self.selects.get(ID), core_host::core(cx)) else {
            return;
        };
        let current = core.settings().appearance.font_family;
        let options = options(&self.fonts, &current, i18n::language(), State::current(cx));
        state.set_options(options, window, cx);
        state.set_value(&current, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 名字里带 `SC` 或 `MiSans` 的当作有中文。
    fn values(
        names: &[&str],
        current: &str,
        language: i18n::Language,
        state: State,
    ) -> Vec<String> {
        let families = names
            .iter()
            .map(|name| Family {
                name: name.to_string(),
                label: name.to_string(),
                chinese: name.contains("SC") || name.contains("MiSans"),
            })
            .collect::<Vec<_>>();
        options(&families, current, language, state)
            .into_iter()
            .map(|option| option.value.to_string())
            .collect()
    }

    #[test]
    fn default_and_recommended_fonts_come_first() {
        assert_eq!(
            values(
                &["Verdana", "MiSans", "arial", "Noto Sans SC"],
                "",
                i18n::Language::EnUs,
                State::Missing
            ),
            ["", DOWNLOAD, "Noto Sans SC", "MiSans", "arial", "Verdana"]
        );
    }

    #[test]
    fn download_is_replaced_by_the_installed_family_and_can_be_retried() {
        for language in [i18n::Language::ZhCn, i18n::Language::EnUs] {
            assert_eq!(values(&[], "", language, State::Missing), ["", DOWNLOAD]);
            assert_eq!(values(&[], "", language, State::Failed), ["", DOWNLOAD]);
            assert_eq!(
                values(&[], "", language, State::Downloading(Some(25))),
                [""]
            );
            assert_eq!(values(&[], "", language, State::Ready), ["", MISANS_VF]);
            assert_eq!(
                values(&[MISANS_VF], "", language, State::Missing),
                ["", MISANS_VF]
            );
        }
    }

    #[test]
    fn installed_variable_font_is_not_duplicated_or_confused_with_static_misans() {
        assert_eq!(
            values(
                &["MiSans", MISANS_VF, "Arial"],
                MISANS_VF,
                i18n::Language::EnUs,
                State::Ready
            ),
            ["", MISANS_VF, "MiSans", "Arial"]
        );
    }

    #[test]
    fn the_chinese_interface_lists_chinese_fonts_and_the_one_in_use() {
        assert_eq!(
            values(
                &["Arial", "Verdana", "Yuppy SC", "MiSans"],
                "Arial",
                i18n::Language::ZhCn,
                State::Missing
            ),
            ["", DOWNLOAD, "MiSans", "Arial", "Yuppy SC"]
        );
    }
}
