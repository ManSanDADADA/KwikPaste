//! 设置中使用固定示例的剪贴板缩略图，避免打开设置时暴露历史记录。
use crate::platform::material;
use gpui::{
    AnyElement, App, Background, Context, Div, Hsla, ImageSource, InteractiveElement as _,
    IntoElement, ParentElement as _, PathBuilder, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, img, linear_color_stop,
    linear_gradient, point, prelude::FluentBuilder as _, px,
};
use kwikpaste_core::settings::{
    ActionKind, Display, GroupBarEntry, ItemAction, ListLayout, Material, SnippetPreferences,
};
mod records;
mod scale;
use kwikpaste_ui::{
    Icon, IconName, TooltipExt as _,
    theme::{self, px_rems as unit},
};
pub(super) use records::{action_example, action_item};

use super::{Preferences, logo};
use crate::{clipboard::view::group_bar_glyph, i18n::t};

/// 示例只由本地控制项选择。动态数据全部来自虚构文案和主题色。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum CardSample {
    #[default]
    Meeting,
    Text,
    ExpandedText,
    Image,
    LongImage,
    TransparentImage,
    Link,
    Note,
    Files,
    Actions,
}

impl CardSample {
    /// 切换图片高度档位会让同一设置行重新获得焦点，保留用户选中的图片。
    pub(super) fn for_control(self, next: Self) -> Self {
        if next == Self::Image && self.is_image() {
            return self;
        }
        next
    }

    pub(super) fn is_image(self) -> bool {
        matches!(self, Self::Image | Self::LongImage | Self::TransparentImage)
    }

    fn image_choice(self) -> (&'static str, Self) {
        match self {
            Self::Image => ("fitFull", Self::LongImage),
            Self::LongImage => ("fitLong", Self::TransparentImage),
            _ => ("fitTransparent", Self::Image),
        }
    }
}

