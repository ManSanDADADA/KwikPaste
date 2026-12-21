//! 局域网同步的本机采集序号（迁移 0006）：本机复制的记录按复制先后编号，对端按「上次收到的最大序号」补齐。
//!
//! 序号来自单行计数器 `sync_counter`，只增不减；删掉最新的记录后序号也不会重新发出去。
//! 只有本机采集（监听、手动读取、宿主入库）会拿到序号；同步收到的、备份导入的记录 `sync_seq` 为空，
//! 永远不会被当成本机复制的内容补齐给别的设备。

use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::error::Result;

/// 分配序号的同时读取数据库最终保留的标记，不为去重后的长文本再查询一次正文。
#[derive(sqlx::FromRow)]
pub(crate) struct CaptureState {
    pub sync_seq: i64,
    pub is_sensitive: bool,
    pub is_favorite: bool,
    pub group_id: Option<String>,
    pub sync_key: Option<String>,
}

pub async fn assign_sync_seq(pool: &SqlitePool, item_id: &str) -> Result<Option<i64>> {
    Ok(assign_capture(pool, item_id).await?.map(|row| row.sync_seq))
}

/// 给本机采集或主动分享的记录重新编号。记录不存在时回滚计数器。
pub(crate) async fn assign_capture(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Option<CaptureState>> {
    let mut tx = pool
        .begin()
        .await
        .context("failed to begin sync sequence update")?;
    let seq: i64 = sqlx::query_scalar(
        "UPDATE sync_counter SET value = value + 1, updated_at = ? WHERE id = 1 RETURNING value",
    )
    .bind(Utc::now())
    .fetch_one(&mut *tx)
    .await
    .context("failed to advance the sync counter")?;
    let updated = sqlx::query_as::<_, CaptureState>(
        "UPDATE clipboard_items SET sync_seq = ? WHERE id = ? \
         RETURNING sync_seq, is_sensitive, is_favorite, group_id, sync_key",
    )
    .bind(seq)
    .bind(item_id)
    .fetch_optional(&mut *tx)
    .await
    .context("failed to assign the sync sequence")?;
    if updated.is_none() {
        tx.rollback()
            .await
            .context("failed to roll back sync sequence update")?;
        return Ok(None);
    }
    tx.commit()
        .await
        .context("failed to commit sync sequence update")?;
    Ok(updated)
}

/// 序号的代次：计数器那一行的创建时间。数据库重建（重装、清空数据）后会变，对端据此知道
/// 以前的水位线作废；覆盖导入备份时也会变，对端多补一次，靠内容指纹去重。
pub async fn sync_epoch(pool: &SqlitePool) -> Result<String> {
    Ok(
        sqlx::query_scalar("SELECT created_at FROM sync_counter WHERE id = 1")
            .fetch_one(pool)
            .await
            .context("failed to read the sync epoch")?,
    )
}

/// 计数器当前值：已经发出去的最大序号。
pub async fn sync_counter(pool: &SqlitePool) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT value FROM sync_counter WHERE id = 1")
            .fetch_one(pool)
            .await
            .context("failed to read the sync counter")?,
    )
}

/// 普通模式只回看最近用过的记录。筛选模式按分享序号取最近的收藏、分组记录，
/// 不能用原复制时间过滤今天才归组的旧记录。两种模式都排除敏感内容和文件。
/// 宏形式便于 `concat!` 拼出静态 SQL。
macro_rules! catch_up_filter {
    () => {
        "sync_seq > ? AND CASE WHEN ? THEN (is_favorite = 1 OR group_id IS NOT NULL) \
         ELSE COALESCE(last_used_at, updated_at) >= ? END \
         AND is_sensitive = 0 AND kind <> 'files'"
    };
}

