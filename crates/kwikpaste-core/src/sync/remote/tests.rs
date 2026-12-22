//! 远程同步不经网络的部分：设置叶子的应用与差异、元数据后写者赢（含删除与找回、先到的元数据）、迁移。

use std::sync::Mutex;

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::migrate::Migrator;
use sqlx::sqlite::SqlitePoolOptions;

use super::crypto::{pack, GroupKeys, Hlc, KEY_LEN};
use super::entries::{self, Incoming, ItemEntry, MetaEntry};
use super::settings::{self, SettingsEntry};
use crate::db::models::{ClipboardItem, ClipboardItemQuery, ClipboardKind, Platform};
use crate::db::remote::{self as state, RemoteStateRow};
use crate::root::Core;
use crate::settings::{TextSizeLevel, Theme};
use crate::sync::engine::{EchoFilter, ReceiveOptions};
use crate::sync::protocol::WireItem;
use crate::testing::{block_on, Fixture};

fn keys() -> GroupKeys {
    GroupKeys::new([5; KEY_LEN])
}

fn hlc(value: u64) -> String {
    Hlc(value).wire("peer")
}

/// 在 core runtime 上跑一段测试代码。
fn on_core<F, Fut>(test: F)
where
    F: FnOnce(Core) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let fixture = Fixture::new();
    let core = fixture.start();
    let future = test(core.clone());
    block_on(core.hop(async move { future.await.map_err(crate::error::AppError::Other) })).unwrap();
    block_on(core.shutdown()).unwrap();
}

#[test]
fn incoming_settings_apply_without_echo() {
    on_core(|core| async move {
        let keys = keys();
        let pool = core.0.db.pool().await;
        // 已经和组里同步过一轮。
        for (entry_id, entry) in settings::changed_leaves(&pool, &keys, &core.settings()).await? {
            settings::record(
                &pool,
                &entry_id,
                &entry.path,
                &entry.value,
                &hlc(1),
                settings::KIND,
            )
            .await?;
        }
        assert!(settings::changed_leaves(&pool, &keys, &core.settings())
            .await?
            .is_empty());

        let theme_id = keys.settings_id("all", "/appearance/theme");
        let theme = |value: &str| SettingsEntry {
            path: "/appearance/theme".into(),
            scope: "all".into(),
            value: json!(value),
        };
        assert!(settings::apply_incoming(&core.0, &theme_id, &hlc(2), theme("dark")).await?);
        assert_eq!(core.settings().appearance.theme, Theme::Dark);
        assert!(settings::changed_leaves(&pool, &keys, &core.settings())
            .await?
            .is_empty());

        // 旧的、范围和本机划分不一致的、只属于本机的都不应用。
        assert!(!settings::apply_incoming(&core.0, &theme_id, &hlc(1), theme("light")).await?);
        let shortcut = SettingsEntry {
            path: "/shortcuts/openClipboard".into(),
            scope: "all".into(),
            value: json!("Alt+V"),
        };
        let shortcut_id = keys.settings_id("all", &shortcut.path);
        assert!(!settings::apply_incoming(&core.0, &shortcut_id, &hlc(3), shortcut).await?);
        let auto_start = SettingsEntry {
            path: "/general/autoStart".into(),
            scope: "all".into(),
            value: json!(false),
        };
        let auto_start_id = keys.settings_id("all", &auto_start.path);
        assert!(!settings::apply_incoming(&core.0, &auto_start_id, &hlc(3), auto_start).await?);
        let settings_now = core.settings();
        assert_eq!(settings_now.appearance.theme, Theme::Dark);
        assert_eq!(
            settings_now.shortcuts.open_clipboard,
            crate::settings::Shortcuts::default().open_clipboard
        );
        assert!(settings_now.general.auto_start);

        // 新版本才有的设置项什么都不记，升级后启动时的设置补齐再应用。
        let future = SettingsEntry {
            path: "/appearance/futureOption".into(),
            scope: "all".into(),
            value: json!("on"),
        };
        let future_id = keys.settings_id("all", &future.path);
        assert!(!settings::apply_incoming(&core.0, &future_id, &hlc(3), future).await?);
        assert!(state::get(&pool, &future_id).await?.is_none());

        // 本机改了的叶子才上传。
        core.update_settings(json!({"appearance": {"textSize": "large"}}))
            .await?;
        assert_eq!(core.settings().appearance.text_size, TextSizeLevel::Large);
        let changed = settings::changed_leaves(&pool, &keys, &core.settings()).await?;
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].1.path, "/appearance/textSize");
        assert_eq!(changed[0].1.value, json!("large"));

        // 发出去但服务器还没收下（断网、退出）时仍算要传的，收下之后才不再传。
        let (entry_id, entry) = &changed[0];
        settings::record(
            &pool,
            entry_id,
            &entry.path,
            &entry.value,
            &hlc(4),
            state::PENDING,
        )
        .await?;
        assert_eq!(
            settings::changed_leaves(&pool, &keys, &core.settings())
                .await?
                .len(),
            1
        );
        state::confirm(&pool, entry_id, settings::KIND, &hlc(4)).await?;
        assert!(settings::changed_leaves(&pool, &keys, &core.settings())
            .await?
            .is_empty());
        Ok(())
    });
}

