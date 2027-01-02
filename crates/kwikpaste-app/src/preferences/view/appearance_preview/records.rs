//! 样例只组装内存中的记录。禁止连接用户历史、读取文件或给动作图标绑定真实操作。
use super::*;
use crate::clipboard::{
    model::{
        actions::{action_limit, visible_actions},
        item::{FileRow, FilesPreview, ItemKind, ListItem, Platform, SubKind},
        layout::LayoutSpec,
    },
    view::{
        card::{self, CardEnv, Visual},
        quick_action_glyph,
    },
};
use chrono::{Local, Utc};
use kwikpaste_core::{
    clipboard::{QuickSnippet, SnippetKind},
    db::models::{ClipboardKind, ClipboardSubKind},
    presenter::available_actions,
    settings::{ActionKind, Display, ItemAction, SnippetPreferences},
};
use std::sync::{Arc, OnceLock};

/// 可用动作走与真实记录相同的能力表，包含平台对应的 Finder 或资源管理器入口。
pub(in crate::preferences::view) fn action_item(kind: ActionKind) -> ListItem {
    use ActionKind::*;
    let (item_kind, sub_kind, raw, sub, text) = match kind {
        Text => (
            ItemKind::Text,
            None,
            ClipboardKind::Text,
            None,
            t("preferences:livePreview.meeting"),
        ),
        Link => (
            ItemKind::Text,
            Some(SubKind::Url),
            ClipboardKind::Text,
            Some(ClipboardSubKind::Url),
            "https://paste.fastthree.com/docs/layout/review".into(),
        ),
        Email => (
            ItemKind::Text,
            Some(SubKind::Email),
            ClipboardKind::Text,
            Some(ClipboardSubKind::Email),
            "team@example.com".into(),
        ),
        Image => (
            ItemKind::Image,
            None,
            ClipboardKind::Image,
            None,
            t("preferences:livePreview.image"),
        ),
        Files => (
            ItemKind::Files,
            None,
            ClipboardKind::Files,
            None,
            t("preferences:livePreview.files.file1"),
        ),
    };
    ListItem {
        id: Arc::from("appearance-sample"),
        kind: item_kind,
        sub_kind,
        group_id: None,
        content: Arc::from(""),
        summary: Some(Arc::from(text.as_ref())),
        width: Some(960),
        height: Some(600),
        is_favorite: false,
        is_pinned: false,
        is_sensitive: false,
        platform: if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Windows
        },
        note: None,
        created_at: Utc::now(),
        source_app_id: None,
        source_app_name: None,
        source_app_icon_path: None,
        origin_device_id: None,
        origin_device_name: None,
        image_thumbnail_path: None,
        file_entries: (kind == Files).then(|| files(1)),
        files_preview_kind: (kind == Files).then_some(FilesPreview::List),
        available_actions: available_actions(raw, sub, false, false)
            .into_iter()
            .map(Into::into)
            .collect(),
        color_preview: None,
        quick_snippets: Vec::new(),
        image_display: None,
        has_image_text: false,
        image_text_snippet: None,
        translation: None,
        translating: false,
    }
}

fn files(count: usize) -> Vec<FileRow> {
    (1..=count)
        .map(|n| {
            let file = if n == 3 { 2 } else { n };
            let name = t(&format!("preferences:livePreview.files.file{file}"));
            let folder = t(if n % 2 == 0 {
                "preferences:livePreview.folder"
            } else {
                "preferences:design.folder"
            });
            FileRow {
                path: Arc::from(format!("{folder}/{name}")),
                name: Arc::from(name.as_ref()),
                is_dir: false,
                is_image: file == 2,
                exists: true,
                modified: None,
                icon_path: None,
                width: None,
                height: None,
            }
        })
        .collect()
}

/// 用主题色画横向风景和纵向文稿，截图与长图的显示框从主面板算法取得。
fn sample_image(env: &CardEnv, item: &ListItem, transparent: bool) -> Option<Visual> {
    if item.kind != ItemKind::Image {
        return None;
    }
    let top = card::image_target(item, &env.layout)?.crop;
    let tall = item.height > item.width;
    let dark = env.tokens.surface.panel.l < env.tokens.text.primary.l;
    static IMAGES: [OnceLock<Arc<gpui::RenderImage>>; 8] = [const { OnceLock::new() }; 8];
    let index = usize::from(dark) * 4
        + if transparent {
            3
        } else {
            usize::from(tall) + usize::from(top)
        };
    let value = IMAGES.get(index)?.get_or_init(|| {
        let (width, height) = if top {
            (200, 160)
        } else if tall {
            (72, 640)
        } else {
            (240, 150)
        };
        let preview = env.components.appearance_preview;
        let [sky, _] = preview.sky;
        let [wave, crest] = preview.wave;
        let bgra_pixel = |color: Hsla| {
            let color = gpui::Rgba::from(color);
            image::Rgba([
                (color.b * 255.) as u8,
                (color.g * 255.) as u8,
                (color.r * 255.) as u8,
                255,
            ])
        };
        let pixels = image::RgbaImage::from_fn(width, height, |x, y| {
            let u = x as f32 / width as f32;
            let v = y as f32 / height as f32;
            if transparent && (u - 0.5).powi(2) + (v - 0.5).powi(2) * 0.39 > 0.09 {
                return image::Rgba(Default::default());
            }
            let color = if tall {
                if v < 0.14 {
                    crest
                } else if u > 0.1 && u < 0.85 && y % 17 < 5 {
                    wave
                } else {
                    sky
                }
            } else if (u - 0.75).powi(2) + (v - 0.28).powi(2) * 0.39 < 0.006 {
                env.tokens.status.warning.solid
            } else if v > 0.85 - (u - 0.3).abs() * 0.67 {
                crest
            } else if v > 0.3 + (u - 0.38).abs() * 0.85 {
                wave
            } else {
                sky
            };
            bgra_pixel(color)
        });
        Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)]))
    });
    Some(Visual::Ready(value.clone()))
}

