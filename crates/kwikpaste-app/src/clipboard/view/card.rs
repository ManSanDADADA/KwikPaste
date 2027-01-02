//! 列表卡片与占位骨架，按 1.x `ClipboardCard.tsx` / `cards/*` 的样子画（卡片风格、标准密度为默认）。
//!
//! 尺寸全部来自 [`LayoutSpec`] 的设计 px，经 `space(px / 4)` 换成 rem，随文本缩放；颜色全部取角色 token。
//! 交互（悬停、点击）由列表视图挂在返回的元素上；悬停快捷动作、多选复选框这类带回调的部件也由
//! 列表画好后经 [`CardState`] 交进来，这里只管摆放。

use std::{rc::Rc, sync::Arc, time::Duration};

use chrono::{DateTime, Local};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Div, ElementId, HighlightStyle, Hsla, Image,
    ImageSource, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    RenderImage, SharedString, StatefulInteractiveElement as _, Styled, StyledText, Window, div,
    img, prelude::FluentBuilder as _, pulsating_between, relative,
};
use kwikpaste_core::clipboard::SnippetKind;
use kwikpaste_core::settings::{CardCorners, Display, DividerStyle, SnippetRows, TimeFormat};
use kwikpaste_ui::{
    Icon, IconName, KeyHint, KpStyled as _, TooltipExt as _,
    theme::{
        TextSize,
        components::{ComponentTokens, KindTag, SnippetTokens},
        css_color, radius,
        semantic::SemanticTokens,
        space,
    },
};

use super::effects::Effects;
use crate::{
    clipboard::model::{
        item::{
            FileRow, FilesPreview, ItemKind, ListItem, Platform, SubKind, TextSnippet, TypeKey,
        },
        layout::{ImageBox, LayoutSpec, predict_image_box},
        time_label::time_label,
    },
    i18n::{t, t_args, t_count},
};

/// 骨架脉动的帧率上限（附录 D §2.1：循环动画限 10 fps）。
const PULSE_MAX_FPS: f32 = 10.;
/// Tailwind `animate-pulse` 的周期。
const PULSE_PERIOD: Duration = Duration::from_secs(2);

/// 渲染卡片需要的环境。
#[derive(Clone, Copy)]
pub struct CardEnv {
    pub display: Display,
    /// 列表本身的宽度，按设计像素计算，用于按钮与快捷信息溢出。
    pub width: f32,
    pub tokens: &'static SemanticTokens,
    pub components: &'static ComponentTokens,
    /// 快捷信息按类型的颜色；关掉「快捷信息颜色」时为 `None`。
    pub snippet_colors: Option<SnippetTokens>,
    pub layout: LayoutSpec,
    pub a11y: bool,
    pub now: DateTime<Local>,
    pub reduce_motion: bool,
    /// 「在卡片上显示译文」开着（设置 `extensions.translate.showOnCards`）。
    pub translations: bool,
}

/// 图片区的状态（缩略图或单图文件）。
#[derive(Clone)]
pub enum Visual {
    Ready(Arc<RenderImage>),
    Loading,
    Failed,
}

/// 卡片的状态标记。
pub(super) struct CardState {
    /// 当前项：中性灰底。
    pub active: bool,
    /// 指针在卡片上：铺一层悬停底色。
    pub hovered: bool,
    pub effects: Effects,
    pub image: Option<Visual>,
    /// 来源应用图标；有路径时由列表里的独立图标缓存提供。
    pub app_icon: Option<Visual>,
    /// 文件行图标，顺序与 `ListItem::file_rows()` 相同。
    pub file_icons: Vec<Option<Visual>>,
    /// 指针在卡片上：有备注且开了“悬停显示原文”时显示原文。
    pub show_original: bool,
    /// 按住修饰键时来源图标上的数字角标（1–9、0）。
    pub hint: Option<SharedString>,
    /// 多选时已勾上：卡片铺一层淡主色。
    pub checked: bool,
    /// 收藏标记；在「收藏」范围里不显示（那里每一条都是收藏）。
    pub favorite: bool,
    /// 上一行铺了底色（当前项、悬停或勾选）：这一行上方的分隔线不画，免得贴着色块多出一道线。
    pub after_highlight: bool,
    /// 悬停快捷动作（列表画好的按钮行）；有头部行时在右上角换掉标记和时间，没有时浮在它们上面。
    pub actions: Option<AnyElement>,
    /// 多选的复选框。
    pub checkbox: Option<AnyElement>,
    /// 点卡片下方的快捷信息；多选时为空，快捷信息不响应点击。
    pub on_snippet: Option<SnippetHandler>,
    /// 按住修饰键时链接、邮箱卡片的正文是可点的链接（1.x `isLinkActive`）：点了打开。
    /// 有它时快捷信息里的链接、邮箱也一样。
    pub on_link: Option<LinkHandler>,
    /// 当前条目在无障碍列表中的 1-based 位置。
    pub position: usize,
    /// 无障碍列表的总条数。
    pub set_size: usize,
    /// 面板内排序时源卡片留在原位但变暗。
    pub dragged: bool,
    /// 面板内排序时跟随指针的幽灵卡片：不透明的浮起底色加投影，盖住下面的行。
    pub lifted: bool,
}

/// 卡片下方快捷信息的交互。
pub enum SnippetEvent {
    /// 左键点了：按「点击」设置复制或粘贴这一段。
    Pick(Arc<str>),
    /// 查看卡片放不下的快捷信息。
    More,
    /// 中键点了链接 / 邮箱，或按住修饰键左键点了：直接打开。
    Open(Arc<str>, SnippetKind),
    /// 指针进出这一块：右键菜单按指针下的那一块给出动作。
    Hover {
        text: Arc<str>,
        kind: SnippetKind,
        hovered: bool,
    },
}

/// 快捷信息的交互处理。
pub type SnippetHandler = Rc<dyn Fn(SnippetEvent, &mut Window, &mut App)>;