fn item_plain(item_key: &str, text: &str) -> Vec<u8> {
    let entry = ItemEntry {
        item: WireItem {
            selection: None,
            kind: ClipboardKind::Text,
            sub_kind: None,
            content: text.to_owned(),
            search_text: None,
            summary: None,
            width: None,
            height: None,
        },
        item_key: item_key.to_owned(),
        captured_at: Utc::now() - chrono::Duration::days(1),
        image: None,
    };
    pack(&serde_json::to_vec(&entry).unwrap(), &[]).unwrap()
}

async fn receive(core: &Core, keys: &GroupKeys, item_key: &str, at: u64) -> anyhow::Result<bool> {
    receive_since(core, keys, item_key, at, None).await
}

/// 收一条补齐的记录（采集于一天前）；`since` 是本机加入同步组的时间（不同步全部历史时）。
async fn receive_since(
    core: &Core,
    keys: &GroupKeys,
    item_key: &str,
    at: u64,
    since: Option<chrono::DateTime<Utc>>,
) -> anyhow::Result<bool> {
    let hlc = hlc(at);
    let incoming = Incoming {
        hlc: &hlc,
        from: "peer",
        live: false,
        since,
    };
    let options = ReceiveOptions {
        remote_key: None,
        text: true,
        image: true,
        write_clipboard: false,
        max_image_bytes: u64::MAX,
        allow_jpeg: false,
        allow_webp: true,
        captured_at: None,
    };
    entries::receive_item(
        &core.0,
        keys,
        &Mutex::new(EchoFilter::default()),
        &incoming,
        &item_plain(item_key, "remote hello"),
        options,
        Platform::Macos,
        true,
        true,
    )
    .await
}

async fn find(core: &Core, item_key: &str) -> anyhow::Result<Option<ClipboardItem>> {
    let pool = core.0.db.pool().await;
    let Some((id, _)) = state::find_by_item_key(&pool, item_key).await?.pop() else {
        return Ok(None);
    };
    Ok(crate::db::items::find_item_by_id(&pool, &id).await?)
}