/// 快捷信息只用固定数据，显示筛选沿用用户选择，不执行用户自定义正则。
fn snippets(preferences: &SnippetPreferences) -> Vec<QuickSnippet> {
    let mut samples = vec![
        QuickSnippet {
            kind: SnippetKind::Time,
            text: "15:30".into(),
        },
        QuickSnippet {
            kind: SnippetKind::Number,
            text: "827 615 309".into(),
        },
        QuickSnippet {
            kind: SnippetKind::Email,
            text: "team@example.com".into(),
        },
    ];
    samples.retain(|entry| preferences.enabled.contains(&entry.kind));
    samples.sort_by_key(|entry| {
        preferences
            .priority
            .iter()
            .position(|kind| *kind == entry.kind)
            .unwrap_or(usize::MAX)
    });
    samples
}

fn actions(env: &CardEnv, item: &ListItem, configured: &[ItemAction]) -> Option<AnyElement> {
    let actions = visible_actions(configured, item);
    if actions.is_empty() {
        return None;
    }
    let limit = action_limit(env.available_width(), actions.len());
    let extra = actions.len() > limit;
    let icons = actions
        .into_iter()
        .take(limit)
        .map(|a| quick_action_glyph(a).0)
        .chain(extra.then_some(IconName::Ellipsis));
    Some(
        div()
            .flex()
            .items_center()
            .gap(unit(2.))
            .children(icons.map(|icon| {
                div()
                    .size(unit(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(glyph_icon(
                        icon,
                        14.,
                        if icon == IconName::Trash {
                            env.tokens.status.danger.text
                        } else {
                            env.tokens.text.secondary
                        },
                    ))
            }))
            .into_any_element(),
    )
}

pub(in crate::preferences::view) fn action_example(
    kind: ActionKind,
    display: Display,
    configured: &[ItemAction],
    window: &Window,
    cx: &App,
) -> AnyElement {
    let env = environment(display, 330., theme::semantic(cx), theme::components(cx));
    let item = action_item(kind);
    card::sample(
        &env,
        &item,
        0,
        sample_image(&env, &item, false),
        actions(&env, &item, configured),
        window,
    )
}

fn environment(
    display: Display,
    width: f32,
    tokens: &'static theme::SemanticTokens,
    components: &'static theme::components::ComponentTokens,
) -> CardEnv {
    CardEnv {
        display,
        width,
        tokens,
        components,
        layout: LayoutSpec::from_settings(&display),
        snippet_colors: display.quick_snippet_colors.then_some(components.snippet),
        a11y: false,
        now: Local::now(),
        reduce_motion: true,
        translations: false,
    }
}

impl Sample<'_> {
    /// 按设置切换样例内容，排版、来源、时间、备注、溢出和动作位置统一由卡片视图决定。
    pub(super) fn row(&self, index: usize, width: f32, window: &Window) -> AnyElement {
        let env = environment(self.display, width, self.tokens, self.components);
        let mut item = action_item(if index == 1 || index == 4 {
            ActionKind::Link
        } else {
            ActionKind::Text
        });
        let mut strip = None;
        let mut text = record(index, self.details);
        if self.details && index == 0 {
            match self.sample {
                CardSample::Actions => {
                    item = action_item(self.action_kind);
                    strip = actions(&env, &item, self.actions);
                    text = item
                        .summary
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned()
                        .into();
                }
                CardSample::Files => {
                    item = action_item(ActionKind::Files);
                    item.file_entries = Some(files(self.display.file_entry_limit()));
                }
                CardSample::Image | CardSample::LongImage | CardSample::TransparentImage => {
                    item = action_item(ActionKind::Image);
                    if self.sample == CardSample::LongImage {
                        item.width = Some(1080);
                        item.height = Some(9600);
                    }
                }
                CardSample::Text | CardSample::ExpandedText => {
                    text = t("preferences:design.longText");
                }
                CardSample::Link => {
                    item = action_item(ActionKind::Link);
                    text =
                        "https://paste.fastthree.com/docs/appearance/window-layout/review".into();
                }
                CardSample::Note => {
                    item.note = Some(Arc::from(t("preferences:design.sampleNote").as_ref()))
                }
                CardSample::Meeting => {
                    item.quick_snippets = snippets(self.snippets);
                    text = format!("{text} · team@example.com").into();
                }
            }
        }
        item.id = Arc::from(format!("appearance-record-{index}"));
        item.summary = Some(Arc::from(text.as_ref()));
        item.created_at = env
            .now
            .to_utc()
            .checked_sub_signed(chrono::Duration::minutes(5 * index as i64))
            .unwrap_or_else(Utc::now);
        // 调行数时展示普通记录，单独调「展开当前项」时才让该样例成为当前记录。
        let position = if self.details && index == 0 && self.sample == CardSample::Text {
            1
        } else {
            index % 3
        };
        card::sample(
            &env,
            &item,
            position,
            sample_image(&env, &item, self.sample == CardSample::TransparentImage),
            strip,
            window,
        )
    }
}