/// 链接正文被点了。
pub type LinkHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// 偏好页只渲染样式，不接入复制、粘贴、打开文件、拖动和历史查询。
pub(crate) fn sample(
    env: &CardEnv,
    item: &ListItem,
    index: usize,
    image: Option<Visual>,
    actions: Option<AnyElement>,
    window: &Window,
) -> AnyElement {
    let active = index == 0;
    let hovered = actions.is_some();
    card(
        env,
        item,
        index,
        CardState {
            active,
            hovered,
            effects: Effects::settled(hovered, item.is_favorite),
            image,
            app_icon: None,
            file_icons: Vec::new(),
            show_original: false,
            hint: None,
            checked: false,
            favorite: item.is_favorite,
            after_highlight: index == 1,
            actions,
            checkbox: None,
            on_snippet: None,
            on_link: None,
            position: index + 1,
            set_size: 1,
            dragged: false,
            lifted: false,
        },
        window,
    )
    .into_any_element()
}

/// 这一行会不会铺底色（当前项、悬停或勾选）。
pub fn is_highlighted(active: bool, hovered: bool, checked: bool) -> bool {
    active || hovered || checked
}

/// 超过这个长度的片段（多为链接）大概率会被截断，悬停时补一个完整内容的提示（1.x 同）。
const SNIPPET_TOOLTIP_MIN_CHARS: usize = 32;

pub fn card_radius(display: Display) -> gpui::Rems {
    match display.corners {
        CardCorners::Small => radius::SM,
        CardCorners::Standard => radius::LG,
        CardCorners::Large => space(3.5),
    }
}

impl CardEnv {
    fn divider(&self) -> Hsla {
        match self.display.divider {
            DividerStyle::None => kwikpaste_ui::theme::transparent(),
            DividerStyle::Standard => self.tokens.border.divider,
            DividerStyle::Strong => self.tokens.border.strong,
        }
    }

    /// 正文字号沿用系统文本缩放，保持工具栏和其他小字的尺寸。
    fn body(&self) -> Div {
        div()
            .text_size(space(self.layout.body_font / 4.))
            .line_height(space(self.layout.line_height / 4.))
    }

    pub fn available_width(&self) -> f32 {
        (self.width - 2. * (self.layout.item_padding_x + self.layout.card_padding_x + 1.)).max(1.)
    }
}