pub(super) const SAMPLE_CONTROLS: [(&str, CardSample); 15] = [
    ("appearance.timeFormat", CardSample::Meeting),
    ("appearance.showSource", CardSample::Meeting),
    ("appearance.showType", CardSample::Meeting),
    ("appearance.noteSummary", CardSample::Note),
    ("appearance.expandSelected", CardSample::ExpandedText),
    ("appearance.shortenLinks", CardSample::Link),
    ("appearance.cropLongImages", CardSample::LongImage),
    ("appearance.fileParent", CardSample::Files),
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
        "clipboard.display.expandSelected" => Some(CardSample::ExpandedText),
        "clipboard.display.fileMaxCount" | "clipboard.display.fileParent" => {
            Some(CardSample::Files)
        }
        "clipboard.display.cropLongImages" => Some(CardSample::LongImage),
        "clipboard.display.shortenLinks" => Some(CardSample::Link),
        "clipboard.display.noteSummary" => Some(CardSample::Note),
        "clipboard.content.itemActions" => Some(CardSample::Actions),
        "clipboard.display.quickSnippets"
        | "clipboard.display.quickSnippetColors"
        | "clipboard.display.information"
        | "clipboard.display.showSource"
        | "clipboard.display.showType"
        | "clipboard.display.timeFormat"
        | "clipboard.display.snippetRows"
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
        let clip = &self.settings.clipboard;
        let mut display = clip.display;
        if let Some(state) = self.sliders.get("appearance.splitPercent") {
            display.split_percent = state.value(cx);
        }
        if let Some(state) = self
            .number_inputs
            .get("appearance.imageMaxHeight")
            .filter(|v| v.is_focused(window, cx))
        {
            display.image_max_height = state.clamped(cx) as u16;
        }
        let expanded = self.preview_expanded;
        let compact = self.compact_page(window);
        let details = self.appearance_section == 2;
        let region = card_region(window, expanded);
        let strip = details && region == CardRegion::Strip;
        let short = details
            && window.viewport_size().height < unit(630.).to_pixels(window.rem_size())
            && !(region == CardRegion::Scrolling && expanded);
        let sidebar = if self.using_icon_sidebar(window) {
            super::SIDEBAR_COLLAPSED_WIDTH
        } else {
            super::SIDEBAR_WIDTH
        };
        let usable = window.viewport_size().width.as_f32() / window.rem_size().as_f32() * 16.
            - sidebar * 16.
            - if Self::narrow_window(window) {
                24.
            } else if compact {
                40.
            } else {
                64.
            }
            - if strip { 80. } else { 28. };
        // 窄窗仍需看得清字号和当前卡片，只有布局页始终展示两栏的相对宽度。
        let split = display.layout == ListLayout::Split
            && (self.appearance_section == 1 || (usable >= 560. && !strip));
        let padding = if short {
            4.
        } else if details {
            6.
        } else {
            8.
        };
        let (width, left) = sample_width(split, expanded, strip, display.split_percent, padding);
        let limit = if split && !expanded { 620. } else { width };
        let mut scale = usable.max(1.).min(limit) / width;
        if details
            && region.pin_sample()
            && self.card_sample == CardSample::ExpandedText
            && display.expand_selected
        {
            let layout = crate::clipboard::model::layout::LayoutSpec::from_settings(&display);
            let height = layout.placeholder_height() + 6. * layout.line_height + 2. * padding;
            let room = if strip || short {
                136.
            } else if expanded {
                224.
            } else {
                188.
            };
            scale = scale.min(room / height);
        }
        let tokens = theme::semantic(cx);
        let components = theme::components(cx);
        let colors = components.appearance_preview;
        let material = match material::preview(self.settings.appearance.material, cx) {
            Material::Default => colors.panel,
            Material::Mica => colors.mica,
            Material::Frosted => colors.frosted,
        };
        let kind = self.design.action_kind.unwrap_or(ActionKind::Text);
        let sample = Sample {
            sample: self.card_sample,
            short,
            display,
            actions: clip.content.actions_for(kind),
            action_kind: kind,
            split,
            expanded,
            groups: &clip.window.group_bar,
            details,
            snippets: &clip.snippets,
            tokens,
            components,
        };
        let inner = width - padding * 2. - 2.;
        let right = inner - left;
        let panel = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(unit(width))
            .min_w_0()
            .p(unit(padding))
            .text_color(tokens.text.primary)
            .rounded(unit(10.))
            .border_1()
            .border_color(colors.border)
            .bg(material)
            .shadow(tokens.shadow.card.to_vec())
            .when(!short && !details, |panel| panel.child(search(tokens)))
            .child(
                div()
                    .flex()
                    .child(sample.column(false, left, window))
                    .when(split, |row| row.child(sample.column(true, right, window))),
            );
        let panel = scale::ScaledPanel {
            child: panel.into_any_element(),
            rem: window.rem_size() * scale,
        };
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
            .when(details && region.pin_sample(), |preview| {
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
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .max_h_full()
                    .items_center()
                    .overflow_hidden()
                    .child(panel),
            )
            .when(details && self.card_sample.is_image(), |area| {
                let (name, next) = self.card_sample.image_choice();
                let title = super::design::label(name);
                let hint = super::design::label("gallery");
                area.child(
                    div()
                        .id("appearance-example-image")
                        .absolute()
                        .top(unit(9.))
                        .left(unit(if strip { 7. } else { 12. }))
                        .flex()
                        .items_center()
                        .gap(unit(4.))
                        .h(unit(25.))
                        .px(unit(5.))
                        .text_size(unit(12.))
                        .text_color(colors.caption)
                        .rounded(unit(6.))
                        .bg(colors.zoom)
                        .cursor_pointer()
                        .hover(|s| s.bg(colors.panel))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(format!("{hint} · {title}"))
                        .kp_tooltip(hint)
                        .child(glyph_icon(IconName::GroupImage, 15., colors.caption))
                        .when(!strip, |button| {
                            button.child(title).child(glyph_icon(
                                IconName::ChevronRight,
                                12.,
                                colors.caption,
                            ))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.card_sample = next;
                            cx.notify();
                        })),
                )
            })
            .when(!(details && self.card_sample.is_image()), |area| {
                area.child(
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
            })
            .child(zoom)
            .into_any_element()
    }
}

