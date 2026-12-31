//! 单条记录的操作：写回剪贴板（复制、粘贴前准备、片段、快速粘贴）、手动读取、收藏置顶备注分组、
//! 删除与清空、链接与文件定位、图片另存。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use chrono::{DateTime, Local, TimeZone, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::clipboard::{
    self, build_item_with_settings, materialize_source, resolve_fragment, select_words,
    split_words, validate_image_file_name, ClipboardFragment, ClipboardPayload, ClipboardReader,
    WordSplit,
};
use crate::db::items::{
    clear_items, delete_item, delete_items, find_item_by_id, find_item_id_at,
    increment_item_use_count, list_item_refs, mark_item_favorite, reorder_item,
    restore_item_original_content, selected_items, toggle_item_favorite, toggle_item_pinned,
    touch_item_last_used, update_item_group, update_item_note, update_item_text_content,
    ReorderAnchor, ReorderSection,
};
use crate::db::models::{
    ClipboardGroupFilter, ClipboardItem, ClipboardItemQuery, ClipboardItemRef, ClipboardKind,
    ClipboardSubKind,
};
use crate::db::overview::{clear_scope, ClearScope};
use crate::error::{AppError, Result};
use crate::events::CoreEvent;
use crate::i18n::commands::{label, Key};
use crate::presenter::ClipboardItemView;
use crate::root::{Core, CoreInner};
use crate::settings::Content;
use crate::sync::remote::{self, MetaChange};

/// 复制写回后的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyOutcome {
    /// 设置要求从历史复制后隐藏剪贴板窗口；窗口被用户固定时宿主应忽略。
    pub hide_window: bool,
}

/// 多选合并的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergedSelection {
    /// 全是文本：按列表顺序换行连接的纯文本。
    Text(String),
    /// 全是图片 / 文件：按列表顺序合成的一份文件列表，图片取原图，已不存在的文件跳过。
    Files(Vec<String>),
}

/// 备注更新结果：归一化后的备注（去前后空白，纯空白为 `None`）与是否顺带自动收藏。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNoteResult {
    pub note: Option<String>,
    pub auto_favorited: bool,
}

/// 图片另存：原图路径与另存为对话框的默认文件名。宿主弹对话框、复制文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSave {
    pub source: PathBuf,
    pub default_file_name: String,
}

/// 手动读取剪贴板的结果。
#[derive(Debug, Clone)]
pub struct CapturedItem {
    /// 生效行的 id：命中去重时是已有记录。
    pub id: String,
    /// 这次读到的内容转成的记录（命中去重时它的 id 与 `id` 不同，未入库）。
    pub item: ClipboardItem,
    pub deduplicated: bool,
}

/// 切换剪贴板后给提示小窗的内容：选中记录和它附近的几条，按列表顺序。
#[derive(Debug, Clone)]
pub struct SwitchOutcome {
    pub rows: Vec<ClipboardItemView>,
    /// 选中的是 `rows` 里的第几条。
    pub selected: usize,
}

/// 一次快速粘贴的占用凭据：剪贴板已写好，宿主在注入粘贴按键（或放弃）后丢弃它。
/// 凭据存在期间新的快速粘贴触发会被忽略，避免连按叠出多次粘贴。
pub struct QuickPasteTicket {
    core: Arc<CoreInner>,
    pub item_id: String,
    pub kind: ClipboardKind,
}

impl Drop for QuickPasteTicket {
    fn drop(&mut self) {
        self.core
            .quick_paste_running
            .store(false, Ordering::Release);
    }
}

/// 抢占快速粘贴；没抢到（上一次还没粘完）时返回 `None`。抢到后途中出错也会随丢弃释放。
struct QuickPasteGuard(Option<Arc<CoreInner>>);

impl QuickPasteGuard {
    fn acquire(core: &Arc<CoreInner>) -> Option<Self> {
        (!core.quick_paste_running.swap(true, Ordering::AcqRel)).then(|| Self(Some(core.clone())))
    }

    fn into_ticket(mut self, item: &ClipboardItem) -> QuickPasteTicket {
        let core = self.0.take().expect("quick paste guard already consumed");
        QuickPasteTicket {
            core,
            item_id: item.id.clone(),
            kind: item.kind,
        }
    }

    fn into_plain_ticket(mut self, kind: ClipboardKind) -> QuickPasteTicket {
        let core = self.0.take().expect("quick paste guard already consumed");
        QuickPasteTicket {
            core,
            item_id: "clipboard".to_owned(),
            kind,
        }
    }
}

impl Drop for QuickPasteGuard {
    fn drop(&mut self) {
        if let Some(core) = &self.0 {
            core.quick_paste_running.store(false, Ordering::Release);
        }
    }
}

/// 计算复制写回是否强制走纯文本；默认复制纯文本只作用于文本记录。
pub(crate) fn should_write_plain_for_copy(
    force_plain: bool,
    kind: ClipboardKind,
    copy_plain: bool,
) -> bool {
    force_plain || kind == ClipboardKind::Text && copy_plain
}

/// 计算粘贴写回是否强制走纯文本；文本去格式与文件路径粘贴分别由各自设置控制。
/// 快速粘贴与窗口内默认粘贴用同一套规则。
pub(crate) fn should_write_plain_for_paste(
    force_plain: bool,
    kind: ClipboardKind,
    paste_plain: bool,
    paste_files_as_path: bool,
) -> bool {
    force_plain
        || kind == ClipboardKind::Text && paste_plain
        || kind == ClipboardKind::Files && paste_files_as_path
}

/// 默认粘贴时，这份换行分隔的文件列表是否按「粘贴文件为路径」设置写成路径文本。
/// 全是微信、QQ 聊天里的文件时不写路径：那是聊天软件内部的缓存位置，粘贴出来没有用。
fn pastes_files_as_path(content: &Content, files: &str) -> bool {
    content.paste_files_as_path && !files.split('\n').all(clipboard::is_chat_file)
}