/// 一行卡片（含外层间距）。返回的元素带 id，调用方再挂交互。
pub(super) fn card(
    env: &CardEnv,
    item: &ListItem,
    index: usize,
    mut state: CardState,
    window: &Window,
) -> gpui::Stateful<Div> {
    let mut row_env = *env;
    if state.active && env.display.expand_selected {
        row_env.layout.text_max_lines = 8;
    }
    let env = &row_env;
    let tokens = env.tokens;
    let layout = &env.layout;
    let links = state.on_link.is_some();
    let body = content(env, item, index, &mut state);
    let effects = state.effects;
    let favorite = state.favorite;
    let pinned = item.is_pinned;
    let sensitive = item.shows_sensitive_mark();
    let hint = state.hint;
    let actions = state.actions;
    let checkbox = state.checkbox;
    let on_snippet = state.on_snippet;
    let highlighted = is_highlighted(state.active, state.hovered, state.checked);
    let divider = !layout.seamless && state.position > 1 && !highlighted && !state.after_highlight;
    // 分隔线左端与正文对齐：紧凑密度的正文在 16 px 来源图标右侧。
    let divider_left = layout.item_padding_x + layout.card_padding_x + layout.inline_icon_width();
    let has_icon = layout.show_source || hint.is_some();
    let snippet_width = env.available_width()
        - if layout.header_row || item.quick_snippets.is_empty() {
            0.
        } else {
            let time = visible_time(env, item)
                .map_or(0., |label| text_width(&label, window) + layout.body_gap);
            let source = if has_icon { 16. + layout.body_gap } else { 0. };
            let kind = if layout.show_type {
                text_width(&type_label(item.type_key()), window) + 20.
            } else {
                0.
            };
            let markers =
                (usize::from(favorite) + usize::from(pinned) + usize::from(sensitive)) as f32;
            time + source + kind + markers * 20. + if checkbox.is_some() { 28. } else { 0. }
        };

    // 条目是扁平的行：平时没有底色和描边，悬停、当前项（中性灰）、勾选（淡主色）时才铺一层
    // 底色。卡片风格是圆角块、行间画细分隔线；无间风格贴边，用底边线分隔。
    let lifted = state.lifted;
    let highlight = if lifted {
        Some(tokens.surface.overlay)
    } else if state.checked {
        Some(env.components.card_row.checked)
    } else if state.active {
        (!effects.moving).then_some(env.components.card_row.active)
    } else if state.hovered {
        // 比当前项浅一档，指针扫过时不会和当前项混淆。
        Some(env.components.card_row.hover)
    } else {
        None
    };
    let mut frame = div()
        .relative()
        .flex()
        .overflow_hidden()
        .py(space((layout.card_padding_y) / 4.))
        .px(space((layout.card_padding_x) / 4.))
        .when(layout.seamless, |frame| {
            frame.border_b_1().border_color(env.divider())
        })
        // 卡片风格保留 1 px 的透明描边：行高估算里算了这圈描边。
        .when(!layout.seamless, |frame| {
            frame
                .border_1()
                .border_color(kwikpaste_ui::theme::transparent())
                .rounded(card_radius(env.display))
        })
        .when_some(highlight, |frame, highlight| frame.bg(highlight))
        .when(lifted, |frame| {
            frame
                .rounded(card_radius(env.display))
                .shadow(tokens.shadow.float())
        });

    frame = if layout.header_row {
        // 来源、类型、时间这行小号灰字在正文上方。
        frame
            .flex_col()
            .gap(space((layout.body_gap) / 4.))
            .child(meta(
                env,
                item,
                hint,
                state.app_icon,
                actions.map(|actions| {
                    div()
                        .flex()
                        .opacity(effects.actions)
                        .child(actions)
                        .into_any_element()
                }),
                checkbox,
                status_marks(tokens, favorite, pinned, sensitive, effects),
            ))
            .child(body)
            .children(snippets(
                env,
                item,
                links,
                on_snippet,
                snippet_width,
                window,
            ))
    } else {
        frame
            .items_start()
            .gap(space((layout.body_gap) / 4.))
            .when(has_icon, |frame| {
                frame.child(
                    div()
                        .flex()
                        .flex_none()
                        .h(space(layout.line_height / 4.))
                        .items_center()
                        .child(hinted_icon(env, item, hint, state.app_icon)),
                )
            })
            .when(layout.show_type, |frame| {
                frame.child(
                    div()
                        .flex()
                        .h(space(layout.line_height / 4.))
                        .items_center()
                        .kp_text(TextSize::Xs)
                        .child(type_tag(env, item.type_key())),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(space((2.) / 4.))
                    .child(body)
                    .children(snippets(
                        env,
                        item,
                        links,
                        on_snippet,
                        snippet_width,
                        window,
                    )),
            )
            .when(favorite || pinned || sensitive, |frame| {
                frame.child(status_marks(tokens, favorite, pinned, sensitive, effects))
            })
            .when_some(time_element(env, item), |frame, time| frame.child(time))
            .when_some(checkbox, |frame, checkbox| {
                frame.child(
                    div()
                        .flex()
                        .flex_none()
                        .h(space((20.) / 4.))
                        .items_center()
                        .child(checkbox),
                )
            })
            // 没有头部行时动作按钮浮在卡片右上角，不占行高（1.x `floating`）。
            .when_some(actions, |frame, actions| {
                frame.child(
                    div()
                        .absolute()
                        .top(space(1.))
                        .right(space(1.))
                        .p(space((2.) / 4.))
                        .rounded(radius::MD)
                        .border_1()
                        .border_color(tokens.border.default)
                        .bg(tokens.surface.overlay)
                        .shadow(tokens.shadow.card.to_vec())
                        .opacity(effects.actions)
                        .child(actions),
                )
            })
    };

    // 排序时原行和跟随指针的副本同时绘制。副本要有独立的元素路径，读屏只读原行。
    let id = ElementId::Name(SharedString::from(item.id.clone()));
    let row = if lifted {
        div().id((id, "reorder-ghost"))
    } else {
        div().id(id).when(env.a11y, |row| {
            row.role(gpui::Role::ListBoxOption)
                .aria_label(accessibility_name(item, &env.now))
                .aria_selected(state.active)
                .aria_position_in_set(state.position)
                .aria_size_of_set(state.set_size)
                .when(state.active, |row| row.aria_active_descendant())
        })
    };

    row.relative()
        .when(state.dragged, |row| {
            row.opacity(env.components.reorder.source_opacity)
        })
        .px(space((layout.item_padding_x) / 4.))
        .pt(space((layout.item_gap) / 4.))
        // 卡片风格的行间分隔线画在行上方的间距里，左右与正文对齐；第一行和挨着色块的不画。
        .when(divider, |row| {
            row.child(
                div()
                    .absolute()
                    .top(space((layout.item_gap / 2.) / 4.))
                    .left(space((divider_left) / 4.))
                    .right(space((layout.item_padding_x + layout.card_padding_x) / 4.))
                    .h(gpui::px(1.))
                    .bg(env.divider()),
            )
        })
        .child(frame)
}

/// 未加载行的骨架：照两行文本卡片画（1.x `renderPlaceholderItem`），标准档高 84 px。
pub fn placeholder(env: &CardEnv) -> AnyElement {
    let tokens = env.tokens;
    let layout = &env.layout;
    let bar = |width: gpui::DefiniteLength| {
        div()
            .h(space((12.) / 4.))
            .w(width)
            .rounded(radius::SM)
            .bg(tokens.fill.default)
    };
    let line = |width: f32| {
        div()
            .flex()
            .h(space(layout.line_height / 4.))
            .items_center()
            .child(bar(relative(width)))
    };
    let lines = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(line(0.75))
        .child(line(0.5));
    let icon = div()
        .size(space((16.) / 4.))
        .flex_none()
        .rounded(radius::SM)
        .bg(tokens.fill.default);

    let frame = div()
        .flex()
        .py(space((layout.card_padding_y) / 4.))
        .px(space((layout.card_padding_x) / 4.))
        .border_color(if layout.seamless {
            env.divider()
        } else {
            kwikpaste_ui::theme::transparent()
        })
        .when(layout.seamless, |frame| frame.border_b_1())
        .when(!layout.seamless, |frame| {
            frame.border_1().rounded(card_radius(env.display))
        });
    let frame = if layout.header_row {
        frame.flex_col().gap(space((layout.body_gap) / 4.)).child(
            div()
                .flex()
                .h(space((layout.header_height) / 4.))
                .items_center()
                .gap(space(1.))
                .when(layout.show_source, |line| line.child(icon))
                .when(layout.show_type, |line| {
                    line.child(bar(space((64.) / 4.).into()))
                }),
        )
    } else {
        frame
            .items_start()
            .gap(space((layout.body_gap) / 4.))
            .when(layout.show_source, |frame| frame.child(icon))
    };

    div()
        .px(space((layout.item_padding_x) / 4.))
        .pt(space((layout.item_gap) / 4.))
        .child(frame.child(lines))
        .into_any_element()
}

/// 卡片要显示的图片：缩略图（图片记录）或单图文件记录的原图；返回（路径，显示框）。
pub fn image_target(item: &ListItem, layout: &LayoutSpec) -> Option<ImageTarget> {
    let mut target = match item.kind {
        ItemKind::Image => Some(ImageTarget {
            crop: false,
            path: item.image_thumbnail_path.clone(),
            modified: None,
            file_name: Some(item.content.clone()),
            display: item.image_display.unwrap_or_else(|| {
                predict_image_box(item.width, item.height, layout.image_max_height)
            }),
        }),
        ItemKind::Files if item.files_preview_kind == Some(FilesPreview::ImagePreview) => {
            let row = item.file_rows().first()?;
            Some(ImageTarget {
                crop: false,
                path: Some(row.path.clone()),
                modified: row.modified,
                file_name: None,
                display: predict_image_box(row.width, row.height, layout.image_max_height),
            })
        }
        _ => None,
    }?;
    // 超过三倍纵横比才截取上部。宽度与普通横图接近，不参与大图原件和复制路径。
    if layout.crop_long_images && target.display.height > 3. * target.display.width {
        target.display.width = (target.display.height * 1.25).round();
        target.crop = true;
    }
    Some(target)
}

/// 卡片图片区的数据来源。
pub struct ImageTarget {
    pub crop: bool,
    /// 已知的图片文件路径；图片记录还没有缩略图时为空。
    pub path: Option<Arc<str>>,
    /// 可变原文件的修改时间；捕获图片的缩略图为空。
    pub modified: Option<i64>,
    /// 缺缩略图时向数据源要缩略图用的文件名（图片记录的 `content`）。
    pub file_name: Option<Arc<str>>,
    pub display: ImageBox,
}

/// 微信输入法扩展收到的记录：来源 id 带 `wetype:` 前缀。
fn is_wetype_origin(item: &ListItem) -> bool {
    item.origin_device_id
        .as_deref()
        .is_some_and(|id| id.starts_with("wetype:"))
}

/// 一周内按分钟、小时或天计。过旧和时钟偏差的记录使用精确日期。
fn relative_time(created_at: DateTime<chrono::Utc>, now: &DateTime<Local>) -> SharedString {
    let age = now.signed_duration_since(created_at);
    match age.num_seconds() {
        0..60 => t("clipboard:age.now"),
        60..3600 => t_count("clipboard:age.minutes", age.num_minutes(), &[]),
        3600..86400 => t_count("clipboard:age.hours", age.num_hours(), &[]),
        86400..604800 => t_count("clipboard:age.days", age.num_days(), &[]),
        _ => time_label(created_at, now).into(),
    }
}

fn visible_time(env: &CardEnv, item: &ListItem) -> Option<SharedString> {
    match env.layout.time {
        TimeFormat::Hidden => None,
        TimeFormat::Exact => Some(time_label(item.created_at, &env.now).into()),
        TimeFormat::Relative => Some(relative_time(item.created_at, &env.now)),
    }
}

/// 悬停相对时间时给出完整的本地日期，精确时间仍沿用既有格式。
fn time_element(env: &CardEnv, item: &ListItem) -> Option<AnyElement> {
    let label = visible_time(env, item)?;
    Some(
        div()
            .id("card-time")
            .flex_none()
            .flex()
            .items_center()
            .kp_text(TextSize::Xs)
            .text_color(env.tokens.text.muted)
            .when(!env.layout.header_row, |node| {
                node.h(space(env.layout.line_height / 4.))
            })
            .child(label)
            .when(env.layout.time == TimeFormat::Relative, |node| {
                node.kp_tooltip(
                    item.created_at
                        .with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string(),
                )
            })
            .into_any_element(),
    )
}

fn meta(
    env: &CardEnv,
    item: &ListItem,
    hint: Option<SharedString>,
    app_icon_state: Option<Visual>,
    actions: Option<AnyElement>,
    checkbox: Option<AnyElement>,
    marks: Div,
) -> Div {
    let tokens = env.tokens;
    let has_actions = actions.is_some();
    let key = if is_wetype_origin(item) {
        "clipboard:origin.fromWeType"
    } else {
        "clipboard:origin.fromDevice"
    };
    let origin = item
        .origin_device_name
        .as_deref()
        .map(|name| t_args(key, &[("name", name)]));

    div()
        .flex()
        .h(space((env.layout.header_height) / 4.))
        .items_center()
        .justify_between()
        .gap(space((6.) / 4.))
        .kp_text(TextSize::Xs)
        .text_color(tokens.text.muted)
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(space((6.) / 4.))
                .overflow_hidden()
                .when(env.layout.show_source || hint.is_some(), |node| {
                    node.child(hinted_icon(env, item, hint, app_icon_state))
                })
                .when(env.layout.show_type, |node| {
                    node.child(type_tag(env, item.type_key()))
                })
                .children(origin.filter(|_| env.layout.show_source).map(|origin| {
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(format!("· {origin}")))
                })),
        )
        // 右上角：平时是置顶、敏感标记和时间；悬停时换成快捷动作（置顶动作本身带状态，标记不再重复），
        // 多选时跟复选框。
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space((6.) / 4.))
                .when(!has_actions, |side| side.child(marks))
                .when(!has_actions, |side| side.children(time_element(env, item)))
                .children(actions)
                .children(checkbox),
        )
}

