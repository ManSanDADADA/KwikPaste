//! 采集到的记录去重入库并通知宿主。剪贴板监听、手动读取和局域网同步收到的记录都走这里，
//! 保证几条入口的入库语义与事件一致。

use std::path::Path;

use crate::db::apps::upsert_app;
use crate::db::items::{upsert_item, UpsertResult};
use crate::db::models::{ClipboardApp, ClipboardItem};
use crate::error::Result;
use crate::events::CoreEvent;
use crate::root::CoreInner;

/// 先写来源应用再去重入库，然后通知清理与宿主、推给在线的同步设备（官方微信输入法写入的除外），
/// 最后按设置播放复制提示音。
/// 本机复制（监听、手动读取）走这里；同步收到的记录走 [`store`]，不放提示音。
///
/// 应用 upsert 失败不阻断条目入库——清掉 `source_app_id` 后继续，避免单次系统调用抽风丢内容。
pub(crate) async fn persist_and_notify(
    core: &CoreInner,
    item: &ClipboardItem,
    source_app: Option<&ClipboardApp>,
) -> Result<UpsertResult> {
    let pool = core.db.pool().await;
    let mut item_to_write = item.clone();
    if let Some(src) = source_app {
        if let Err(err) = upsert_app(&pool, src).await {
            log::warn!("clipboard source app upsert failed ({}): {err}", src.id);
            item_to_write.source_app_id = None;
        }
    }

    if item_to_write.group_id.is_none() {
        if let Some(app_id) = item_to_write.source_app_id.as_deref() {
            item_to_write.group_id = core
                .settings
                .snapshot()
                .clipboard
                .auto_group_rules
                .iter()
                .find(|rule| rule.enabled && crate::app_ids::contains_app(&rule.app_ids, app_id))
                .map(|rule| rule.group_id.clone());
        }
    }

    let result = store(core, &item_to_write, true).await?;
    core.set_current_item(&result.id);
    // 官方微信输入法写进剪贴板的是设备组里别的设备发来的内容，和同步收到的记录一样不分序号、不转发：
    // 两台电脑都开着它和同步时会经两条路互相转发，图片每压缩一次指纹都变，回声过滤挡不住。
    let relayed = item
        .source_app_id
        .as_deref()
        .is_some_and(|id| crate::wetype::is_official_client_exe(Path::new(id)));
    if !relayed {
        // 本机复制的记录才有同步序号：对端补齐时按它取「上次之后本机复制过的」。
        match crate::db::sync::assign_capture(&core.db.pool().await, &result.id).await {
            Ok(Some(row)) => {
                // 同内容命中旧行时保留旧行的敏感标记、来源指纹和归组，时间仍取本次采集。
                item_to_write.id.clone_from(&result.id);
                item_to_write.is_sensitive |= row.is_sensitive;
                item_to_write.is_favorite = row.is_favorite;
                item_to_write.group_id = row.group_id;
                item_to_write.sync_key = row.sync_key;
                crate::sync::on_local_capture(core, &item_to_write, Some(row.sync_seq));
                crate::wetype::on_local_capture(core, &item_to_write, Some(row.sync_seq));
            }
            Ok(None) => {}
            Err(err) => log::warn!("sync skipped because capture state is unavailable: {err}"),
        }
    }
    let feedback = core.settings.snapshot().clipboard.feedback;
    if feedback.copy_sound {
        core.platform().play_copy_sound(
            feedback.copy_sound_tone,
            feedback.copy_sound_volume.min(100),
        );
    }
    Ok(result)
}

/// 去重入库并通知清理。远程补齐由事件流合并列表刷新，其他路径立即通知。
pub(crate) async fn store(
    core: &CoreInner,
    item: &ClipboardItem,
    notify: bool,
) -> Result<UpsertResult> {
    // 去重是「先查再插」：一次复制触发的多个剪贴板事件、同步收到的记录和本机复制撞上时，
    // 并发的两次入库可能都查不到而插出两行同样的内容，所以这一段串行执行。
    // 连接池在拿到锁之后再取：切换存储位置、覆盖导入换库期间持有这把锁，等它们换完拿到的是新库。
    let result = {
        let _serial = core.upsert_lock.lock().await;
        let pool = core.db.pool().await;
        upsert_item(&pool, item).await?
    };
    if !result.deduplicated {
        super::cleanup::notify_inserted(core);
        if item.kind == crate::db::models::ClipboardKind::Image
            && core.extensions.resolve("ocr").is_some()
        {
            core.ocr.nudge();
        }
    }
    // 重新复制历史里已有的内容也算新复制：还没有译文就照样自动翻。
    if item.kind == crate::db::models::ClipboardKind::Text {
        core.translate.on_inserted(item, &result.id).await;
    }

    if !notify {
        return Ok(result);
    }
    core.events.emit(CoreEvent::ClipboardUpserted {
        id: result.id.clone(),
        kind: item.kind,
        deduplicated: result.deduplicated,
        group_id: if result.deduplicated {
            None
        } else {
            item.group_id.clone()
        },
    });
    Ok(result)
}
