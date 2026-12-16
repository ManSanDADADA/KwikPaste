//! 设置中使用固定示例的剪贴板缩略图，避免打开设置时暴露历史记录。
use gpui::{
    AnyElement, App, Background, Context, Div, Hsla, ImageSource, InteractiveElement as _,
    IntoElement, ParentElement as _, PathBuilder, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::FluentBuilder as _, px,
};
use kwikpaste_core::settings::{GroupBarEntry, ListLayout, Material};
use kwikpaste_ui::{
    Icon, IconName, TooltipExt as _,
    theme::{self, px_rems as unit},
};

use super::{Preferences, logo};
use crate::{
    clipboard::{model::layout::LayoutSpec, view::group_bar_glyph},
    i18n::t,
};

/// 示例只由本地控制项选择。动态数据全部来自虚构文案和主题色。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum CardSample {
    #[default]
    Meeting,
    Text,
    Image,
    Files,
    Actions,
}

pub(super) const SAMPLE_CONTROLS: [(&str, CardSample); 7] = [
    ("appearance.headerRow", CardSample::Meeting),
    ("actions.visible", CardSample::Actions),
    ("paste.quickSnippets", CardSample::Meeting),
    ("paste.quickSnippetColors", CardSample::Meeting),
    ("appearance.textMaxLines", CardSample::Text),
    ("appearance.imageMaxHeight", CardSample::Image),
    ("appearance.fileMaxCount", CardSample::Files),
];

/// 图片高度由输入事件触发。失焦提交晚于下一行的 Focus，不能覆盖已切换的样本。
pub(super) fn sample_for_path(path: &str) -> Option<CardSample> {
    match path {
        "clipboard.display.textMaxLines" => Some(CardSample::Text),
        "clipboard.display.fileMaxCount" => Some(CardSample::Files),
        "clipboard.content.itemActions" => Some(CardSample::Actions),
        "clipboard.display.quickSnippets"
        | "clipboard.display.quickSnippetColors"
        | "clipboard.display.customLayout.headerRow"
        | "clipboard.display.density" => Some(CardSample::Meeting),
        _ => None,
    }
}

/// 先让页签随内容滚动，再释放预览占用的固定高度。保留足够高度编辑完整的一行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CardRegion {
    Fixed,
    Strip,
    Scrolling,
}

impl CardRegion {
    fn for_height(height: f32, expanded: bool) -> Self {
        if height >= 530. {
            Self::Fixed
        } else if height >= 310. && !expanded {
            Self::Strip
        } else {
            Self::Scrolling
        }
    }

    pub(super) fn pin_tabs(self) -> bool {
        self == Self::Fixed
    }

    pub(super) fn pin_sample(self) -> bool {
        self != Self::Scrolling
    }
}

pub(super) fn card_region(window: &Window, expanded: bool) -> CardRegion {
    let logical_height = window.viewport_size().height / window.rem_size() * 16.;
    CardRegion::for_height(logical_height, expanded)
}