/// 来源图标；按住修饰键时叠一个数字角标，图标本身隐去（1.x `KeyHint` 包着来源图标）。
fn hinted_icon(
    env: &CardEnv,
    item: &ListItem,
    hint: Option<SharedString>,
    app_icon_state: Option<Visual>,
) -> AnyElement {
    let icon = app_icon(env, item, app_icon_state);
    let Some(key) = hint else {
        return icon;
    };

    div()
        .relative()
        .flex()
        .flex_none()
        .child(div().flex().opacity(0.).child(icon))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(KeyHint::new(key)),
        )
        .into_any_element()
}

/// 类型标签：识别出的子类型（链接、邮箱、颜色、路径）画成淡色底的彩色小胶囊，其余是次级文字。
fn type_tag(env: &CardEnv, key: TypeKey) -> Div {
    let tag = match key {
        TypeKey::Url => env.components.kind_tag.link,
        TypeKey::Email => env.components.kind_tag.email,
        TypeKey::Color => env.components.kind_tag.color,
        TypeKey::Path => env.components.kind_tag.path,
        _ => {
            return div()
                .truncate()
                .text_color(env.tokens.text.secondary)
                .child(type_label(key));
        }
    };

    div()
        .flex_none()
        .px(space(1.5))
        .rounded(radius::SM)
        .bg(tag.background)
        .text_color(tag.foreground)
        .child(type_label(key))
}

fn type_label(key: TypeKey) -> SharedString {
    match key {
        TypeKey::Text => t("clipboard:types.text"),
        TypeKey::Html => t("clipboard:types.html"),
        TypeKey::Rtf => t("clipboard:types.rtf"),
        TypeKey::Url => t("clipboard:types.url"),
        TypeKey::Email => t("clipboard:types.email"),
        TypeKey::Color => t("clipboard:types.color"),
        TypeKey::Path => t("clipboard:types.path"),
        TypeKey::Image => t("clipboard:types.image"),
        TypeKey::Files => t("clipboard:types.files"),
    }
}