#[test]
fn metadata_is_last_writer_wins_with_delete_and_resurrect() {
    on_core(|core| async move {
        let keys = keys();
        let key = "text:origin-hash";
        let meta = |field: &str, value: Value| MetaEntry {
            item_key: key.to_owned(),
            field: field.to_owned(),
            value,
        };

        // 记录还没到：元数据先记下，记录到了补上。
        assert!(
            !entries::apply_meta(&core.0, &keys, &hlc(20), meta("favorite", json!(true))).await?
        );
        assert!(!entries::apply_meta(&core.0, &keys, &hlc(20), meta("note", json!("备注"))).await?);
        assert!(receive(&core, &keys, key, 10).await?);
        let item = find(&core, key).await?.expect("received record");
        assert!(item.is_favorite);
        assert_eq!(item.note.as_deref(), Some("备注"));
        assert_eq!(item.sync_key.as_deref(), Some(key));
        assert_eq!(item.origin_device_id.as_deref(), Some("peer"));
        assert!(item.updated_at < Utc::now() - chrono::Duration::hours(23));

        // 后写者赢：旧的不生效，新的生效。
        assert!(
            !entries::apply_meta(&core.0, &keys, &hlc(15), meta("favorite", json!(false))).await?
        );
        assert!(find(&core, key).await?.unwrap().is_favorite);
        assert!(
            entries::apply_meta(&core.0, &keys, &hlc(30), meta("favorite", json!(false))).await?
        );
        assert!(!find(&core, key).await?.unwrap().is_favorite);

        // 删除比记录新：删掉，旧的记录条目重放找不回来，有人再次复制（更新的记录条目）就重新插入。
        assert!(entries::apply_meta(&core.0, &keys, &hlc(40), meta("deleted", json!(true))).await?);
        assert!(find(&core, key).await?.is_none());
        assert!(!receive(&core, &keys, key, 35).await?);
        assert!(find(&core, key).await?.is_none());
        receive(&core, &keys, key, 50).await?;
        assert!(find(&core, key).await?.is_some());

        // 比记录最后一次的 HLC 旧的删除不生效。
        assert!(
            !entries::apply_meta(&core.0, &keys, &hlc(45), meta("deleted", json!(true))).await?
        );
        assert!(find(&core, key).await?.is_some());

        // 本机复制、还没记过 HLC 的同内容记录：比它早的删除（加入前别人删的）不删它，比它晚的删。
        let local = core
            .build_item(&crate::clipboard::ClipboardPayload::Text(
                crate::clipboard::TextPayload {
                    text: "copied before joining".into(),
                    html: None,
                    rtf: None,
                },
            ))?
            .expect("text item");
        core.store_item(local.clone(), None).await?;
        let local_key = state::key_of(&local);
        let tombstone = || MetaEntry {
            item_key: local_key.clone(),
            field: "deleted".into(),
            value: json!(true),
        };
        assert!(!entries::apply_meta(&core.0, &keys, &hlc(60), tombstone()).await?);
        assert!(find(&core, &local_key).await?.is_some());
        let later = Hlc((Utc::now().timestamp_millis() as u64 + 60_000) << 16).wire("peer");
        assert!(entries::apply_meta(&core.0, &keys, &later, tombstone()).await?);
        assert!(find(&core, &local_key).await?.is_none());
        Ok(())
    });
}

#[test]
fn local_changes_stay_pending_until_the_server_takes_them() {
    on_core(|core| async move {
        let keys = keys();
        let pool = core.0.db.pool().await;

        // 取消收藏这类改动也要留着重发；服务器收下旧的一版不算。
        let entry = MetaEntry {
            item_key: "text:h".into(),
            field: "favorite".into(),
            value: json!(false),
        };
        let frame = entries::local_meta(&pool, &keys, entry, hlc(5)).await?;
        let pending = entries::pending_meta(&pool, &keys).await?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].entry_id, frame.entry_id);
        assert_eq!(pending[0].hlc, frame.hlc);
        state::confirm(&pool, &frame.entry_id, "meta", &hlc(4)).await?;
        assert_eq!(entries::pending_meta(&pool, &keys).await?.len(), 1);
        state::confirm(&pool, &frame.entry_id, "meta", &frame.hlc).await?;
        assert!(entries::pending_meta(&pool, &keys).await?.is_empty());

        // 本机记录在服务器收下之前一直算历史上传要传的。
        let item = core
            .build_item(&crate::clipboard::ClipboardPayload::Text(
                crate::clipboard::TextPayload {
                    text: "offline copy".into(),
                    html: None,
                    rtf: None,
                },
            ))?
            .expect("text item");
        core.store_item(item.clone(), None).await?;
        let key = state::key_of(&item);
        let row = RemoteStateRow {
            entry_id: keys.item_id(&key),
            kind: state::PENDING.into(),
            item_key: Some(key),
            field: String::new(),
            value: None,
            hlc: hlc(6),
        };
        state::put(&pool, &row).await?;
        assert_eq!(
            state::history_item_ids(&pool, true, true, true, false)
                .await?
                .len(),
            1
        );
        state::confirm(&pool, &row.entry_id, "item", &row.hlc).await?;
        assert!(state::history_item_ids(&pool, true, true, true, false)
            .await?
            .is_empty());

        // 「同步全部历史」打开之前收藏的记录：服务器已有这条记录，收藏还要补传。
        crate::db::items::set_item_favorite(&pool, &item.id, true).await?;
        assert_eq!(
            state::history_item_ids(&pool, true, true, true, false)
                .await?
                .len(),
            1
        );
        assert!(state::history_item_ids(&pool, true, true, false, false)
            .await?
            .is_empty());
        let favorite = MetaEntry {
            item_key: state::key_of(&item),
            field: "favorite".into(),
            value: json!(true),
        };
        entries::local_meta(&pool, &keys, favorite, hlc(7)).await?;
        assert!(state::history_item_ids(&pool, true, true, true, false)
            .await?
            .is_empty());
        Ok(())
    });
}