impl Preferences {
    /// 缩略图使用主面板的排版参数和窗口字号，放大时每栏再展示一条记录。
    pub(super) fn appearance_preview(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let display = &self.settings.clipboard.display;
        let split = display.layout == ListLayout::Split;
        let expanded = self.preview_expanded;
        let compact = self.compact_page(window);
        let width = match (split, expanded) {
            (false, false) => 339.,
            (false, true) => 410.,
            (true, false) => 542.,
            (true, true) => 610.,
        };
        let colors = theme::components(cx).appearance_preview;
        let material = match self.settings.appearance.material {
            Material::Default => colors.panel,
            Material::Mica => colors.mica,
            Material::Frosted => colors.frosted,
        };
        let details = self.appearance_section == 2;
        let region = card_region(window, expanded);
        let strip = details && region == CardRegion::Strip;
        let short = details
            && window.viewport_size().height < unit(630.).to_pixels(window.rem_size())
            && !(region == CardRegion::Scrolling && expanded);
        let image_height = self
            .number_inputs
            .get("appearance.imageMaxHeight")
            .filter(|state| state.is_focused(window, cx))
            .map_or(f32::from(display.image_max_height), |state| {
                state.clamped(cx) as f32
            });
        let sample = Sample {
            sample: self.card_sample,
            short,
            image_height,
            file_count: display.file_entry_limit(),
            content: &self.settings.clipboard.content,
            layout: LayoutSpec::from_settings(display),
            split,
            expanded,
            compact,
            groups: &self.settings.clipboard.window.group_bar,
            details,
            snippets: display.quick_snippets,
            colored: display.quick_snippet_colors,
        };
        let panel = div()
            .flex()
            .flex_col()
            .w(unit(width))
            .max_w_full()
            .min_w_0()
            .p(unit(if short {
                4.
            } else if details {
                8.
            } else {
                11.
            }))
            .rounded(unit(10.))
            .border_1()
            .border_color(colors.border)
            .bg(material)
            .shadow(theme::semantic(cx).shadow.card.to_vec())
            .when(!short, |panel| panel.child(search(cx)))
            .child(
                div()
                    .flex()
                    .gap(unit(9.))
                    .child(sample.column(false, cx))
                    .when(split, |row| row.child(sample.column(true, cx))),
            );
        let (hint, glyph) = if expanded {
            (t("preferences:livePreview.collapse"), IconName::ZoomOut)
        } else {
            (t("preferences:livePreview.expand"), IconName::ZoomIn)
        };
        let zoom = div()
            .id("appearance-preview-zoom")
            .role(Role::Button)
            .tab_index(0)
            .aria_expanded(expanded)
            .focus_visible(|style| style.bg(colors.panel))
            .aria_label(hint.clone())
            .absolute()
            .top(unit(if strip { 8. } else { 11. }))
            .right(unit(if strip { 8. } else { 11. }))
            .flex()
            .items_center()
            .justify_center()
            .size(unit(26.))
            .rounded(unit(6.))
            .bg(colors.zoom)
            .cursor_pointer()
            .hover(|style| style.bg(colors.panel))
            .kp_tooltip(hint)
            .on_click(cx.listener(|this, _, window, cx| {
                this.preview_expanded = !this.preview_expanded;
                if this.appearance_section == 2
                    && card_region(window, this.preview_expanded) == CardRegion::Scrolling
                {
                    this.scroll.set_offset(point(px(0.), px(0.)));
                }
                cx.notify();
            }))
            .child(glyph_icon(glyph, 15., colors.caption));
        let tight = compact || split || expanded;
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .when(details, |preview| {
                preview.h(unit(if strip {
                    146.
                } else if short {
                    186.
                } else if expanded {
                    285.
                } else {
                    250.
                }))
            })
            .when(!details, |preview| {
                preview.min_h(unit(if compact { 174. } else { 250. }))
            })
            .items_center()
            .justify_center()
            .overflow_hidden()
            .px(unit(if strip { 40. } else { 14. }))
            .pt(unit(if strip {
                4.
            } else if short {
                37.
            } else if tight {
                41.
            } else {
                18.
            }))
            .pb(unit(if strip {
                4.
            } else if short {
                7.
            } else if compact {
                12.
            } else {
                18.
            }))
            .rounded(unit(10.))
            .bg(gradient(103., colors.sky))
            .child(waves(cx))
            .child(panel)
            .child(
                div()
                    .absolute()
                    .top(unit(14.))
                    .left(unit(14.))
                    .flex()
                    .items_center()
                    .gap(unit(5.))
                    .text_size(unit(11.5))
                    .line_height(unit(16.))
                    .text_color(colors.caption)
                    .child(glyph_icon(IconName::Eye, 14., colors.caption))
                    .when(!strip, |label| {
                        label.child(t("preferences:livePreview.title"))
                    }),
            )
            .child(zoom)
            .into_any_element()
    }
}

fn gradient(angle: f32, [start, end]: [Hsla; 2]) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(start, 0.),
        linear_color_stop(end, 1.),
    )
}