/// 生成条目在 UIA/AccessKit 中使用的可读名称。
pub fn accessibility_name(item: &ListItem, now: &DateTime<Local>) -> SharedString {
    let summary = item
        .summary
        .as_deref()
        .or_else(|| match item.kind {
            ItemKind::Image => Some(&*item.content),
            ItemKind::Files => item.file_rows().first().map(|row| &*row.name),
            ItemKind::Text => None,
        })
        .and_then(|value| value.lines().next())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let kind = type_label(item.type_key());
    let time = time_label(item.created_at, now);
    match summary {
        Some(summary) => format!("{kind} · {summary} · {time}").into(),
        None => format!("{kind} · {time}").into(),
    }
}

/// 来源应用图标；同步来的记录用设备平台图标；都没有时是快贴的图标（1.x 的顺序）。
/// 头部行里配 12 px 的小字用 14 px，紧凑密度里和正文并排用 16 px，三种来源同一尺寸。
fn app_icon(env: &CardEnv, item: &ListItem, state: Option<Visual>) -> AnyElement {
    let size = if env.layout.header_row {
        space((14.) / 4.)
    } else {
        space((16.) / 4.)
    };
    if item.source_app_id.is_some() && item.source_app_icon_path.is_some() {
        return match state {
            Some(Visual::Ready(image)) => img(ImageSource::Render(image))
                .size(size)
                .rounded(radius::XS)
                .flex_none()
                .into_any_element(),
            Some(Visual::Loading) => div().size(size).flex_none().into_any_element(),
            Some(Visual::Failed) | None => img(ImageSource::Image(logo()))
                .size(size)
                .flex_none()
                .into_any_element(),
        };
    }

    if item.origin_device_id.is_some() {
        let icon = match item.platform {
            _ if is_wetype_origin(item) => IconName::Smartphone,
            Platform::Macos => IconName::Laptop,
            Platform::Windows => IconName::Monitor,
        };
        return div()
            .flex_none()
            .child(Icon::new(icon).size(size).color(env.tokens.text.secondary))
            .into_any_element();
    }

    img(ImageSource::Image(logo()))
        .size(size)
        .flex_none()
        .into_any_element()
}

/// 快贴图标（1.x `public/logo.png`，macOS 用 `logo-mac.png`）。
pub fn logo() -> Arc<Image> {
    use std::sync::LazyLock;

    static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
        let bytes: &[u8] = if cfg!(target_os = "macos") {
            include_bytes!("../../../assets/logo-mac.png")
        } else {
            include_bytes!("../../../assets/logo.png")
        };
        Arc::new(Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec()))
    });

    LOGO.clone()
}

fn content(env: &CardEnv, item: &ListItem, index: usize, state: &mut CardState) -> AnyElement {
    // 有备注时显示备注；悬停且开了“显示原文”时换回原内容（1.x `NoteContentSwitcher`）。
    if let Some(note) = &item.note
        && !state.show_original
    {
        let title = note_annotation(env, note);
        if env.display.note_summary && !item.is_sensitive {
            let summary = match item.kind {
                ItemKind::Text => item.summary.clone(),
                ItemKind::Files => item.file_rows().first().map(|row| row.name.clone()),
                ItemKind::Image => Some(Arc::from(type_label(TypeKey::Image).as_ref())),
            };
            if let Some(text) = summary.filter(|text| !text.is_empty()) {
                return div()
                    .flex()
                    .flex_col()
                    .gap(space(0.5))
                    .min_w_0()
                    .child(title)
                    .child(
                        div()
                            .kp_text(TextSize::Xs)
                            .text_color(env.tokens.text.secondary)
                            .truncate()
                            .child(shared(&text)),
                    )
                    .into_any_element();
            }
        }
        return title;
    }

    match item.kind {
        ItemKind::Text => {
            let body = text_body(env, item, state.on_link.take());
            match translation_block(env, item) {
                Some(block) => div()
                    .flex()
                    .flex_col()
                    .gap(space(1.5))
                    .child(body)
                    .child(block)
                    .into_any_element(),
                None => body,
            }
        }
        ItemKind::Image => {
            let body = image_body(env, item, index, state.image.take(), state.effects.image);
            match &item.image_text_snippet {
                Some(snippet) => div()
                    .flex()
                    .flex_col()
                    .gap(space(1.5))
                    .child(body)
                    .child(image_text_line(env, snippet))
                    .into_any_element(),
                None => body,
            }
        }
        ItemKind::Files if item.files_preview_kind == Some(FilesPreview::ImagePreview) => {
            image_body(env, item, index, state.image.take(), state.effects.image)
        }
        ItemKind::Files => files_body(env, item.file_rows(), &state.file_icons),
    }
}

fn shared(text: &Arc<str>) -> SharedString {
    // 制表符在 GPUI 里宽度为 0，换成空格免得两边的字粘在一起。
    if text.contains('\t') {
        return SharedString::from(text.replace('\t', "    "));
    }

    SharedString::from(text)
}

/// 只折叠多段网址的中段，保留协议、完整主机和尾段。点击、复制依旧按原记录处理。
fn short_link(text: &str) -> Option<SharedString> {
    let (scheme, rest) = text.split_once("://")?;
    let (host, path) = rest.split_once('/')?;
    let path = path.split(['?', '#']).next()?.trim_end_matches('/');
    let (prefix, tail) = path.rsplit_once('/')?;
    if host.is_empty() || host.contains('@') || prefix.chars().count() < 4 || tail.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}/…/{tail}").into())
}