#[test]
fn history_off_takes_only_records_captured_after_joining() {
    on_core(|core| async move {
        let keys = keys();
        let joined = Some(Utc::now() - chrono::Duration::hours(1));
        assert!(!receive_since(&core, &keys, "text:before", 10, joined).await?);
        assert!(find(&core, "text:before").await?.is_none());
        receive_since(&core, &keys, "text:before", 10, None).await?;
        assert!(find(&core, "text:before").await?.is_some());
        Ok(())
    });
}

#[test]
fn legacy_images_are_rechecked_only_for_the_origin_and_selected_scope() {
    on_core(|core| async move {
        let pool = core.0.db.pool().await;
        let item = core
            .build_item(&crate::clipboard::ClipboardPayload::Image(
                crate::clipboard::ImagePayload {
                    bytes: crate::testing::sample_png(2, 2),
                    width: 2,
                    height: 2,
                },
            ))?
            .unwrap();
        core.store_item(item.clone(), None).await?;
        let key = state::key_of(&item);
        let row = RemoteStateRow {
            entry_id: keys().item_id(&key),
            item_key: Some(key.clone()),
            kind: "item".into(),
            field: String::new(),
            value: None,
            hlc: hlc(23),
        };
        state::put(&pool, &row).await?;
        state::recheck_legacy_images(&pool, "other", false).await?;
        state::recheck_legacy_images(&pool, "peer", true).await?;
        assert_eq!(state::get(&pool, &row.entry_id).await?.unwrap(), row);
        state::recheck_legacy_images(&pool, "peer", false).await?;
        assert_eq!(
            state::get(&pool, &row.entry_id).await?.unwrap().kind,
            state::PENDING
        );
        entries::note_own_item(&pool, &keys(), &item_plain(&key, "confirmed"), &row.hlc).await?;
        assert!(state::history_item_ids(&pool, true, true, true, false)
            .await?
            .is_empty());
        Ok(())
    });
}

#[test]
fn metadata_can_replay_after_an_interrupted_write() {
    on_core(|core| async move {
        let pool = core.0.db.pool().await;
        let key = "text:apply-note";
        receive(&core, &keys(), key, 10).await?;
        let entry = MetaEntry {
            item_key: key.into(),
            field: "note".into(),
            value: json!("retry me"),
        };
        sqlx::query("CREATE TRIGGER deny_note BEFORE UPDATE OF note ON clipboard_items BEGIN SELECT RAISE(ABORT,'test write error'); END")
            .execute(&pool).await?;
        assert!(
            entries::apply_meta(&core.0, &keys(), &hlc(12), entry.clone())
                .await
                .is_err()
        );
        sqlx::query("DROP TRIGGER deny_note").execute(&pool).await?;
        assert!(entries::apply_meta(&core.0, &keys(), &hlc(12), entry).await?);
        assert_eq!(
            find(&core, key).await?.unwrap().note.as_deref(),
            Some("retry me")
        );
        Ok(())
    });
}

