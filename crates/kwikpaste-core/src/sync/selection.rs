//! 随记录携带的收藏与分组信息。只传对应分组，不共享本机的自动归组规则、排序、显隐或 SVG。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::db::{groups, items, models::ClipboardItem};
use crate::error::Result;
use crate::events::CoreEvent;
use crate::root::CoreInner;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Selection {
    #[serde(default)]
    pub favorite: bool,
    pub group: Option<Group>,
}

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    pub updated_at: DateTime<Utc>,
}

/// 发送前只读分组名称和版本。分组已删除时，未收藏的记录不再符合条件。
pub(super) async fn describe(pool: &SqlitePool, item: &ClipboardItem) -> Result<Option<Selection>> {
    // 发送队列里的旧副本可能在等待图片处理期间被取消收藏、移组或删除。
    let Some(current) = items::find_item_for_list_by_id(pool, &item.id).await? else {
        return Ok(None);
    };
    if current.is_sensitive || current.content_hash != item.content_hash {
        return Ok(None);
    }
    let group = match &current.group_id {
        Some(id) => groups::sync_group(pool, id).await?,
        None => None,
    };
    Ok(
        (current.is_favorite || group.is_some()).then_some(Selection {
            favorite: current.is_favorite,
            group,
        }),
    )
}

/// 收到记录后归组，补齐命中已有内容时也生效。两条传输可能同时收到首条记录，串行匹配同名分组。
pub(super) async fn apply(core: &CoreInner, id: &str, selection: &Selection) -> Result<bool> {
    let _serial = core.upsert_lock.lock().await;
    let pool = core.db.pool().await;
    let Some(local) = items::find_item_for_list_by_id(&pool, id).await? else {
        return Ok(false);
    };
    if local.is_sensitive {
        return Ok(false);
    }
    let mut changed = false;
    if selection.favorite && !local.is_favorite {
        items::set_item_favorite(&pool, id, true).await?;
        changed = true;
    }
    if let Some(group) = &selection.group {
        let Ok(name) = crate::ops::normalize_group_name(&group.name) else {
            return Ok(changed);
        };
        let group_id = Uuid::parse_str(&group.id).unwrap_or_else(|_| Uuid::new_v4());
        let (target, refreshed) = groups::resolve_synced_group(
            &pool,
            &group_id.to_string(),
            &name,
            group.updated_at.min(Utc::now()),
        )
        .await?;
        if refreshed {
            core.events.emit(CoreEvent::GroupsUpdated);
        }
        if local.group_id.as_ref() != Some(&target) {
            items::update_item_group(&pool, id, Some(&target)).await?;
            changed = true;
        }
    }
    Ok(changed)
}