fn text_body(env: &CardEnv, item: &ListItem, on_link: Option<LinkHandler>) -> AnyElement {
    let tokens = env.tokens;
    if item.sub_kind == Some(SubKind::Color)
        && let Some(value) = &item.color_preview
        && let Some(color) = css_color(value)
    {
        return div()
            .flex()
            .items_center()
            .gap(space((8.) / 4.))
            .text_size(space(env.layout.body_font / 4.))
            .line_height(space(env.layout.line_height / 4.))
            .child(
                div()
                    .size(space((16.) / 4.))
                    .flex_none()
                    .rounded(radius::SM)
                    .border_1()
                    .border_color(tokens.border.subtle)
                    .bg(color),
            )
            .child(div().kp_mono().child(shared(value)))
            .into_any_element();
    }

    let mut summary = item.summary.as_ref().map(shared).unwrap_or_default();
    if env.display.shorten_links
        && item.link_sub_kind() == Some(SubKind::Url)
        && !item.is_sensitive
        && let Some(short) = short_link(&summary)
    {
        summary = short;
    }
    let link = on_link.filter(|_| item.link_sub_kind().is_some());
    let Some(on_link) = link else {
        return div()
            .w_full()
            .text_size(space(env.layout.body_font / 4.))
            .line_height(space(env.layout.line_height / 4.))
            .line_clamp(env.layout.text_max_lines)
            .text_ellipsis()
            .child(summary)
            .into_any_element();
    };

    // 按住修饰键：主色、下划线，点了打开；按下不冒泡给卡片（不选中、不触发单击粘贴）。宽度只到
    // 文字为止，旁边的空白仍是卡片：Ctrl/Cmd 点那里是多选。
    div()
        .id("card-link")
        .self_start()
        .max_w_full()
        .text_size(space(env.layout.body_font / 4.))
        .line_height(space(env.layout.line_height / 4.))
        .line_clamp(env.layout.text_max_lines)
        .text_ellipsis()
        .text_color(tokens.accent.text)
        .underline()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_link(window, cx);
        })
        .child(summary)
        .into_any_element()
}

/// 原文下面的译文：次级文字色，前面一个小图标，最多两行；翻译中时是一行淡色的提示。
/// 备注盖住正文时走不到这里，所以显示备注的卡片没有译文块。
fn translation_block(env: &CardEnv, item: &ListItem) -> Option<AnyElement> {
    if !env.translations {
        return None;
    }
    let tokens = env.tokens;
    let (text, color) = match &item.translation {
        Some(text) => (shared(text), tokens.text.secondary),
        None if item.translating => (t("clipboard:translation.pending"), tokens.text.faint),
        None => return None,
    };

    Some(
        div()
            .flex()
            .items_start()
            .gap(space(1.))
            .text_size(space(env.layout.body_font / 4.))
            .line_height(space(env.layout.line_height / 4.))
            .text_color(color)
            .child(
                div().flex_none().pt(space((3.) / 4.)).child(
                    Icon::new(IconName::Languages)
                        .size(space((14.) / 4.))
                        .color(tokens.text.muted),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_clamp(env.layout.text_max_lines.min(2))
                    .text_ellipsis()
                    .child(text),
            )
            .into_any_element(),
    )
}

fn note_annotation(env: &CardEnv, note: &Arc<str>) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(space(1.))
        .text_size(space(env.layout.body_font / 4.))
        .line_height(space(env.layout.line_height / 4.))
        .child(
            div().flex_none().pt(space((3.) / 4.)).child(
                Icon::new(IconName::NotebookPen)
                    .size(space((14.) / 4.))
                    .color(env.tokens.accent.solid),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .line_clamp(env.layout.text_max_lines)
                .text_ellipsis()
                .child(shared(&Arc::from(note_line(note)))),
        )
        .into_any_element()
}

/// 多行备注在卡片上并成一行，用 ` / ` 隔开（如 `ty / tongyi`），跳过空行。
fn note_line(note: &str) -> String {
    note.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn image_body(
    env: &CardEnv,
    item: &ListItem,
    index: usize,
    image: Option<Visual>,
    opacity: f32,
) -> AnyElement {
    let tokens = env.tokens;
    let Some(target) = image_target(item, &env.layout) else {
        return div().into_any_element();
    };
    let (width, height) = (
        space((target.display.width) / 4.),
        space((target.display.height) / 4.),
    );

    match image.unwrap_or(Visual::Loading) {
        // 圆角缩略图，上面叠一圈不占位置的细描边：白底截图、浅色图片也有边界，行高不变。
        Visual::Ready(image) => div()
            .flex()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(width)
                    .h(height)
                    .when(opacity < 1., |tile| {
                        tile.rounded(radius::SM)
                            .bg(tokens.fill.subtle.opacity(1. - opacity))
                    })
                    .child(
                        img(ImageSource::Render(image))
                            .size_full()
                            .opacity(opacity)
                            .rounded(radius::SM),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded(radius::SM)
                            .border_1()
                            .border_color(tokens.border.divider),
                    )
                    .when(target.crop, |tile| {
                        tile.overflow_hidden().child(
                            div()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .flex()
                                .items_center()
                                .rounded(radius::SM)
                                .px(space(1.))
                                .kp_text(TextSize::Xs)
                                .bg(tokens.surface.overlay)
                                .text_color(tokens.text.secondary)
                                .child(t("clipboard:longImage")),
                        )
                    }),
            )
            .into_any_element(),
        Visual::Failed => div()
            .flex()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .w(width)
                    .h(height)
                    .items_center()
                    .justify_center()
                    .rounded(radius::SM)
                    .bg(tokens.fill.subtle)
                    .child(
                        Icon::new(IconName::ImageOff)
                            .size(space((target.display.height.min(16.)) / 4.))
                            .color(tokens.text.faint),
                    ),
            )
            .into_any_element(),
        Visual::Loading => {
            let skeleton = div()
                .flex_none()
                .w(width)
                .h(height)
                .rounded(radius::SM)
                .bg(tokens.fill.subtle);
            let skeleton = if env.reduce_motion {
                skeleton.into_any_element()
            } else {
                skeleton
                    .with_animation(
                        ElementId::NamedInteger("thumbnail-pulse".into(), index as u64),
                        Animation::new(PULSE_PERIOD)
                            .repeat()
                            .with_easing(pulsating_between(0.5, 1.))
                            .with_max_fps(PULSE_MAX_FPS),
                        |skeleton, delta| skeleton.opacity(delta),
                    )
                    .into_any_element()
            };

            div().flex().child(skeleton).into_any_element()
        }
    }
}