/// 远程同步先收到的记录（压缩图片的指纹变了，来源指纹在 `sync_key`）不会被局域网补齐再插一遍。
#[test]
fn lan_catch_up_skips_records_received_remotely() {
    on_core(|core| async move {
        let keys = keys();
        let original = "lan original";
        let key = format!(
            "text:{}",
            crate::db::items::content_hash(ClipboardKind::Text, original)
        );
        receive(&core, &keys, &key, 10).await?;
        let wire = WireItem {
            selection: None,
            kind: ClipboardKind::Text,
            sub_kind: None,
            content: original.into(),
            search_text: None,
            summary: None,
            width: None,
            height: None,
        };
        let stored = crate::sync::engine::receive_with_options(
            &core.0,
            &Mutex::new(EchoFilter::default()),
            "peer",
            Platform::Macos,
            wire,
            Vec::new(),
            false,
            ReceiveOptions {
                remote_key: None,
                text: true,
                image: true,
                write_clipboard: false,
                max_image_bytes: u64::MAX,
                allow_jpeg: false,
                allow_webp: true,
                captured_at: None,
            },
        )
        .await?;
        assert!(stored.is_none());
        Ok(())
    });
}

/// 记下的组内设备名给收到的记录显示「来自 xxx」；连不上服务器也能退出，并如实返回服务器没移除本机。
#[test]
fn origin_names_come_from_the_group_and_leaving_works_without_the_server() {
    let fixture = Fixture::new();
    let dir = fixture.paths.sync_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let file = json!({
        "server": { "kind": "selfHost", "url": "http://127.0.0.1:9", "token": "t" },
        "groupId": "group",
        "deviceId": "me",
        "deviceToken": "token",
        "groupKey": keys().group_base64(),
        "deviceNames": { "peer": "Office PC" },
    });
    std::fs::write(dir.join("remote.json"), file.to_string()).unwrap();
    let core = fixture.start();

    block_on(core.hop({
        let core = core.clone();
        async move {
            receive(&core, &keys(), "text:named", 10)
                .await
                .map_err(crate::error::AppError::Other)
        }
    }))
    .unwrap();
    let list = block_on(core.list_items(ClipboardItemQuery::default()))
        .unwrap()
        .list;
    assert_eq!(list[0].origin_device_name.as_deref(), Some("Office PC"));

    assert!(!block_on(core.leave_remote_group()).unwrap());
    assert_eq!(
        core.remote_sync_state().status,
        super::RemoteStatus::NotConfigured
    );
    assert!(!dir.join("remote.json").exists());
    block_on(core.shutdown()).unwrap();
}

/// 0012 加在已有库上：旧记录原样保留，`sync_key` 为空，状态表可用。
#[tokio::test]
async fn remote_sync_migration_keeps_existing_items() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let old = Migrator {
        migrations: std::borrow::Cow::Owned(
            crate::db::MIGRATOR
                .iter()
                .filter(|migration| migration.version <= 11)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    old.run(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO clipboard_items (id, kind, content, content_hash, search_text, platform, created_at, updated_at) \
         VALUES ('old', 'text', 'hello', 'hash', 'hello', 'windows', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    crate::db::MIGRATOR.run(&pool).await.unwrap();

    let item = crate::db::items::find_item_by_id(&pool, "old")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.content, "hello");
    assert!(item.sync_key.is_none());
    assert_eq!(
        state::item_key(&pool, "old").await.unwrap().as_deref(),
        Some("text:hash")
    );
    let row = RemoteStateRow {
        entry_id: "e".into(),
        kind: "meta".into(),
        item_key: Some("text:hash".into()),
        field: "favorite".into(),
        value: Some("true".into()),
        hlc: hlc(1),
    };
    state::put(&pool, &row).await.unwrap();
    assert_eq!(state::get(&pool, "e").await.unwrap(), Some(row));
}
