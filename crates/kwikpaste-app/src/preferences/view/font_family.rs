//! 「字体」下拉框：默认字体、装了的推荐中文字体，再是本机其余的字体。中文界面只列带中文的字体。

use gpui::{Context, SharedString, Window};
use kwikpaste_ui::{SelectOption, SelectState};
use serde_json::json;

use super::Preferences;
use crate::{core_host, i18n};

pub(super) const ID: &str = "appearance.fontFamily";
const PATH: &str = "appearance.fontFamily";
/// 排在前面的中文字体（英文家族名）。
const RECOMMENDED: &[&str] = &[
    "Noto Sans SC",
    "Source Han Sans CN",
    "Source Han Sans SC",
    "LXGW WenKai",
    "LXGW WenKai Lite",
    "HarmonyOS Sans SC",
    "MiSans",
    "MiSans VF",
];
/// 没装 MiSans 时的入口，选它只打开官网：MiSans 的协议不允许单独分发字体，不能由我们提供下载。
const GET_MISANS: &str = "get-misans";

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

/// 列表的全部选项。
fn options(families: &[Family], current: &str, language: i18n::Language) -> Vec<SelectOption> {
    let (mut recommended, mut rest): (Vec<_>, Vec<_>) = families
        .iter()
        .filter(|family| listed(family, current, language))
        .partition(|family| RECOMMENDED.contains(&family.name.as_str()));
    recommended.sort_by_key(|family| RECOMMENDED.iter().position(|item| *item == family.name));
    rest.sort_by_key(|family| family.label.to_lowercase());

    let option = |family: &Family| SelectOption::new(family.name.clone(), family.label.clone());
    let mut options = vec![SelectOption::new("", default_label())];
    options.extend(recommended.iter().copied().map(option));
    if !recommended
        .iter()
        .any(|family| family.name.starts_with("MiSans"))
    {
        options.push(SelectOption::new(GET_MISANS, label("getMiSans")));
    }
    options.extend(rest.into_iter().map(option));
    options
}

fn label(key: &str) -> SharedString {
    i18n::t(&format!("preferences:schema.settings.{ID}.{key}"))
}

/// 默认字体的名字；存着的字体已经卸载时下拉框也显示它，因为界面用的就是默认字体。
pub(super) fn default_label() -> SharedString {
    label("default")
}

fn misans_url() -> &'static str {
    match i18n::language() {
        i18n::Language::EnUs => "https://hyperos.mi.com/font/en/",
        i18n::Language::ZhCn => "https://hyperos.mi.com/font/zh/",
    }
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
        .map(|name| Family {
            label: name.clone(),
            chinese: kwikpaste_os::mac::fonts::has_chinese(&name),
            name,
        })
        .collect()
}

impl Preferences {
    /// 下拉框先只有默认和当前字体，完整列表由 [`Self::refresh_fonts`] 补上。
    pub(super) fn font_select(
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (SelectState, gpui::Subscription) {
        let mut options = vec![SelectOption::new("", default_label())];
        if !current.is_empty() {
            options.push(SelectOption::new(current.to_owned(), current.to_owned()));
        }
        let state = SelectState::searchable(options, Some(current), window, cx);
        let subscription = state.on_change_in(window, cx, |this, value, window, cx| {
            let Some(value) = value else {
                return;
            };
            if value == GET_MISANS {
                this.sync_font_options(window, cx);
                cx.open_url(misans_url());
                return;
            }
            this.update(PATH, json!(value.as_ref()), cx);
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
        let options = options(&self.fonts, &current, i18n::language());
        state.set_options(options, window, cx);
        state.set_value(&current, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 名字里带 `SC` 或 `MiSans` 的当作有中文。
    fn values(names: &[&str], current: &str, language: i18n::Language) -> Vec<String> {
        let families = names
            .iter()
            .map(|name| Family {
                name: name.to_string(),
                label: name.to_string(),
                chinese: name.contains("SC") || name.contains("MiSans"),
            })
            .collect::<Vec<_>>();
        options(&families, current, language)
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
                i18n::Language::EnUs
            ),
            ["", "Noto Sans SC", "MiSans", "arial", "Verdana"]
        );
    }

    #[test]
    fn a_missing_misans_is_offered_before_the_other_fonts() {
        assert_eq!(
            values(&["Arial", "Noto Sans SC"], "", i18n::Language::EnUs),
            ["", "Noto Sans SC", GET_MISANS, "Arial"]
        );
    }

    #[test]
    fn the_chinese_interface_lists_chinese_fonts_and_the_one_in_use() {
        assert_eq!(
            values(
                &["Arial", "Verdana", "Yuppy SC", "MiSans"],
                "Arial",
                i18n::Language::ZhCn
            ),
            ["", "MiSans", "Arial", "Yuppy SC"]
        );
    }
}