/// 搜索靠图片里的文字命中时，缩略图下面的一行命中片段，关键词用强调色标出。
fn image_text_line(env: &CardEnv, snippet: &TextSnippet) -> AnyElement {
    let tokens = env.tokens;
    let text = SharedString::from(snippet.text.clone());
    let matched = snippet.matched.clone();
    let highlight = (!matched.is_empty()
        && matched.end <= text.len()
        && text.is_char_boundary(matched.start)
        && text.is_char_boundary(matched.end))
    .then(|| {
        (
            matched,
            HighlightStyle {
                color: Some(tokens.accent.text),
                ..HighlightStyle::default()
            },
        )
    });

    div()
        .flex()
        .items_center()
        .gap(space(1.5))
        .min_w_0()
        .kp_text(TextSize::Xs)
        .text_color(tokens.text.secondary)
        .child(
            Icon::new(IconName::ScanText)
                .size(space(3.))
                .color(tokens.text.muted),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(StyledText::new(text).with_highlights(highlight)),
        )
        .into_any_element()
}

fn files_body(env: &CardEnv, rows: &[FileRow], file_icons: &[Option<Visual>]) -> AnyElement {
    let tokens = env.tokens;

    env.body()
        .flex()
        .flex_col()
        .gap(space(1.))
        .children(rows.iter().enumerate().map(|(index, row)| {
            let icon_state = file_icons.get(index).and_then(Option::clone);
            let label = if env.display.file_parent {
                row.path
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .nth(1)
                    .filter(|name| !name.is_empty())
                    .map(|parent| SharedString::from(format!("{parent} / {}", row.name)))
            } else {
                None
            }
            .unwrap_or_else(|| shared(&row.name));
            div()
                .flex()
                .items_center()
                .gap(space(1.))
                .min_w_0()
                .children(row.icon_path.as_ref().map(|_| {
                    match icon_state {
                        Some(Visual::Ready(image)) => img(ImageSource::Render(image))
                            .size(space((20.) / 4.))
                            .flex_none()
                            .into_any_element(),
                        Some(Visual::Loading) | Some(Visual::Failed) | None => {
                            div().size(space((20.) / 4.)).flex_none().into_any_element()
                        }
                    }
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .when(!row.exists, |name| {
                            name.line_through()
                                .text_decoration_color(tokens.text.primary)
                        })
                        .child(label),
                )
        }))
        .into_any_element()
}

/// 宽度换回列表设计像素。用当前字体度量中英文和 emoji，避免按字符数猜宽度。
fn text_width(text: &str, window: &Window) -> f32 {
    super::header::chip_text_width(text, window).as_f32() * 16. / window.rem_size().as_f32()
}

/// 用两轮排版判断是否需要给末尾的 +N 留位。只缩短每行第一个超长片段。
fn chip_widths(widths: &[f32], available: f32, rows: usize) -> Vec<f32> {
    let pack = |reserve: f32| {
        let mut sizes = Vec::new();
        let mut row = 1;
        let mut used = 0.;
        for &width in widths {
            if used > 0. && used + width > available {
                row += 1;
                used = 0.;
            }
            if row > rows {
                break;
            }
            let limit = if row == rows {
                available - reserve
            } else {
                available
            };
            if limit < 24. || (used > 0. && used + width > limit) {
                break;
            }
            let width = width.min(limit);
            sizes.push(width);
            used += width + 4.;
        }
        sizes
    };
    let sizes = pack(0.);
    if sizes.len() == widths.len() {
        sizes
    } else {
        pack(38.)
    }
}

/// 卡片下方的快捷信息，溢出数只统计已提取的片段。
/// `links` 时链接、邮箱显示成链接，点了打开。
fn snippets(
    env: &CardEnv,
    item: &ListItem,
    links: bool,
    on_pick: Option<SnippetHandler>,
    width: f32,
    window: &Window,
) -> Option<AnyElement> {
    if item.quick_snippets.is_empty()
        || !env.display.quick_snippets
        || env.display.snippet_rows == SnippetRows::Preview
    {
        return None;
    }
    let tokens = env.tokens;
    let rows = if env.display.snippet_rows == SnippetRows::Two {
        2
    } else {
        1
    };
    let widths: Vec<_> = item
        .quick_snippets
        .iter()
        .map(|s| {
            text_width(&s.text, window).ceil()
                + 18.
                + if env.snippet_colors.is_some() {
                    12.
                } else {
                    0.
                }
        })
        .collect();
    let sizes = chip_widths(&widths, width.floor() - 2., rows);
    let extra = item.quick_snippets.len().saturating_sub(sizes.len());
    let more = on_pick.clone();
    Some(
        div()
            .flex()
            .flex_wrap()
            .max_h(space(if rows == 2 { 13. } else { 6. }))
            .gap(space(1.))
            .overflow_hidden()
            .children(item.quick_snippets.iter().zip(sizes).enumerate().map(
                |(index, (snippet, width))| {
                    let text: Arc<str> = Arc::from(snippet.text.as_str());
                    let long = text.chars().nth(SNIPPET_TOOLTIP_MIN_CHARS - 1).is_some();
                    let openable = snippet_open_url(snippet.kind, &snippet.text).is_some();
                    let open = links && openable;
                    let chip = div()
                        .id(ElementId::NamedInteger("snippet".into(), index as u64))
                        .flex()
                        .w(space(width / 4.))
                        .flex_none()
                        .h(space((24.) / 4.))
                        .max_w_full()
                        .items_center()
                        .px(space((8.) / 4.))
                        .rounded(radius::MD)
                        .bg(tokens.fill.subtle)
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .when_some(env.snippet_colors, |chip, colors| {
                            chip.gap(space(1.5))
                                .child(snippet_dot(snippet_color(&colors, snippet.kind)))
                        })
                        // 提示挂在内容上：它自己要 `on_hover`，和小块的悬停（右键菜单认它）分开。
                        .child(
                            div()
                                .id(ElementId::NamedInteger("snippet-text".into(), index as u64))
                                .truncate()
                                .when(open, |text| text.text_color(tokens.accent.text).underline())
                                .child(SharedString::from(&text))
                                .when(long && on_pick.is_some(), |label| {
                                    label.kp_tooltip(SharedString::from(&text))
                                }),
                        );
                    let Some(on_pick) = on_pick.clone() else {
                        return chip.into_any_element();
                    };
                    let kind = snippet.kind;
                    let on_hover = on_pick.clone();
                    let hover_text = text.clone();
                    let on_open = on_pick.clone();
                    let open_text = text.clone();

                    // 按下时拦住事件，不触发卡片的选中、单击粘贴和双击粘贴（1.x `SnippetChip`）。
                    chip.cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(tokens.fill.default)
                                .text_color(tokens.text.primary)
                        })
                        .on_hover(move |hovered, window, cx| {
                            let event = SnippetEvent::Hover {
                                text: hover_text.clone(),
                                kind,
                                hovered: *hovered,
                            };
                            on_hover(event, window, cx);
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when(openable, |chip| {
                            chip.on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                                cx.stop_propagation();
                                on_open(SnippetEvent::Open(open_text.clone(), kind), window, cx);
                            })
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let event = if open {
                                SnippetEvent::Open(text.clone(), kind)
                            } else {
                                SnippetEvent::Pick(text.clone())
                            };
                            on_pick(event, window, cx);
                        })
                        .into_any_element()
                },
            ))
            .when(extra > 0, |row| {
                row.child(
                    div()
                        .id("more-snippets")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .h(space(6.))
                        .w(space(8.5))
                        .max_w_full()
                        .rounded(radius::MD)
                        .bg(tokens.fill.subtle)
                        .kp_text(TextSize::Xs)
                        .text_color(tokens.text.secondary)
                        .child(SharedString::from(format!("+{extra}")))
                        .when_some(more, |button, handler| {
                            button
                                .cursor_pointer()
                                .role(gpui::Role::Button)
                                .aria_label(crate::i18n::t_count(
                                    "clipboard:moreSnippets",
                                    extra as i64,
                                    &[],
                                ))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    handler(SnippetEvent::More, window, cx);
                                })
                        }),
                )
            })
            .into_any_element(),
    )
}