/// 一页补齐：序号大于 `after` 的候选记录，按序号从小到大，最多 `page` 条；
/// 总量只取最新的 `total` 条（更早的跳过）。返回 `(id, 序号)` 与后面是否还有。
pub async fn catch_up_page(
    pool: &SqlitePool,
    after: i64,
    cutoff: DateTime<Utc>,
    total: i64,
    page: i64,
    only_favorites_or_grouped: bool,
) -> Result<(Vec<(String, i64)>, bool)> {
    let floor: Option<i64> = sqlx::query_scalar(concat!(
        "SELECT sync_seq FROM clipboard_items WHERE ",
        catch_up_filter!(),
        " ORDER BY sync_seq DESC LIMIT 1 OFFSET ?"
    ))
    .bind(after)
    .bind(only_favorites_or_grouped)
    .bind(cutoff)
    .bind((total - 1).max(0))
    .fetch_optional(pool)
    .await
    .context("failed to bound the catch-up window")?;
    let start = floor.map_or(after, |floor| after.max(floor - 1));

    let mut rows: Vec<(String, i64)> = sqlx::query_as(concat!(
        "SELECT id, sync_seq FROM clipboard_items WHERE ",
        catch_up_filter!(),
        " ORDER BY sync_seq ASC LIMIT ?"
    ))
    .bind(start)
    .bind(only_favorites_or_grouped)
    .bind(cutoff)
    .bind(page + 1)
    .fetch_all(pool)
    .await
    .context("failed to read the catch-up page")?;
    let more = rows.len() as i64 > page;
    rows.truncate(page.max(0) as usize);
    Ok((rows, more))
}