/// 决定一次全局纯文本粘贴要写入的文本；空文本和图片返回 `None`。
/// 文本去掉末尾空白，与列表里的纯文本写回一致（Excel 复制的文本自带结尾换行）。
pub fn plain_paste_decision(payload: &ClipboardPayload) -> Option<String> {
    match payload {
        ClipboardPayload::Text(text) if !text.text.trim_end().is_empty() => {
            Some(text.text.trim_end().to_owned())
        }
        ClipboardPayload::Files(files) => {
            let content = files
                .iter()
                .filter(|path| !path.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            (!content.is_empty()).then_some(content)
        }
        ClipboardPayload::Text(_) | ClipboardPayload::Image(_) => None,
    }
}

/// 打开链接的目标：富文本用原始纯文本，`mailto` 时补 `mailto:`，`www.` 开头补 `https://`。
/// 目标为空返回 `None`，绝不把 HTML/RTF 源交给系统打开。
fn link_target(item: &ClipboardItem, mailto: bool) -> Option<String> {
    let value = if matches!(
        item.sub_kind,
        Some(ClipboardSubKind::Html | ClipboardSubKind::Rtf)
    ) {
        item.search_text.as_deref().unwrap_or("")
    } else {
        &item.content
    }
    .trim();
    if value.is_empty() {
        return None;
    }

    Some(if mailto {
        format!("mailto:{value}")
    } else if value.starts_with("www.") {
        format!("https://{value}")
    } else {
        value.to_owned()
    })
}

/// 在文件管理器中显示的目标：文件记录取第一条路径，文本记录（路径子类型）取 trim 后的原文。
fn reveal_target(item: &ClipboardItem) -> Option<String> {
    let target = if item.kind == ClipboardKind::Files {
        item.content
            .split('\n')
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned()
    } else {
        item.content.trim().to_owned()
    };

    (!target.is_empty()).then_some(target)
}

/// 图片另存为对话框的默认文件名，按 `tz` 所在时区的复制时间命名。
fn default_saved_image_file_name<Tz: TimeZone>(created_at: &DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let local = created_at.with_timezone(tz);

    format!("KwikPaste-image-{}.png", local.format("%Y%m%d-%H%M%S"))
}

/// 归一化备注：去前后空白，纯空白视为清空。
fn normalize_note(note: Option<&str>) -> Option<&str> {
    note.map(str::trim).filter(|trimmed| !trimmed.is_empty())
}

/// 按 id 取完整记录，不存在时报错。
async fn find_required(pool: &SqlitePool, id: &str) -> Result<ClipboardItem> {
    find_item_by_id(pool, id)
        .await?
        .ok_or_else(|| AppError::Clipboard(format!("clipboard item not found: {id}")))
}

/// 打开剪贴板写回一条记录并登记回环抑制。写回（含 Windows 图片转 DIB）是阻塞 I/O，放到阻塞线程池；
/// 后端在闭包内打开、用完即弃，不依赖特定线程。
async fn write_item(core: &Arc<CoreInner>, item: ClipboardItem, plain: bool) -> Result<()> {
    core.set_current_item(&item.id);
    let core = Arc::clone(core);
    tokio::task::spawn_blocking(move || {
        let backend = core.clipboard()?;
        clipboard::write_to_clipboard(&*backend, &core.images, &core.guard, &item, plain)
    })
    .await
    .map_err(|err| AppError::Other(anyhow::anyhow!("clipboard write task failed: {err}")))?
}

/// 打开剪贴板写回一段纯文本并登记回环抑制。
fn write_fragment(core: &CoreInner, text: &str) -> Result<()> {
    let backend = core.clipboard()?;
    clipboard::write_text_fragment(&*backend, &core.guard, text)
}

/// 打开剪贴板写回一份文件列表并登记回环抑制。
fn write_file_list(core: &CoreInner, paths: Vec<String>) -> Result<()> {
    let backend = core.clipboard()?;
    core.guard.suppress(crate::db::items::content_hash(
        ClipboardKind::Files,
        &paths.join("\n"),
    ));
    backend.set_files(paths)
}

/// 按当前列表顺序读出多选的记录并合并（`ids` 的传入顺序无关，分页参数不影响）。不足两条时返回
/// `None`；文本与图片 / 文件混选，或选中的文件都已不存在时返回用户可读的错误。
async fn merge_selection(
    core: &CoreInner,
    pool: &SqlitePool,
    ids: Vec<String>,
    query: &ClipboardItemQuery,
) -> Result<Option<(Vec<ClipboardItem>, MergedSelection)>> {
    if ids.len() < 2 {
        return Ok(None);
    }

    let items = selected_items(pool, query, &ids).await?;
    if items.len() < 2 {
        return Ok(None);
    }

    let texts = items
        .iter()
        .filter(|item| item.kind == ClipboardKind::Text)
        .count();
    let merged = if texts == items.len() {
        MergedSelection::Text(
            items
                .iter()
                .map(clipboard::fragment_source)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else if texts == 0 {
        // 逐个路径探测磁盘是同步 I/O，放到阻塞线程池。
        let sources: Vec<(ClipboardKind, String)> = items
            .iter()
            .map(|item| (item.kind, item.content.clone()))
            .collect();
        let images = core.images.clone();
        let paths = tokio::task::spawn_blocking(move || {
            sources
                .into_iter()
                .flat_map(|(kind, content)| match kind {
                    ClipboardKind::Image => image_origin_path(&images, &content)
                        .map(|path| path.to_string_lossy().into_owned())
                        .into_iter()
                        .collect::<Vec<_>>(),
                    _ => content
                        .split('\n')
                        .filter(|path| !path.is_empty() && Path::new(path).exists())
                        .map(str::to_owned)
                        .collect(),
                })
                .collect::<Vec<String>>()
        })
        .await
        .map_err(|err| AppError::Other(anyhow::anyhow!("file check task failed: {err}")))?;
        if paths.is_empty() {
            return Err(AppError::Clipboard(
                label(core.language(), Key::SelectionFilesMissing).to_owned(),
            ));
        }
        MergedSelection::Files(paths)
    } else {
        return Err(AppError::Clipboard(
            label(core.language(), Key::SelectionMixedKinds).to_owned(),
        ));
    };

    Ok(Some((items, merged)))
}

/// 复制图片里识别出的文字：这是新内容，不登记回环，由监听当作一次普通复制记成文字记录；原图不算复用。
fn write_recognized_text(core: &CoreInner, text: &str) -> Result<()> {
    core.clipboard()?.set_text(text.to_owned())
}

/// 图片另存与文件粘贴共用的原图校验和路径解析。只复制了一个图片文件的文件记录（列表按图片显示）
/// 的原图就是那个文件，大图预览、另存和贴到屏幕都用它。
fn original_image_path(core: &CoreInner, item: &ClipboardItem) -> Result<PathBuf> {
    match item.kind {
        ClipboardKind::Image => image_origin_path(&core.images, &item.content),
        ClipboardKind::Files => crate::presenter::single_image_file(&item.content)
            .ok_or_else(|| AppError::Clipboard("selected item is not an image".to_owned())),
        ClipboardKind::Text => Err(AppError::Clipboard(
            "selected item is not an image".to_owned(),
        )),
    }
}

/// 校验图片文件名并解析原图路径，原图不存在时报错。
fn image_origin_path(images: &clipboard::ImageStore, file_name: &str) -> Result<PathBuf> {
    validate_image_file_name(file_name)?;

    let source = images.origin_path(file_name);
    if !source.is_file() {
        return Err(AppError::Clipboard("image file does not exist".to_owned()));
    }
    Ok(source)
}

/// 删除一条记录，图片记录连带删除原图与缩略图（删文件失败只记日志）。远程同步收到的删除也走这里。
pub(crate) async fn delete_one(core: &CoreInner, id: &str) -> Result<()> {
    let _ocr = core.ocr.suspend().await;
    let _exclusive = core.cleanup.exclusive().await;
    let pool = core.db.pool().await;
    if let Some(file_name) = delete_item(&pool, id).await? {
        if let Err(err) = core.images.remove(&file_name) {
            log::warn!("remove deleted image {file_name} failed: {err}");
        }
    }
    Ok(())
}

/// 按设置决定是否把复制 / 粘贴历史记录计为一次复用：计入时累加次数、刷新 `updated_at` 并通知宿主；
/// 不计入时也记下最后使用时间，自动清理按它判断。
pub(crate) async fn mark_item_reused_if_enabled(
    core: &CoreInner,
    pool: &SqlitePool,
    id: &str,
    kind: ClipboardKind,
) -> Result<()> {
    if !core.settings.snapshot().clipboard.content.update_on_reuse {
        if let Err(err) = touch_item_last_used(pool, id).await {
            log::warn!("touch last used time of item {id} failed: {err}");
        }
        return Ok(());
    }

    increment_item_use_count(pool, id).await?;
    core.events.emit(CoreEvent::ClipboardUpserted {
        id: id.to_owned(),
        kind,
        deduplicated: true,
        group_id: None,
    });
    Ok(())
}

/// 读取记录并从原文里取出片段文本；记录已删除或片段已对不上原文时返回用户可读错误。
async fn load_fragment_text(
    core: &CoreInner,
    pool: &SqlitePool,
    id: &str,
    fragment: &ClipboardFragment,
) -> Result<(ClipboardKind, String)> {
    let item = find_required(pool, id).await?;
    let text = match fragment {
        ClipboardFragment::ImageWords { .. } | ClipboardFragment::ImageTextRange { .. }
            if item.kind == ClipboardKind::Image && core.extensions.resolve("ocr").is_some() =>
        {
            let recognized: Option<String> = sqlx::query_scalar(
                "SELECT text FROM image_texts WHERE item_id = ? AND status = 'done'",
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(anyhow::Error::from)?;
            recognized.and_then(|text| match fragment {
                ClipboardFragment::ImageWords { indices } => select_words(&text, indices),
                ClipboardFragment::ImageTextRange { start, end } => {
                    if start >= end || *end > text.chars().count() {
                        return None;
                    }
                    Some(text.chars().skip(*start).take(end - start).collect())
                }
                _ => None,
            })
        }
        ClipboardFragment::TranslationWords { indices }
            if crate::translate::eligible(&item)
                && core.extensions.resolve("translate").is_some() =>
        {
            crate::translate::load(pool, id, &item.content_hash)
                .await
                .map_err(anyhow::Error::from)?
                .and_then(|translation| select_words(&translation.text, indices))
        }
        ClipboardFragment::ImageQrCode => {
            let path = original_image_path(core, &item)?;
            let codes = tokio::task::spawn_blocking(move || clipboard::qr::decode_qr_codes(&path))
                .await
                .map_err(|err| AppError::Other(anyhow::anyhow!("QR code task failed: {err}")))??;
            if codes.is_empty() {
                return Err(AppError::Clipboard(
                    label(core.language(), Key::QrCodeNotFound).to_owned(),
                ));
            }
            Some(codes.join("\n"))
        }
        ClipboardFragment::Snippet { .. } | ClipboardFragment::Words { .. }
            if item.kind == ClipboardKind::Text =>
        {
            resolve_fragment(&item, fragment)
        }
        _ => None,
    }
    .ok_or_else(|| {
        AppError::Clipboard(label(core.language(), Key::FragmentUnavailable).to_owned())
    })?;

    Ok((item.kind, text))
}

impl Core {
    /// 多选合并（见 [`MergedSelection`]），拖出用，不写剪贴板。`query` 必须与列表一致。
    pub async fn merge_selection(
        &self,
        ids: Vec<String>,
        mut query: ClipboardItemQuery,
    ) -> Result<Option<MergedSelection>> {
        let core = self.clone();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            query.ocr_enabled = core.ocr_enabled();
            let merged = merge_selection(&core.0, &pool, ids, &query).await?;
            Ok(merged.map(|(_, merged)| merged))
        })
        .await
    }

    /// 多选文本合并成一段供编辑：按列表顺序，`reverse` 时倒过来，每条之间换一行。
    /// 图片、文件忽略不计，一并返回被忽略的条数；文本不足两条时报用户可读的错误。
    /// `query` 必须与列表一致。
    pub async fn merge_selected_text(
        &self,
        ids: Vec<String>,
        mut query: ClipboardItemQuery,
        reverse: bool,
    ) -> Result<(String, usize)> {
        let core = self.clone();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            query.ocr_enabled = core.ocr_enabled();
            let ids: HashSet<_> = ids.into_iter().collect();
            let mut texts = Vec::new();
            let mut ignored = 0;
            for item_ref in list_item_refs(&pool, &query).await? {
                if !ids.contains(&item_ref.id) {
                    continue;
                }
                let item = find_required(&pool, &item_ref.id).await?;
                if item.kind == ClipboardKind::Text {
                    texts.push(clipboard::fragment_source(&item).to_owned());
                } else {
                    ignored += 1;
                }
            }
            if texts.len() < 2 {
                return Err(AppError::Clipboard(
                    label(core.language(), Key::MergeEditTextOnly).to_owned(),
                ));
            }
            if reverse {
                texts.reverse();
            }

            Ok((texts.join("\n"), ignored))
        })
        .await
    }
    /// 把一段文本作为新记录入库（合并编辑保存）：按采集设置建记录，与已有记录内容相同时复用那一条。
    /// 返回记录 id；空白内容、按设置不收录时报用户可读的错误。
    pub async fn create_text_item(&self, content: String) -> Result<String> {
        if content.trim().is_empty() {
            return Err(AppError::Clipboard("Content cannot be empty".to_owned()));
        }

        let payload = ClipboardPayload::Text(clipboard::TextPayload {
            text: content,
            html: None,
            rtf: None,
        });
        let Some(item) = self.build_item(&payload)? else {
            return Err(AppError::Clipboard(
                label(self.language(), Key::ContentNotCaptured).to_owned(),
            ));
        };

        Ok(self.store_item(item, None).await?.id)
    }
    /// 把多选合并后一次写回：文本写成一段纯文本，图片 / 文件写成一份文件列表，逐条记录复用。
    /// 全文件选区在 `plain` 时写成换行分隔的路径文本，`pasting`（写回后要粘贴）时还按「粘贴文件为路径」设置；
    /// 两者都不改变图片的写回方式。
    /// 不足两条时不写剪贴板，返回 `None`，调用方继续原来的单条操作。`query` 必须与列表一致。
    pub async fn copy_selection(
        &self,
        ids: Vec<String>,
        mut query: ClipboardItemQuery,
        plain: bool,
        pasting: bool,
    ) -> Result<Option<CopyOutcome>> {
        let core = self.clone();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            query.ocr_enabled = core.ocr_enabled();
            let Some((items, merged)) = merge_selection(&core.0, &pool, ids, &query).await? else {
                return Ok(None);
            };
            let content = core.settings().clipboard.content;

            match merged {
                MergedSelection::Text(text) => write_fragment(&core.0, &text)?,
                MergedSelection::Files(paths) => {
                    let text = paths.join("\n");
                    if items.iter().all(|item| item.kind == ClipboardKind::Files)
                        && (plain || pasting && pastes_files_as_path(&content, &text))
                    {
                        write_fragment(&core.0, &text)?;
                    } else {
                        write_file_list(&core.0, paths)?;
                    }
                }
            }
            for item in items {
                mark_item_reused_if_enabled(&core.0, &pool, &item.id, item.kind).await?;
            }
            Ok(Some(CopyOutcome {
                hide_window: content.copy_then_hide_window,
            }))
        })
        .await
    }

    /// 把记录写回剪贴板（不粘贴）。`plain = true` 强制纯文本；否则文本记录按「复制时去除格式」设置。
    pub async fn copy_item(&self, id: &str, plain: bool) -> Result<CopyOutcome> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let item = find_required(&pool, &id).await?;
            let content = core.0.settings.snapshot().clipboard.content;
            let write_plain = should_write_plain_for_copy(plain, item.kind, content.copy_plain);

            write_item(&core.0, item.clone(), write_plain).await?;
            mark_item_reused_if_enabled(&core.0, &pool, &id, item.kind).await?;
            Ok(CopyOutcome {
                hide_window: content.copy_then_hide_window,
            })
        })
        .await
    }

    /// 将图片识别结果按普通文本复制规则写回；识别写入本身不计复用，用户复制才计。
    pub async fn copy_image_text(&self, id: &str) -> Result<CopyOutcome> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let settings = core.settings().clipboard;
            if !core.ocr_enabled() {
                return Err(AppError::Clipboard(
                    "image text recognition is disabled".into(),
                ));
            }
            let pool = core.0.db.pool().await;
            let item = find_required(&pool, &id).await?;
            if item.kind != ClipboardKind::Image {
                return Err(AppError::Clipboard("not an image item".into()));
            }
            let text = core
                .image_text(&id)
                .await?
                .filter(|text| !text.is_empty())
                .ok_or_else(|| AppError::Clipboard("no recognized image text".into()))?;
            write_recognized_text(&core.0, &text)?;
            Ok(CopyOutcome {
                hide_window: settings.content.copy_then_hide_window,
            })
        })
        .await
    }

    /// 粘贴的 core 部分：按「粘贴时去除格式」「粘贴文件为路径」设置写回剪贴板并记一次使用。
    /// 宿主随后隐藏窗口（固定时让出键盘焦点）、等窗口真正让出焦点，再注入粘贴按键。
    pub async fn prepare_paste(&self, id: &str, plain: bool) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let item = find_required(&pool, &id).await?;
            let content = core.0.settings.snapshot().clipboard.content;
            let write_plain = should_write_plain_for_paste(
                plain,
                item.kind,
                content.paste_plain,
                pastes_files_as_path(&content, &item.content),
            );

            write_item(&core.0, item.clone(), write_plain).await?;
            mark_item_reused_if_enabled(&core.0, &pool, &id, item.kind).await
        })
        .await
    }

    /// 把已存原图作为文件列表写回并记一次使用；宿主随后走普通粘贴的隐藏与按键注入流程。
    pub async fn prepare_paste_image_as_file(&self, id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let item = find_required(&pool, &id).await?;
            let path = original_image_path(&core.0, &item)?
                .to_string_lossy()
                .into_owned();

            write_file_list(&core.0, vec![path])?;
            mark_item_reused_if_enabled(&core.0, &pool, &id, item.kind).await
        })
        .await
    }

    /// 拆词面板的数据。非文本记录、按设置脱敏展示的敏感内容不拆，返回用户可读错误。
    pub async fn split_item(&self, id: &str) -> Result<WordSplit> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let item = find_required(&pool, &id).await?;
            let lang = core.0.language();

            if item.kind != ClipboardKind::Text {
                return Err(AppError::Clipboard(
                    label(lang, Key::SplitTextOnly).to_owned(),
                ));
            }
            let redact = core
                .0
                .settings
                .snapshot()
                .clipboard
                .sensitive
                .redact_secrets;
            if redact && item.is_sensitive {
                return Err(AppError::Clipboard(
                    label(lang, Key::SplitSensitiveRedacted).to_owned(),
                ));
            }

            Ok(split_words(clipboard::fragment_source(&item)))
        })
        .await
    }

    /// 把选中的片段（快捷信息 / 拆词选区）写回剪贴板（不粘贴）。
    pub async fn copy_fragment(
        &self,
        id: &str,
        fragment: ClipboardFragment,
    ) -> Result<CopyOutcome> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let (kind, text) = load_fragment_text(&core.0, &pool, &id, &fragment).await?;

            if kind == ClipboardKind::Image {
                write_recognized_text(&core.0, &text)?;
            } else {
                write_fragment(&core.0, &text)?;
                mark_item_reused_if_enabled(&core.0, &pool, &id, kind).await?;
            }
            Ok(CopyOutcome {
                hide_window: core
                    .0
                    .settings
                    .snapshot()
                    .clipboard
                    .content
                    .copy_then_hide_window,
            })
        })
        .await
    }

    /// 粘贴片段的 core 部分，宿主随后的步骤同 [`Core::prepare_paste`]。
    pub async fn prepare_paste_fragment(
        &self,
        id: &str,
        fragment: ClipboardFragment,
    ) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let (kind, text) = load_fragment_text(&core.0, &pool, &id, &fragment).await?;

            write_fragment(&core.0, &text)?;
            mark_item_reused_if_enabled(&core.0, &pool, &id, kind).await
        })
        .await
    }

    /// 快速粘贴的 core 部分：取「全部」视图里第 `offset` 条（从 0 起，置顶在前，其余按列表排序设置），
    /// 按默认粘贴规则写回并记一次使用。历史不足或上一次快速粘贴还没结束时返回 `None`。
    ///
    /// 宿主拿到凭据后：等用户松开修饰键（超时就放弃，把内容留在剪贴板上）→ 剪贴板窗口可见时
    /// 先隐藏（固定时让出键盘焦点）并等一拍 → 注入粘贴按键 → 丢弃凭据。
    pub async fn prepare_quick_paste(&self, offset: i64) -> Result<Option<QuickPasteTicket>> {
        let Some(guard) = QuickPasteGuard::acquire(&self.0) else {
            return Ok(None);
        };

        let core = self.clone();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let content = core.0.settings.snapshot().clipboard.content;
            let favorite = content.hide_favorites_in_all.then_some(false);
            let Some(id) = find_item_id_at(&pool, content.sort, offset, favorite).await? else {
                return Ok(None);
            };
            let Some(item) = find_item_by_id(&pool, &id).await? else {
                return Ok(None);
            };
            let write_plain = should_write_plain_for_paste(
                false,
                item.kind,
                content.paste_plain,
                pastes_files_as_path(&content, &item.content),
            );

            write_item(&core.0, item.clone(), write_plain).await?;
            mark_item_reused_if_enabled(&core.0, &pool, &id, item.kind).await?;
            Ok(Some(guard.into_ticket(&item)))
        })
        .await
    }

    /// 不开窗口，把剪贴板换成「全部」视图里相隔 `step` 条的记录（负数往更新的方向），到头就停住。
    /// 从剪贴板上现在这条数起；不知道是哪条时从最新的一条（置顶之后的第一条）数起。
    /// 只是挑选，不算一次使用：列表顺序和使用次数都不变。历史为空时返回 `None`。
    pub async fn switch_clipboard(&self, step: i64, rows: i64) -> Result<Option<SwitchOutcome>> {
        let core = self.clone();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let content = core.0.settings.snapshot().clipboard.content;
            let query = ClipboardItemQuery {
                group: Some(ClipboardGroupFilter::All),
                favorite: content.hide_favorites_in_all.then_some(false),
                sort: content.sort,
                ..ClipboardItemQuery::default()
            };
            let refs = list_item_refs(&pool, &query).await?;
            let current = core.0.current_item();
            let from = refs
                .iter()
                .position(|item| Some(&item.id) == current.as_ref())
                .or_else(|| refs.iter().position(|item| !item.is_pinned))
                .unwrap_or(0) as i64;
            let total = refs.len() as i64;
            let target = from.saturating_add(step).clamp(0, (total - 1).max(0));
            let Some(chosen) = refs.get(target as usize) else {
                return Ok(None);
            };

            let item = find_required(&pool, &chosen.id).await?;
            let plain = should_write_plain_for_copy(false, item.kind, content.copy_plain);
            write_item(&core.0, item, plain).await?;

            let offset = (target - rows / 2).clamp(0, (total - rows).max(0));
            let mut page = core
                .list_items(ClipboardItemQuery {
                    limit: rows,
                    offset,
                    ..query
                })
                .await?;
            // 没开过窗口就还没有缩略图，几张图片只看尺寸分不出来。
            for view in &mut page.list {
                if view.item.kind == ClipboardKind::Image && view.image_thumbnail_path.is_none() {
                    view.image_thumbnail_path = core
                        .ensure_thumbnail(&view.item.content)
                        .await
                        .ok()
                        .map(|path| path.to_string_lossy().into_owned());
                }
            }
            Ok(Some(SwitchOutcome {
                rows: page.list,
                selected: (target - offset) as usize,
            }))
        })
        .await
    }

    /// 读取当前系统剪贴板并准备一次纯文本粘贴，不访问历史数据库。
    /// 当前剪贴板的可粘贴内容统一写成单一纯文本，再交给粘贴注入。
    pub async fn prepare_plain_paste_from_clipboard(&self) -> Result<Option<QuickPasteTicket>> {
        let Some(guard) = QuickPasteGuard::acquire(&self.0) else {
            return Ok(None);
        };

        let core = self.clone();
        self.hop(async move {
            let payload = {
                let backend = core.0.clipboard()?;
                ClipboardReader::with_backend(&*backend).read_current()?
            };
            let Some(payload) = payload else {
                return Ok(None);
            };
            let Some(text) = plain_paste_decision(&payload) else {
                return Ok(None);
            };
            write_fragment(&core.0, &text)?;
            let kind = match payload {
                ClipboardPayload::Files(_) => ClipboardKind::Files,
                _ => ClipboardKind::Text,
            };
            Ok(Some(guard.into_plain_ticket(kind)))
        })
        .await
    }

    /// 手动读取当前剪贴板并入库（「重新读取」）。与监听走同一条入库路径；
    /// 不按忽略列表过滤，也不做回环抑制判断（与 1.x 相同）。剪贴板为空或按设置不收录时返回 `None`。
    pub async fn read_clipboard_now(&self) -> Result<Option<CapturedItem>> {
        let core = self.clone();
        self.hop(async move {
            let _publication = core.0.cleanup.image_publication().await;
            let source = core.0.platform().frontmost_app();
            let settings = core.0.settings.snapshot();
            let (item, formats) = {
                let backend = core.0.clipboard()?;
                let reader = ClipboardReader::with_backend(&*backend);
                match reader.read_with_capture(&settings.clipboard.capture)? {
                    Some(payload) => {
                        let formats = reader.read_private_formats(
                            &payload,
                            &settings.clipboard.capture,
                            None,
                        );
                        let item = build_item_with_settings(
                            &core.0.images,
                            &clipboard::merge_lines_for_app(
                                payload,
                                &settings.clipboard.capture.merge_lines_app_ids,
                                source.as_ref().map(|src| src.id.as_str()),
                            ),
                            &settings.clipboard.capture,
                            &settings.clipboard.sensitive,
                            settings.clipboard.content.copy_plain,
                            settings.clipboard.compiled_rules(),
                        )?;
                        (item, formats)
                    }
                    None => (None, Vec::new()),
                }
            };
            let Some(mut item) = item else {
                return Ok(None);
            };
            clipboard::watcher::store_formats(&core.0, &item, &formats);
            item.group_id = source.as_ref().and_then(|src| {
                clipboard::persist::auto_group(&settings.clipboard.auto_group_rules, &src.id)
            });

            let source_app =
                source.map(|src| materialize_source(&core.0.app_icons, Some(&core.0.apps), src));
            if let Some(src) = &source_app {
                item.source_app_id = Some(src.id.clone());
            }

            let result =
                clipboard::persist::persist_and_notify(&core.0, &item, source_app.as_ref()).await?;
            Ok(Some(CapturedItem {
                id: result.id,
                item,
                deduplicated: result.deduplicated,
            }))
        })
        .await
    }

    /// 翻转收藏，返回新状态。不发事件，界面自己更新。
    pub async fn toggle_favorite(&self, id: &str) -> Result<bool> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let favorite = toggle_item_favorite(&pool, &id).await?;
            if favorite {
                crate::sync::on_selected(&core.0, &pool, &id).await;
            }
            remote::meta_changed(&core.0, &pool, &id, MetaChange::Favorite(favorite)).await;
            Ok(favorite)
        })
        .await
    }

    /// 翻转置顶，返回新状态。不刷新 `updated_at`，不污染最近使用排序。
    pub async fn toggle_pinned(&self, id: &str) -> Result<bool> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let pinned = toggle_item_pinned(&pool, &id).await?;
            remote::meta_changed(&core.0, &pool, &id, MetaChange::Pinned(pinned)).await;
            Ok(pinned)
        })
        .await
    }

    /// 把记录放到置顶或收藏分区中锚点记录的前面 / 后面，并通知所有列表刷新。
    pub async fn reorder_item(
        &self,
        section: ReorderSection,
        id: &str,
        anchor: ReorderAnchor,
    ) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            reorder_item(&core.0.db.pool().await, section, &id, anchor).await?;
            core.0.events.emit(CoreEvent::ClipboardReloaded);
            Ok(())
        })
        .await
    }

    /// 写入备注：去前后空白，空串清空。写入非空备注且开了「备注自动收藏」时顺带收藏。
    pub async fn update_note(&self, id: &str, note: Option<String>) -> Result<UpdateNoteResult> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let normalized = normalize_note(note.as_deref());
            update_item_note(&pool, &id, normalized).await?;
            let mut auto_favorited = false;
            if normalized.is_some() && core.0.settings.snapshot().clipboard.content.auto_favorite {
                mark_item_favorite(&pool, &id).await?;
                crate::sync::on_selected(&core.0, &pool, &id).await;
                remote::meta_changed(&core.0, &pool, &id, MetaChange::Favorite(true)).await;
                auto_favorited = true;
            }
            let change = MetaChange::Note(normalized.map(str::to_owned));
            remote::meta_changed(&core.0, &pool, &id, change).await;
            Ok(UpdateNoteResult {
                note: normalized.map(str::to_owned),
                auto_favorited,
            })
        })
        .await
    }

    /// 编辑文本记录：保留首次原文，按采集规则重建内容字段，不发布同步或复用事件。
    pub async fn update_text_content(&self, id: &str, content: String) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let mut item = find_required(&pool, &id).await?;
            if item.kind != ClipboardKind::Text {
                return Err(AppError::Clipboard(
                    "Only text records can be edited".to_owned(),
                ));
            }
            if content.trim().is_empty() {
                return Err(AppError::Clipboard("Content cannot be empty".to_owned()));
            }
            let current = if matches!(
                item.sub_kind,
                Some(
                    crate::db::models::ClipboardSubKind::Html
                        | crate::db::models::ClipboardSubKind::Rtf
                )
            ) {
                item.search_text.as_deref().unwrap_or(&item.content)
            } else {
                &item.content
            };
            if content == current {
                return Ok(());
            }

            clipboard::rewrite_text_content(&mut item, &content);
            update_item_text_content(&pool, &item).await
        })
        .await
    }

    /// 恢复首次编辑前的原文并清除快照；保留元数据，不发事件，界面自行刷新记录。
    pub async fn restore_original_content(&self, id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move { restore_item_original_content(&core.0.db.pool().await, &id).await })
            .await
    }

    /// 把记录移到自定义分组；分组不存在时报错。
    pub async fn set_item_group(&self, id: &str, group_id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        let group_id = group_id.to_owned();
        self.hop(async move {
            let pool = core.0.db.pool().await;
            let exists = crate::db::groups::list_groups(&pool)
                .await?
                .iter()
                .any(|group| group.id == group_id);
            if !exists {
                return Err(AppError::Clipboard("分组不存在".to_owned()));
            }

            update_item_group(&pool, &id, Some(&group_id)).await?;
            crate::sync::on_selected(&core.0, &pool, &id).await;
            Ok(())
        })
        .await
    }

    /// 把记录移出自定义分组（回到未分组）。不发事件。
    pub async fn clear_item_group(&self, id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move { update_item_group(&core.0.db.pool().await, &id, None).await })
            .await
    }

    /// 删除一条记录；图片记录连带删除原图与缩略图（删文件失败只记日志）。不发事件。
    /// 同步全部历史时，这次删除也同步给远程同步组。
    pub async fn delete_item(&self, id: &str) -> Result<()> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let item_key = if remote::tracks_meta(&core.0) {
                let remote = core.settings().sync.remote;
                crate::db::remote::shareable_key(&core.0.db.pool().await, &id, &remote).await?
            } else {
                None
            };
            delete_one(&core.0, &id).await?;
            remote::item_deleted(&core.0, item_key).await;
            Ok(())
        })
        .await
    }

    /// 批量删除多选的记录，连带删除图片文件，返回实际删除条数。不发事件；
    /// 删除时按传入的有效策略检查数据库中的最新收藏 / 置顶标记。
    pub async fn delete_items(
        &self,
        ids: Vec<String>,
        delete_favorites: bool,
        delete_pinned: bool,
    ) -> Result<u64> {
        let core = self.clone();
        self.hop(async move {
            let _ocr = core.0.ocr.suspend().await;
            let _exclusive = core.0.cleanup.exclusive().await;
            let pool = core.0.db.pool().await;
            let outcome = delete_items(&pool, &ids, delete_favorites, delete_pinned).await?;

            for file_name in &outcome.image_files {
                if let Err(err) = core.0.images.remove(file_name) {
                    log::warn!("remove deleted image {file_name} failed: {err}");
                }
            }
            Ok(outcome.removed)
        })
        .await
    }

    /// 清空历史（可选连收藏、置顶一起），删除图片文件，发 [`CoreEvent::ClipboardCleaned`]。
    pub async fn clear_items(&self, delete_favorites: bool, delete_pinned: bool) -> Result<u64> {
        let core = self.clone();
        self.hop(async move {
            let _ocr = core.0.ocr.suspend().await;
            let _exclusive = core.0.cleanup.exclusive().await;
            let pool = core.0.db.pool().await;
            let outcome = clear_items(&pool, delete_favorites, delete_pinned).await?;

            for file_name in &outcome.image_files {
                if let Err(err) = core.0.images.remove(file_name) {
                    log::warn!("remove cleared image {file_name} failed: {err}");
                }
            }
            core.0.events.emit(CoreEvent::ClipboardCleaned {
                removed: outcome.removed,
            });
            Ok(outcome.removed)
        })
        .await
    }

    /// 清理某个内容类别或来源应用下的记录（收藏与置顶保留），返回删除条数；
    /// 删到记录时连带删除图片文件并发 [`CoreEvent::ClipboardCleaned`]。
    pub async fn clear_items_in_scope(&self, scope: ClearScope) -> Result<u64> {
        let core = self.clone();
        self.hop(async move {
            let _ocr = core.0.ocr.suspend().await;
            let _exclusive = core.0.cleanup.exclusive().await;
            let pool = core.0.db.pool().await;
            let outcome = clear_scope(&pool, &scope).await?;
            clipboard::cleanup::apply_outcome(&core.0, &outcome, "scoped").await;
            Ok(outcome.removed)
        })
        .await
    }

    /// 全选 / 区间选择用：按列表同款过滤与排序返回全部匹配记录的 id 与收藏 / 置顶标记。
    pub async fn list_item_refs(&self, query: ClipboardItemQuery) -> Result<Vec<ClipboardItemRef>> {
        let core = self.clone();
        self.hop(async move {
            let mut query = query;
            query.ocr_enabled = core.ocr_enabled();
            list_item_refs(&core.0.db.pool().await, &query).await
        })
        .await
    }

    /// 「打开链接」/「发送邮件」的目标；内容为空时返回 `None`。宿主用系统默认浏览器 / 邮件客户端打开。
    pub async fn link_target(&self, id: &str, mailto: bool) -> Result<Option<String>> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let item = find_required(&core.0.db.pool().await, &id).await?;
            Ok(link_target(&item, mailto))
        })
        .await
    }

    /// 「在文件管理器中显示」的目标路径：图片记录是落盘的原图；内容为空时返回 `None`。
    pub async fn reveal_target(&self, id: &str) -> Result<Option<String>> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let item = find_required(&core.0.db.pool().await, &id).await?;
            if item.kind == ClipboardKind::Image {
                let path = original_image_path(&core.0, &item)?;
                return Ok(Some(path.to_string_lossy().into_owned()));
            }
            Ok(reveal_target(&item))
        })
        .await
    }

    /// 图片另存：校验记录是图片且原图还在，返回原图路径与默认文件名（本机时区的复制时间）。
    pub async fn prepare_image_save(&self, id: &str) -> Result<ImageSave> {
        let core = self.clone();
        let id = id.to_owned();
        self.hop(async move {
            let item = find_required(&core.0.db.pool().await, &id).await?;
            let source = original_image_path(&core.0, &item)?;
            let default_file_name = match (item.kind, source.file_name()) {
                (ClipboardKind::Files, Some(name)) => name.to_string_lossy().into_owned(),
                _ => default_saved_image_file_name(&item.created_at, &Local),
            };
            Ok(ImageSave {
                source,
                default_file_name,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;
    use crate::presenter::tests::{image_item, text_item};

    #[test]
    fn copy_plain_default_only_affects_text_items() {
        assert!(should_write_plain_for_copy(
            false,
            ClipboardKind::Text,
            true
        ));
        assert!(!should_write_plain_for_copy(
            false,
            ClipboardKind::Files,
            true
        ));
        assert!(!should_write_plain_for_copy(
            false,
            ClipboardKind::Image,
            true
        ));
        assert!(!should_write_plain_for_copy(
            false,
            ClipboardKind::Text,
            false
        ));
    }

    #[test]
    fn force_plain_copy_overrides_item_kind() {
        assert!(should_write_plain_for_copy(
            true,
            ClipboardKind::Files,
            false
        ));
        assert!(should_write_plain_for_copy(
            true,
            ClipboardKind::Image,
            false
        ));
    }

    #[test]
    fn paste_plain_defaults_follow_item_kind() {
        assert!(should_write_plain_for_paste(
            false,
            ClipboardKind::Text,
            true,
            false,
        ));
        assert!(should_write_plain_for_paste(
            false,
            ClipboardKind::Files,
            false,
            true,
        ));
        assert!(!should_write_plain_for_paste(
            false,
            ClipboardKind::Files,
            true,
            false,
        ));
        assert!(!should_write_plain_for_paste(
            false,
            ClipboardKind::Image,
            true,
            true,
        ));
    }

    #[test]
    fn force_plain_paste_overrides_item_kind() {
        assert!(should_write_plain_for_paste(
            true,
            ClipboardKind::Image,
            false,
            false,
        ));
    }

    // 快速粘贴与窗口内默认粘贴一致：文本按「粘贴时去除格式」、文件按「粘贴为路径」决定是否写纯文本。
    #[test]
    fn plain_paste_follows_default_paste_settings() {
        let mut content = crate::settings::Content::default();
        let writes_plain = |content: &crate::settings::Content, kind| {
            should_write_plain_for_paste(
                false,
                kind,
                content.paste_plain,
                content.paste_files_as_path,
            )
        };
        assert!(!writes_plain(&content, ClipboardKind::Text));
        assert!(!writes_plain(&content, ClipboardKind::Files));

        content.paste_plain = true;
        assert!(writes_plain(&content, ClipboardKind::Text));
        assert!(!writes_plain(&content, ClipboardKind::Image));

        content.paste_files_as_path = true;
        assert!(writes_plain(&content, ClipboardKind::Files));
    }

    #[test]
    fn plain_paste_decision_covers_text_rich_text_files_and_empty_payloads() {
        use crate::clipboard::{ImagePayload, TextPayload};

        let plain = ClipboardPayload::Text(TextPayload {
            text: "hello".to_owned(),
            html: None,
            rtf: None,
        });
        assert_eq!(plain_paste_decision(&plain), Some("hello".to_owned()));

        let excel = ClipboardPayload::Text(TextPayload {
            text: "a\tb\r\n".to_owned(),
            html: None,
            rtf: None,
        });
        assert_eq!(plain_paste_decision(&excel), Some("a\tb".to_owned()));

        for rich in [Some("<b>hello</b>".to_owned()), None] {
            let payload = ClipboardPayload::Text(TextPayload {
                text: "hello".to_owned(),
                html: rich,
                rtf: Some(r"{\rtf1 hello}".to_owned()),
            });
            assert_eq!(plain_paste_decision(&payload), Some("hello".to_owned()));
        }

        let files = ClipboardPayload::Files(vec!["C:/a.txt".to_owned(), "C:/b.txt".to_owned()]);
        assert_eq!(
            plain_paste_decision(&files),
            Some("C:/a.txt\nC:/b.txt".to_owned())
        );
        assert_eq!(
            plain_paste_decision(&ClipboardPayload::Text(TextPayload {
                text: String::new(),
                html: Some("<b>".to_owned()),
                rtf: None,
            })),
            None
        );
        assert_eq!(
            plain_paste_decision(&ClipboardPayload::Image(ImagePayload {
                bytes: vec![1],
                width: 1,
                height: 1,
            })),
            None
        );
    }

    #[test]
    fn link_targets_are_normalized() {
        let mut item = text_item(None, false);

        item.content = "  www.example.com ".to_owned();
        assert_eq!(
            link_target(&item, false).as_deref(),
            Some("https://www.example.com")
        );
        item.content = "user@example.com".to_owned();
        assert_eq!(
            link_target(&item, true).as_deref(),
            Some("mailto:user@example.com")
        );
        item.content = "https://a.b/c".to_owned();
        assert_eq!(link_target(&item, false).as_deref(), Some("https://a.b/c"));
        item.content = "   ".to_owned();
        assert_eq!(link_target(&item, false), None);
    }

    #[test]
    fn rich_text_link_targets_never_use_the_source() {
        for sub_kind in [ClipboardSubKind::Html, ClipboardSubKind::Rtf] {
            let mut item = text_item(Some(sub_kind), false);
            item.search_text = Some("  https://example.com  ".to_owned());
            assert_eq!(
                link_target(&item, false).as_deref(),
                Some("https://example.com")
            );
            item.search_text = Some(" www.example.com ".to_owned());
            assert_eq!(
                link_target(&item, false).as_deref(),
                Some("https://www.example.com")
            );
            item.search_text = Some(" user@example.com ".to_owned());
            assert_eq!(
                link_target(&item, true).as_deref(),
                Some("mailto:user@example.com")
            );
            item.search_text = None;
            assert_eq!(link_target(&item, false), None);
        }
    }

    #[test]
    fn reveal_targets_use_the_first_file_or_the_trimmed_path() {
        let mut files = image_item();
        files.kind = ClipboardKind::Files;
        files.content = "\nC:/a.txt\nC:/b.txt".to_owned();
        assert_eq!(reveal_target(&files).as_deref(), Some("C:/a.txt"));

        let mut path = text_item(None, false);
        path.content = " C:/Users/demo ".to_owned();
        assert_eq!(reveal_target(&path).as_deref(), Some("C:/Users/demo"));

        path.content = String::new();
        assert_eq!(reveal_target(&path), None);
    }

    #[test]
    fn saved_image_names_use_the_local_copy_time() {
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        let created_at = DateTime::parse_from_rfc3339("2026-10-01T16:05:09Z")
            .unwrap()
            .with_timezone(&Utc);

        assert_eq!(
            default_saved_image_file_name(&created_at, &tz),
            "KwikPaste-image-20261002-000509.png"
        );
    }

    #[test]
    fn notes_are_trimmed_and_blank_notes_clear() {
        assert_eq!(normalize_note(Some("  备注 ")), Some("备注"));
        assert_eq!(normalize_note(Some(" \n ")), None);
        assert_eq!(normalize_note(None), None);
    }
}