/// 快捷信息「打开」的去处：链接（`www.` 开头补 `https://`）用浏览器、邮箱用 `mailto:`；
/// 其它类型（以及 `ftp://` 这类不交给浏览器的链接）没有。
pub fn snippet_open_url(kind: SnippetKind, text: &str) -> Option<String> {
    let starts_with = |prefix: &str| {
        text.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    match kind {
        SnippetKind::Link if starts_with("www.") => Some(format!("https://{text}")),
        SnippetKind::Link if starts_with("http://") || starts_with("https://") => {
            Some(text.to_owned())
        }
        SnippetKind::Email => Some(format!("mailto:{text}")),
        _ => None,
    }
}

/// 快捷信息类型对应的颜色。
pub fn snippet_color(colors: &SnippetTokens, kind: SnippetKind) -> KindTag {
    match kind {
        SnippetKind::Custom => colors.custom,
        SnippetKind::Number => colors.number,
        SnippetKind::Phone => colors.phone,
        SnippetKind::Email => colors.email,
        SnippetKind::Time => colors.time,
        SnippetKind::Link => colors.link,
    }
}

/// 快捷信息前的类型圆点。
pub fn snippet_dot(color: KindTag) -> Div {
    div()
        .flex_none()
        .size(space(1.5))
        .rounded_full()
        .bg(color.foreground)
}

/// 两种密度的状态图标保持相同尺寸和垂直对齐。
fn status_marks(
    tokens: &SemanticTokens,
    favorite: bool,
    pinned: bool,
    sensitive: bool,
    effects: Effects,
) -> Div {
    let size = TextSize::Sm.font_size();
    div()
        .flex()
        .flex_none()
        .h(space(5.))
        .items_center()
        .gap(space(1.))
        .when(favorite, |marks| {
            marks.child(
                Icon::new(IconName::Star)
                    .size(size)
                    .when(effects.star_scale != 1., |icon| {
                        icon.scale(effects.star_scale)
                    })
                    .color(tokens.status.warning.solid.opacity(effects.favorite)),
            )
        })
        .when(pinned, |marks| {
            marks.child(
                Icon::new(IconName::PushPin)
                    .size(size)
                    .rotate(gpui::radians(-std::f32::consts::FRAC_PI_4))
                    .color(tokens.text.secondary),
            )
        })
        .when(sensitive, |marks| {
            marks.child(
                Icon::new(IconName::KeyRound)
                    .size(size)
                    .color(tokens.text.muted),
            )
        })
}

#[cfg(test)]
mod tests {
    use kwikpaste_core::clipboard::SnippetKind;

    use super::{note_line, snippet_open_url};

    #[test]
    fn overflow_reserves_room_and_chips_use_both_rows() {
        assert_eq!(super::chip_widths(&[50., 50.], 104., 1), vec![50., 50.]);
        assert_eq!(super::chip_widths(&[90., 50., 60.], 110., 1), vec![72.]);
        assert_eq!(
            super::chip_widths(&[180., 50., 50.], 110., 2),
            vec![110., 50., 50.]
        );
        assert!(super::chip_widths(&[80., 80.], 40., 1).is_empty());
    }

    #[test]
    fn multi_line_notes_join_into_one_line() {
        assert_eq!(note_line("ty\n tongyi \n\n"), "ty / tongyi");
        assert_eq!(note_line("备注"), "备注");
    }

    #[test]
    fn compact_url_keeps_the_real_authority() {
        assert_eq!(
            super::short_link("https://docs.example.org/help/long/item?q=123").as_deref(),
            Some("https://docs.example.org/…/item")
        );
        assert!(super::short_link("https://example.org@evil.example/folder/item").is_none());
    }

    #[test]
    fn only_links_and_emails_open() {
        let open = |kind, text| snippet_open_url(kind, text);
        assert_eq!(
            open(SnippetKind::Link, "https://a.com/x").as_deref(),
            Some("https://a.com/x")
        );
        assert_eq!(
            open(SnippetKind::Link, "WWW.a.com").as_deref(),
            Some("https://WWW.a.com")
        );
        assert_eq!(open(SnippetKind::Link, "ftp://a.com"), None);
        assert_eq!(
            open(SnippetKind::Email, "a@b.com").as_deref(),
            Some("mailto:a@b.com")
        );
        assert_eq!(open(SnippetKind::Number, "123456"), None);
    }
}