/// 覆盖导入备份后调用：导入进来的记录都不是本机采集的，清掉它们的序号；计数器不回退，
/// 已配对设备记着的水位线仍然有效。备份里的远程同步状态属于备份时的那台设备和那个组，一并清空
/// （远程同步的游标由 [`crate::sync`] 归零）。
pub async fn reset_after_import(pool: &SqlitePool, counter_at_least: i64) -> Result<()> {
    let mut tx = pool
        .begin()
        .await
        .context("failed to begin sync state reset")?;
    sqlx::query("UPDATE clipboard_items SET sync_seq = NULL WHERE sync_seq IS NOT NULL")
        .execute(&mut *tx)
        .await
        .context("failed to clear imported sync sequences")?;
    sqlx::query("DELETE FROM remote_sync_state")
        .execute(&mut *tx)
        .await
        .context("failed to clear imported remote sync state")?;
    sqlx::query("UPDATE sync_counter SET value = MAX(value, ?), updated_at = ? WHERE id = 1")
        .bind(counter_at_least)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("failed to keep the sync counter")?;
    tx.commit()
        .await
        .context("failed to commit sync state reset")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::db::items::{content_hash, insert_item};
    use crate::db::models::{ClipboardItem, ClipboardKind, Platform};
    use crate::db::test_support::memory_pool;

    fn item(id: &str, used: DateTime<Utc>) -> ClipboardItem {
        let content = format!("content {id}");
        ClipboardItem {
            id: id.to_owned(),
            kind: ClipboardKind::Text,
            sub_kind: None,
            group_id: None,
            source_app_id: None,
            content_hash: content_hash(ClipboardKind::Text, &content),
            content,
            search_text: None,
            summary: None,
            file_types: None,
            size: None,
            width: None,
            height: None,
            use_count: 1,
            is_favorite: false,
            is_pinned: false,
            is_sensitive: false,
            platform: Platform::Windows,
            note: None,
            created_at: used,
            updated_at: used,
            has_original: false,
            origin_device_id: None,
            sync_key: None,
            source_app_name: None,
            source_app_icon_file: None,
        }
    }

    #[tokio::test]
    async fn sequences_only_grow_even_after_the_newest_record_is_deleted() {
        let pool = memory_pool().await;
        let now = Utc::now();
        insert_item(&pool, &item("a", now)).await.unwrap();
        insert_item(&pool, &item("b", now)).await.unwrap();

        assert_eq!(sync_counter(&pool).await.unwrap(), 0);
        let epoch = sync_epoch(&pool).await.unwrap();
        assert!(!epoch.is_empty());
        assert_eq!(assign_sync_seq(&pool, "a").await.unwrap(), Some(1));
        assert_eq!(assign_sync_seq(&pool, "b").await.unwrap(), Some(2));
        sqlx::query("DELETE FROM clipboard_items WHERE id = 'b'")
            .execute(&pool)
            .await
            .unwrap();
        insert_item(&pool, &item("c", now)).await.unwrap();
        assert_eq!(assign_sync_seq(&pool, "c").await.unwrap(), Some(3));
        // 复制已有内容时重新编号。
        assert_eq!(assign_sync_seq(&pool, "a").await.unwrap(), Some(4));
        assert_eq!(assign_sync_seq(&pool, "missing").await.unwrap(), None);
        assert_eq!(sync_counter(&pool).await.unwrap(), 4);
        assert_eq!(sync_epoch(&pool).await.unwrap(), epoch);
    }

    #[tokio::test]
    async fn catch_up_pages_respect_the_window_and_the_total() {
        let pool = memory_pool().await;
        let now = Utc::now();
        insert_item(&pool, &item("old", now - Duration::days(10)))
            .await
            .unwrap();
        assign_sync_seq(&pool, "old").await.unwrap();
        for index in 0..7 {
            let id = format!("n{index}");
            insert_item(&pool, &item(&id, now)).await.unwrap();
            assign_sync_seq(&pool, &id).await.unwrap();
        }
        // 没有序号的（同步收到的、导入的）永远不补齐；敏感内容有序号也不补齐。
        insert_item(&pool, &item("received", now)).await.unwrap();
        let mut sensitive = item("sensitive", now);
        sensitive.is_sensitive = true;
        insert_item(&pool, &sensitive).await.unwrap();
        assign_sync_seq(&pool, "sensitive").await.unwrap();
        let cutoff = now - Duration::days(7);

        let (page, more) = catch_up_page(&pool, 0, cutoff, 500, 3, false)
            .await
            .unwrap();
        let ids: Vec<_> = page.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["n0", "n1", "n2"]);
        assert!(more);
        let (page, more) = catch_up_page(&pool, page[2].1, cutoff, 500, 3, false)
            .await
            .unwrap();
        assert_eq!(page.len(), 3);
        assert!(more);
        let (page, more) = catch_up_page(&pool, page[2].1, cutoff, 500, 3, false)
            .await
            .unwrap();
        assert_eq!(page.len(), 1);
        assert!(!more);

        // 总量只取最新的 4 条。
        let (page, _) = catch_up_page(&pool, 0, cutoff, 4, 10, false).await.unwrap();
        let ids: Vec<_> = page.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["n3", "n4", "n5", "n6"]);

        // 收藏不刷新最后使用时间。范围筛选也要在 500 条窗口截断之前生效。
        crate::db::items::set_item_favorite(&pool, "old", true)
            .await
            .unwrap();
        let (page, _) = catch_up_page(&pool, 0, cutoff, 1, 10, true).await.unwrap();
        assert_eq!(page, [("old".to_owned(), 1)]);
    }

    #[tokio::test]
    async fn import_reset_clears_sequences_but_keeps_the_counter() {
        let pool = memory_pool().await;
        let now = Utc::now();
        insert_item(&pool, &item("a", now)).await.unwrap();
        assign_sync_seq(&pool, "a").await.unwrap();

        reset_after_import(&pool, 10).await.unwrap();

        let seq: Option<i64> =
            sqlx::query_scalar("SELECT sync_seq FROM clipboard_items WHERE id = 'a'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(seq, None);
        assert_eq!(sync_counter(&pool).await.unwrap(), 10);
        reset_after_import(&pool, 3).await.unwrap();
        assert_eq!(sync_counter(&pool).await.unwrap(), 10);
    }
}