/// 在设计所用的 740 × 260 坐标系中绘制四层波纹，随预览区的实际尺寸缩放。
fn waves(cx: &App) -> impl IntoElement + use<> {
    let colors = theme::components(cx).appearance_preview;
    let wave = gradient(74., colors.wave);
    let crest = gradient(158., colors.crest);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let p = |x: f32, y: f32| {
                bounds.origin
                    + point(
                        bounds.size.width * (x / 740.),
                        bounds.size.height * (y / 260.),
                    )
            };
            let r = unit(10.).to_pixels(window.rem_size());
            for (fill, y, a, b, mid, c, d, end) in [
                (
                    wave,
                    85.,
                    p(144., 136.),
                    p(197., 241.),
                    p(377., 177.),
                    p(557., 113.),
                    p(650., 77.),
                    p(740., 48.),
                ),
                (
                    crest,
                    83.,
                    p(117., 131.),
                    p(260., 267.),
                    p(460., 207.),
                    p(660., 147.),
                    p(627., 120.),
                    p(740., 88.),
                ),
                (
                    wave,
                    173.,
                    p(155., 236.),
                    p(259., 278.),
                    p(473., 194.),
                    p(687., 110.),
                    p(644., 116.),
                    p(740., 100.),
                ),
                (
                    crest,
                    213.,
                    p(250., 324.),
                    p(371., 250.),
                    p(535., 195.),
                    p(699., 140.),
                    p(678., 144.),
                    p(740., 146.),
                ),
            ] {
                let mut path = PathBuilder::fill();
                path.move_to(p(0., y));
                path.cubic_bezier_to(mid, a, b);
                path.cubic_bezier_to(end, c, d);
                let right = bounds.bottom_right();
                let left = bounds.bottom_left();
                path.line_to(right - point(px(0.), r));
                path.curve_to(right - point(r, px(0.)), right);
                path.line_to(left + point(r, px(0.)));
                path.curve_to(left - point(px(0.), r), left);
                path.close();
                match path.build() {
                    Ok(path) => window.paint_path(path, fill),
                    Err(error) => log::warn!("appearance preview wave: {error}"),
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn glyph_icon(name: IconName, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(unit(size)).color(color)
}

/// 搜索框和分组只显示静态图形，不注册输入、快捷键或拖动行为。
fn search(cx: &App) -> Div {
    let s = theme::semantic(cx);
    div()
        .flex()
        .items_center()
        .gap(unit(16.))
        .px(unit(3.))
        .child(img(ImageSource::Image(logo())).size(unit(17.)))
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
                .child(glyph_icon(IconName::Search, 14., s.text.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(t("clipboard:header.searchPlaceholder")),
                )
                .child(glyph_icon(IconName::ListFilter, 15., s.text.muted)),
        )
        .child(glyph_icon(IconName::PinWindow, 16., s.text.secondary))
}

struct Sample<'a> {
    sample: CardSample,
    short: bool,
    image_height: f32,
    file_count: usize,
    content: &'a kwikpaste_core::settings::Content,
    layout: LayoutSpec,
    split: bool,
    expanded: bool,
    compact: bool,
    groups: &'a [GroupBarEntry],
    details: bool,
    snippets: bool,
    colored: bool,
}

/// 双栏收藏分组固定在右侧，左边沿用用户配置的顺序。
fn group_icons(groups: &[GroupBarEntry], split: bool, right: bool) -> Vec<IconName> {
    if right {
        return vec![
            IconName::GroupFavorite,
            IconName::Folder,
            IconName::GroupText,
        ];
    }

    std::iter::once(IconName::GroupAll)
        .chain(
            groups
                .iter()
                .copied()
                .filter(|entry| !split || *entry != GroupBarEntry::Favorite)
                .map(|entry| group_bar_glyph(entry).0),
        )
        .collect()
}

impl Sample<'_> {
    /// 预览只突出每栏第一个分组，右端为新增按钮留出空间。
    fn group_bar(&self, right: bool, cx: &App) -> Div {
        let s = theme::semantic(cx);
        let icons = group_icons(self.groups, self.split, right);
        let divider = if icons.get(1) == Some(&IconName::GroupFavorite) {
            2
        } else {
            1
        };
        let mut bar = div()
            .flex()
            .items_center()
            .pt(unit(9.))
            .pb(unit(8.))
            .gap(unit(if self.split { 4. } else { 10. }))
            .overflow_hidden();
        let max_icons = match (self.compact, self.split) {
            (true, true) => 3,
            (true, false) => 5,
            (false, true) => 7,
            (false, false) => 8,
        };
        for (i, name) in icons.into_iter().take(max_icons).enumerate() {
            if i == divider {
                bar = bar.child(div().w(px(1.)).h(unit(14.)).bg(s.border.divider));
            }
            bar = bar.child(
                div()
                    .size(unit(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(i == 0, |item| item.bg(s.item.selected).rounded(unit(5.)))
                    .child(glyph_icon(
                        name,
                        if self.expanded { 16. } else { 15. },
                        if i == 0 {
                            s.text.primary
                        } else {
                            s.text.secondary
                        },
                    )),
            );
        }
        bar.child(div().flex_1())
            .child(glyph_icon(IconName::Plus, 16., s.text.secondary))
    }

    /// 每栏取独立的固定素材，示例网址为文本，不打开浏览器。
    fn column(&self, right: bool, cx: &App) -> Div {
        let first = if right { 3 } else { 0 };
        let count = match (self.compact, self.expanded) {
            (true, false) => 1,
            (false, true) => 3,
            _ => 2,
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .when(right, |col| {
                col.pl(unit(9.))
                    .border_l_1()
                    .border_color(theme::semantic(cx).border.divider)
            })
            .when(
                !self.short && (!self.details || self.sample == CardSample::Meeting),
                |view| view.child(self.group_bar(right, cx)),
            )
            .when(
                self.details && !self.short && self.sample != CardSample::Meeting,
                |view| view.pt(unit(8.)),
            )
            .when(self.details, |view| {
                view.child(if right {
                    self.row(3, cx)
                } else {
                    self.example(cx)
                })
            })
            .when(!self.details, |view| {
                view.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(unit(self.layout.item_gap))
                        .children((first..first + count).map(|i| self.row(i, cx))),
                )
            })
    }

    /// 主面板能显示的每一行都保留真实行高。短窗仅精简周围的装饰与空隙。
    fn example(&self, cx: &App) -> Div {
        let s = theme::semantic(cx);
        let compact = self.short;
        let font = if self.expanded { 14. } else { 13. };
        let heading = match self.sample {
            CardSample::Image => (IconName::GroupImage, t("preferences:livePreview.image")),
            CardSample::Files => (IconName::GroupFiles, t("preferences:livePreview.folder")),
            _ => (IconName::GroupText, t("preferences:livePreview.notes")),
        };
        let card = div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .px(unit(8.))
            .py(unit(if compact {
                3.
            } else {
                self.layout.card_padding_y.min(10.)
            }))
            .when(!self.layout.seamless, |card| {
                card.rounded(unit(6.)).bg(s.item.selected)
            })
            .when(self.layout.header_row, |card| {
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap(unit(5.))
                        .mb(unit(3.))
                        .text_size(unit(11.5))
                        .line_height(unit(16.))
                        .text_color(s.text.muted)
                        .child(glyph_icon(heading.0, 14., s.text.secondary))
                        .child(div().min_w_0().flex_1().truncate().child(heading.1))
                        .when(!(self.compact && self.split), |head| {
                            head.child(div().truncate().child(t("preferences:livePreview.now")))
                        }),
                )
            });
        let content = match self.sample {
            CardSample::Text => {
                let limit = self.layout.text_max_lines;
                div()
                    .flex()
                    .flex_col()
                    .text_size(unit(font))
                    .line_height(unit(19.))
                    .text_color(s.text.primary)
                    .children((1..=limit).map(|n| {
                        let line = t(&format!("preferences:livePreview.lines.line{n}"));
                        let text = if n == limit && limit < 5 {
                            format!("{line}…")
                        } else {
                            line.to_string()
                        };
                        div().min_w_0().truncate().child(text)
                    }))
            }
            CardSample::Image => {
                let height = self.image_height.clamp(20., 100.);
                let colors = theme::components(cx).appearance_preview;
                div().flex().items_center().child(
                    div()
                        .relative()
                        .overflow_hidden()
                        .rounded(unit(4.))
                        .max_w_full()
                        .h(unit(height))
                        .w(unit(height * 1.6))
                        .bg(gradient(145., colors.sky))
                        .child(
                            div()
                                .absolute()
                                .top(unit(height * 0.16))
                                .left(unit(height * 0.31))
                                .size(unit(height * 0.26))
                                .rounded_full()
                                .bg(s.status.warning.solid),
                        )
                        .child(waves(cx)),
                )
            }
            CardSample::Files => div()
                .flex()
                .flex_col()
                .min_w_0()
                .text_size(unit(font))
                .line_height(unit(19.))
                .children((1..=self.file_count).map(|n| {
                    let name = t(&format!("preferences:livePreview.files.file{n}"));
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap(unit(5.))
                        .child(glyph_icon(
                            if n == 2 {
                                IconName::GroupImage
                            } else {
                                IconName::GroupText
                            },
                            14.,
                            if n == 2 {
                                s.kinds.link
                            } else {
                                s.text.secondary
                            },
                        ))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                })),
            CardSample::Actions => {
                let order = super::normalized_order(
                    &self.content.item_action_order,
                    &kwikpaste_core::settings::Content::default().item_action_order,
                );
                let actions = order
                    .into_iter()
                    .filter(|item| self.content.item_actions.contains(item));
                let strip = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(unit(2.))
                    .mt(unit(6.))
                    .children(actions.map(|action| {
                        let (icon, _) = crate::clipboard::view::quick_action_glyph(action);
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(unit(20.))
                            .rounded(unit(4.))
                            .bg(s.fill.subtle)
                            .child(glyph_icon(icon, 14., s.text.secondary))
                    }));
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .text_size(unit(font))
                    .line_height(unit(19.))
                    .child(div().truncate().child(t("preferences:livePreview.meeting")))
                    .child(strip)
            }
            CardSample::Meeting => return self.row(0, cx),
        };
        card.child(content)
    }

    /// 正文行数、头部行、内边距及无间样式均由主面板的 LayoutSpec 决定。
    fn row(&self, index: usize, cx: &App) -> Div {
        let s = theme::semantic(cx);
        let (title, text, time) = record(index, self.details);
        let font = if self.expanded { 14. } else { 13. };
        let pinned = matches!(index, 0 | 3);
        let web = matches!(index, 1 | 4);
        let narrow = self.compact && self.split;
        let layout = self.layout;
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .px(unit(if layout.seamless { 3. } else { 8. }))
            .py(unit(layout.card_padding_y))
            .when(!layout.seamless && index == 0, |row| {
                row.bg(s.item.selected).rounded(unit(6.))
            })
            .when(layout.seamless && !pinned, |row| {
                row.border_t_1().border_color(s.border.divider)
            })
            .when(layout.header_row, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(unit(5.))
                        .mb(unit(layout.body_gap))
                        .text_size(unit(font * 0.86))
                        .line_height(unit(17.))
                        .text_color(s.text.muted)
                        .child(glyph_icon(
                            if web {
                                IconName::Globe
                            } else {
                                IconName::GroupText
                            },
                            14.,
                            if web {
                                s.kinds.link
                            } else {
                                s.status.warning.solid
                            },
                        ))
                        .child(div().min_w_0().flex_1().truncate().child(title))
                        .when(pinned && !narrow, |meta| {
                            meta.child(glyph_icon(IconName::Star, 13., s.status.warning.solid))
                                .child(glyph_icon(IconName::PushPin, 13., s.text.muted))
                        })
                        .when(!narrow, |meta| meta.child(div().truncate().child(time)))
                        .when(narrow && pinned, |meta| {
                            meta.child(glyph_icon(IconName::Star, 13., s.status.warning.solid))
                        }),
                )
            })
            .child(
                div()
                    .text_size(unit(font))
                    .line_height(unit(font * 1.5))
                    .text_color(s.text.primary)
                    .line_clamp(if narrow || web {
                        1
                    } else if self.details {
                        layout.text_max_lines.min(2)
                    } else {
                        layout.text_max_lines
                    })
                    .text_ellipsis()
                    .overflow_hidden()
                    .child(text),
            )
            .when(self.details && self.snippets && index == 0, |row| {
                let dot = if self.colored {
                    theme::components(cx).snippet.number.foreground
                } else {
                    s.text.muted
                };
                row.child(
                    div().flex().mt(unit(4.)).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(unit(5.))
                            .px(unit(6.))
                            .py(unit(2.))
                            .rounded(unit(4.))
                            .bg(s.fill.subtle)
                            .text_size(unit(11.))
                            .line_height(unit(16.))
                            .text_color(s.text.secondary)
                            .child(div().size(unit(5.)).rounded_full().bg(dot))
                            .child(div().min_w_0().truncate().child("827 615 309")),
                    ),
                )
            })
    }
}