/// 先保证示例左右栏都满足主面板最小宽度，再让缩略图按可用区域整体缩放。
fn sample_width(split: bool, expanded: bool, strip: bool, percent: u8, padding: f32) -> (f32, f32) {
    let margins = padding * 2. + 2.;
    if !split {
        let width = if expanded {
            448.
        } else if strip {
            420.
        } else {
            360.
        };
        return (width, width - margins);
    }
    let share = f32::from(percent.clamp(30, 70)) / 100.;
    let inner = (280. / share.min(1. - share)).max(720.);
    (inner + margins, inner * share)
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
fn search(s: &theme::SemanticTokens) -> Div {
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
    display: Display,
    tokens: &'static theme::SemanticTokens,
    components: &'static theme::components::ComponentTokens,
    actions: &'a [ItemAction],
    action_kind: ActionKind,
    split: bool,
    expanded: bool,
    groups: &'a [GroupBarEntry],
    details: bool,
    snippets: &'a SnippetPreferences,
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

    (!split)
        .then_some(IconName::GroupAll)
        .into_iter()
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
    /// 与主面板一致，分类和范围按钮之间分隔。双栏左边没有默认选中的分类。
    fn group_bar(&self, right: bool) -> Div {
        let s = self.tokens;
        let icons = group_icons(self.groups, self.split, right);
        let mut bar = div()
            .flex()
            .items_center()
            .pt(unit(9.))
            .pb(unit(8.))
            .gap(unit(if self.split { 4. } else { 10. }))
            .overflow_hidden();
        let mut previous_range = true;
        for (i, name) in icons.into_iter().enumerate() {
            let selected = i == 0 && (!self.split || right);
            let range = matches!(name, IconName::GroupAll | IconName::GroupFavorite);
            if i > 0 && range != previous_range {
                bar = bar.child(div().w(px(1.)).h(unit(14.)).bg(s.border.divider));
            }
            previous_range = range;
            bar = bar.child(
                div()
                    .size(unit(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |item| item.bg(s.item.selected).rounded(unit(5.)))
                    .child(glyph_icon(
                        name,
                        if self.expanded { 16. } else { 15. },
                        if selected {
                            s.text.primary
                        } else {
                            s.text.secondary
                        },
                    )),
            );
        }
        bar.when(self.display.group_label, |bar| {
            bar.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(unit(12.))
                    .text_color(s.text.secondary)
                    .child(t(if right {
                        "clipboard:groups.favorite"
                    } else {
                        "clipboard:groups.all"
                    })),
            )
        })
        .child(div().flex_1())
        .when(!self.split || right, |bar| {
            bar.child(glyph_icon(IconName::Plus, 16., s.text.secondary))
        })
    }

    /// 保持与主列表相同的卡片和间距。窄窗口仅减少示例数，不删掉正在调节的字段。
    fn column(&self, right: bool, width: f32, window: &Window) -> Div {
        let first = if right { 3 } else { 0 };
        let count = if self.details {
            1
        } else if self.expanded {
            3
        } else {
            2
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .w(unit(width.max(1.)))
            .when(right, |col| {
                col.flex_1()
                    .border_l_1()
                    .border_color(self.tokens.border.divider)
            })
            .when(!self.short && !self.details, |col| {
                col.child(self.group_bar(right))
            })
            .children((first..first + count).map(|index| self.row(index, width, window)))
    }
}

/// 卡片内容页的首条记录含可提取的会议号。
fn record(index: usize, details: bool) -> SharedString {
    match index {
        0 if details => t("preferences:livePreview.details"),
        0 => t("preferences:livePreview.meeting"),
        1 => "https://paste.fastthree.com".into(),
        2 => t("preferences:livePreview.release"),
        3 => t("preferences:livePreview.thanks"),
        4 => "https://github.com".into(),
        _ => t("preferences:livePreview.replies"),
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
            [IconName::Link, IconName::GroupText]
        );
        assert_eq!(
            group_icons(&groups, true, true).first(),
            Some(&IconName::GroupFavorite)
        );
        assert_eq!(group_icons(&[], false, false), [IconName::GroupAll]);
    }

    #[test]
    fn preview_shows_the_meeting_number_on_the_content_page() {
        assert!(record(0, true).contains("827 615 309"));
        assert!(!record(0, false).contains("827 615 309"));
    }

    #[test]
    fn narrow_previews_keep_a_whole_card_in_each_pane() {
        for share in [30, 42, 50, 60, 70] {
            let (width, left) = sample_width(true, false, false, share, 8.);
            let inner = width - 18.;
            assert!(left >= 279.99 && inner - left >= 279.99);
            assert_eq!((left * 100. / inner).round() as u8, share);
        }
        assert_eq!(
            sample_for_path("clipboard.display.textMaxLines"),
            Some(CardSample::Text)
        );
        assert_eq!(
            sample_for_path("clipboard.display.expandSelected"),
            Some(CardSample::ExpandedText)
        );
    }

    #[test]
    fn adjusting_image_height_keeps_the_selected_example() {
        use CardSample::*;
        assert_eq!(Text.for_control(Image), Image);
        assert_eq!(LongImage.for_control(Image), LongImage);
        assert_eq!(TransparentImage.for_control(Image), TransparentImage);
        assert_eq!(TransparentImage.for_control(LongImage), LongImage);
        assert_eq!(LongImage.for_control(Files), Files);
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