/// 卡片内容页的首条记录含可提取的会议号。
fn record(index: usize, details: bool) -> (SharedString, SharedString, SharedString) {
    match index {
        0 => (
            t("preferences:livePreview.notes"),
            t(if details {
                "preferences:livePreview.details"
            } else {
                "preferences:livePreview.meeting"
            }),
            t("preferences:livePreview.now"),
        ),
        1 => (
            t("clipboard:types.url"),
            "https://paste.fastthree.com".into(),
            t("preferences:livePreview.earlier"),
        ),
        2 => (
            t("clipboard:types.text"),
            t("preferences:livePreview.release"),
            "10:42".into(),
        ),
        3 => (
            t("preferences:livePreview.notes"),
            t("preferences:livePreview.thanks"),
            "09:40".into(),
        ),
        4 => (
            t("clipboard:types.url"),
            "https://github.com".into(),
            "09:21".into(),
        ),
        _ => (
            t("clipboard:types.text"),
            t("preferences:livePreview.replies"),
            "09:05".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_region_uses_the_available_height_after_text_scaling() {
        assert_eq!(CardRegion::for_height(700., true), CardRegion::Fixed);
        for scale in [1., 1.25, 1.5] {
            let height = 480. / scale;
            assert_eq!(CardRegion::for_height(height, false), CardRegion::Strip);
            assert_eq!(CardRegion::for_height(height, true), CardRegion::Scrolling);
        }
        assert_eq!(
            CardRegion::for_height(480. / 2.25, false),
            CardRegion::Scrolling
        );
    }

    #[test]
    fn preview_keeps_configured_order_and_moves_favorites_to_the_right() {
        let groups = [
            GroupBarEntry::Link,
            GroupBarEntry::Favorite,
            GroupBarEntry::Text,
        ];
        assert_eq!(
            group_icons(&groups, false, false),
            [
                IconName::GroupAll,
                IconName::Link,
                IconName::GroupFavorite,
                IconName::GroupText
            ]
        );
        assert_eq!(
            group_icons(&groups, true, false),
            [IconName::GroupAll, IconName::Link, IconName::GroupText]
        );
        assert_eq!(
            group_icons(&groups, true, true).first(),
            Some(&IconName::GroupFavorite)
        );
        assert_eq!(group_icons(&[], false, false), [IconName::GroupAll]);
    }

    #[test]
    fn preview_shows_the_meeting_number_on_the_content_page() {
        assert!(record(0, true).1.contains("827 615 309"));
        assert!(!record(0, false).1.contains("827 615 309"));
    }

    #[test]
    fn preview_theme_keeps_caption_contrast_and_distinct_materials() {
        use theme::Appearance;
        for mode in [Appearance::Light, Appearance::Dark] {
            let preview = theme::components_for(mode).appearance_preview;
            assert!(
                preview
                    .sky
                    .iter()
                    .all(|sky| (sky.l > preview.caption.l) == (mode == Appearance::Light))
            );
            assert!(preview.panel.a > preview.mica.a);
            assert!(preview.mica.a > preview.frosted.a);
        }
    }
}
