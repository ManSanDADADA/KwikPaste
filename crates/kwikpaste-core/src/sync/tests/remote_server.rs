//! 两个隔离的 Core 实例经本机自部署服务测试，设置 KWIKPASTE_SYNC_TEST_SERVER 为服务端可执行文件路径。

use super::*;

struct Server {
    child: std::process::Child,
    _dir: tempfile::TempDir,
    endpoint: RemoteServer,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 仅使用临时目录和回环端口。服务端只在此测试中存活，客户端使用内存剪贴板。
fn fixture(selected: bool, history: bool) -> (Server, Device, Device) {
    start_pair(selected, history, false)
}

/// 两种策略都显式指向回环地址，测试 official 模式时也不会使用生产地址。
fn start_pair(selected: bool, history: bool, official: bool) -> (Server, Device, Device) {
    let dir = tempfile::tempdir().unwrap();
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let token = "loopback-test-only";
    let mut command = std::process::Command::new(
        std::env::var_os("KWIKPASTE_SYNC_TEST_SERVER").expect("missing local sync server"),
    );
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let child = command
        .env(
            "KP_SYNC_MODE",
            if official { "official" } else { "selfhost" },
        )
        .env("KP_SYNC_TOKEN", token)
        .env("KP_SYNC_DATA", dir.path())
        .env("KP_SYNC_LISTEN", addr.to_string())
        .env("KP_SYNC_MAX_DEVICES", "2")
        .env("RUST_LOG", "error")
        .spawn()
        .unwrap();
    let server = Server {
        child,
        _dir: dir,
        endpoint: RemoteServer::SelfHost {
            url: format!("http://{addr}"),
            token: token.into(),
        },
    };
    wait_until("isolated server", || {
        std::net::TcpStream::connect(addr).is_ok()
    });
    let create = |name: &str, filtered: bool| {
        let fixture = Fixture::new();
        let core = fixture.start();
        block_on(core.update_settings(json!({
            "sync":{"lan":{"deviceName":name},"remote":{
                "settings":official, "fullHistory":history, "onlyFavoritesOrGrouped":filtered
            }}
        })))
        .unwrap();
        block_on(core.start_remote_sync());
        Device { fixture, core }
    };
    let a = create("Alpha", selected);
    let b = create("Beta", false);
    block_on(a.core.create_remote_group(server.endpoint.clone())).unwrap();
    wait_until("group online", || {
        a.core.remote_sync_state().last_sync_at.is_some()
    });
    let invitation = block_on(a.core.request_remote_pairing_code()).unwrap();
    block_on(
        b.core
            .join_remote_group(server.endpoint.clone(), invitation.code),
    )
    .unwrap();
    wait_until("initial pairing", || {
        b.core.remote_sync_state().last_sync_at.is_some()
            && a.core.remote_sync_state().devices.len() == 2
            && a.core.remote_sync_state().pairing.is_none()
    });
    (server, a, b)
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn filtered_live_entries_share_groups_without_full_history() {
    let (_server, a, b) = fixture(true, false);
    check_selection(&a, &b);
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn raising_image_limit_retries_previously_skipped_png() {
    let (_server, a, b) = fixture(false, true);
    block_on(
        a.core
            .update_settings(json!({"general":{"offlineMode":true},"sync":{
                "remote":{"maxImageMb":1,"imageQuality":"original"}
            }})),
    )
    .unwrap();
    wait_until("a offline", || {
        b.core
            .remote_sync_state()
            .devices
            .iter()
            .any(|d| !d.is_self && !d.online)
    });
    let png = noise_png(800, 800);
    assert!(png.len() > 1024 * 1024);
    store(
        &a.core,
        MemoryState {
            png: Some(png),
            ..Default::default()
        },
    );
    store(&a.core, text("end of history"));
    block_on(
        a.core
            .update_settings(json!({"general":{"offlineMode":false}})),
    )
    .unwrap();
    wait_until("after image", || {
        find_text(&b.core, "end of history").is_some()
    });
    assert_eq!(views(&b.core).len(), 1);
    block_on(
        a.core
            .update_settings(json!({"sync":{"remote":{"maxImageMb":10}}})),
    )
    .unwrap();
    wait_until("image retried", || {
        views(&b.core)
            .iter()
            .any(|v| v.item.kind == ClipboardKind::Image)
    });
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn official_policy_shares_groups_and_live_images() {
    let (_server, a, b) = start_pair(true, false, true);
    let policy = a.core.remote_sync_state().policy.unwrap();
    assert!(!policy.meta && !policy.history);
    assert_eq!(policy.images, RemoteImages::Live);
    check_selection(&a, &b);
    let id = store(
        &a.core,
        MemoryState {
            png: Some(sample_png(19, 13)),
            ..Default::default()
        },
    );
    block_on(a.core.toggle_favorite(&id)).unwrap();
    wait_until("favorite image", || {
        views(&b.core)
            .iter()
            .any(|v| v.item.kind == ClipboardKind::Image && v.item.is_favorite)
    });
    assert!(b.fixture.clipboard.snapshot().png.is_none());
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn enabling_filter_backfills_a_group_for_already_uploaded_history() {
    let (_server, a, b) = fixture(false, true);
    let id = store(&a.core, text("before filter"));
    wait_until("initial upload", || {
        find_text(&b.core, "before filter").is_some()
    });
    let group = new_group(&a.core, "Design");
    block_on(a.core.set_item_group(&id, &group)).unwrap();
    assert!(block_on(b.core.list_groups()).unwrap().is_empty());
    block_on(
        a.core
            .update_settings(json!({"sync":{"remote":{"onlyFavoritesOrGrouped":true}}})),
    )
    .unwrap();
    wait_until("existing record assigned", || {
        find_text(&b.core, "before filter")
            .is_some_and(|v| v.item.group_id.as_ref() == Some(&group))
    });
    assert_eq!(views(&b.core).len(), 1);
    assert_eq!(block_on(b.core.list_groups()).unwrap()[0].name, "Design");
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn filtered_history_excludes_other_items_and_preserves_group() {
    let (_server, a, b) = fixture(true, true);
    block_on(
        a.core
            .update_settings(json!({"general":{"offlineMode":true}})),
    )
    .unwrap();
    wait_until("a offline", || {
        b.core
            .remote_sync_state()
            .devices
            .iter()
            .any(|d| !d.is_self && !d.online)
    });
    store(&a.core, text("private"));
    let group = new_group(&a.core, "Projects");
    let chosen = store(&a.core, text("keep"));
    block_on(a.core.set_item_group(&chosen, &group)).unwrap();
    let star = store(&a.core, text("star"));
    block_on(a.core.toggle_favorite(&star)).unwrap();
    block_on(
        a.core
            .update_settings(json!({"general":{"offlineMode":false}})),
    )
    .unwrap();
    wait_until("selected history", || {
        find_text(&b.core, "keep").is_some_and(|v| v.item.group_id.is_some())
            && find_text(&b.core, "star").is_some_and(|v| v.item.is_favorite)
    });
    assert_eq!(block_on(b.core.list_groups()).unwrap()[0].name, "Projects");
    assert!(find_text(&b.core, "private").is_none());
    assert!(b.fixture.clipboard.snapshot().text.is_none());
    block_on(
        a.core
            .update_settings(json!({"sync":{"remote":{"onlyFavoritesOrGrouped":false}}})),
    )
    .unwrap();
    wait_until("expanded history", || {
        find_text(&b.core, "private").is_some()
    });
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn sensitive_body_and_note_never_leave_after_filter_changes() {
    let (_server, a, b) = fixture(false, true);
    let rule =
        json!({"id":"sample","name":"Demo","pattern":"sample-private-[0-9]+","action":"sensitive"});
    block_on(
        a.core
            .update_settings(json!({"clipboard":{"customRules":[rule]}})),
    )
    .unwrap();
    let value = "sample-private-331";
    let id = store(&a.core, text(value));
    block_on(a.core.update_note(&id, Some("not-shared".into()))).unwrap();
    block_on(
        a.core
            .update_settings(json!({"clipboard":{"customRules":[]}})),
    )
    .unwrap();
    assert_eq!(store(&a.core, text(value)), id);
    assert!(
        block_on(a.core.find_item(&id))
            .unwrap()
            .unwrap()
            .is_sensitive
    );
    store(&a.core, text("ordinary marker"));
    wait_until("ordinary entry", || {
        find_text(&b.core, "ordinary marker").is_some()
    });
    assert!(find_text(&b.core, value).is_none());
    let inner = b.core.0.clone();
    block_on(b.core.hop(async move {
        let rows = crate::db::remote::rows_of_kind(&inner.db.pool().await, "meta").await?;
        assert!(rows.is_empty());
        Ok(())
    }))
    .unwrap();
    shutdown(&[&a, &b]);
}

#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn repeat_pairing_and_renaming_refresh_existing_records() {
    let (server, a, b) = fixture(false, false);
    block_on(
        b.core
            .update_settings(json!({"general":{"offlineMode":true}})),
    )
    .unwrap();
    wait_until("b offline", || {
        a.core
            .remote_sync_state()
            .devices
            .iter()
            .any(|d| !d.is_self && !d.online)
    });
    assert!(!block_on(b.core.leave_remote_group()).unwrap());
    block_on(
        b.core
            .update_settings(json!({"general":{"offlineMode":false}})),
    )
    .unwrap();
    let invitation = block_on(a.core.request_remote_pairing_code()).unwrap();
    block_on(
        b.core
            .join_remote_group(server.endpoint.clone(), invitation.code),
    )
    .unwrap();
    wait_until("b rejoined", || {
        a.core.remote_sync_state().pairing.is_none()
            && a.core
                .remote_sync_state()
                .devices
                .iter()
                .any(|d| !d.is_self && d.online)
    });
    store(&a.core, text("name test"));
    wait_until("origin", || {
        find_text(&b.core, "name test")
            .is_some_and(|v| v.origin_device_name.as_deref() == Some("Alpha"))
    });
    b.fixture.take_events();
    set_lan(&a.core, json!({"deviceName":"Renamed"}));
    wait_until("renamed", || {
        find_text(&b.core, "name test")
            .is_some_and(|v| v.origin_device_name.as_deref() == Some("Renamed"))
    });
    assert!(b
        .fixture
        .take_events()
        .iter()
        .any(|e| matches!(e, CoreEvent::ClipboardReloaded)));
    let other = a
        .core
        .remote_sync_state()
        .devices
        .into_iter()
        .find(|d| !d.is_self)
        .unwrap();
    block_on(a.core.remove_remote_device(other.id)).unwrap();
    wait_until("revoked", || {
        b.fixture
            .take_events()
            .iter()
            .any(|e| matches!(e, CoreEvent::RemoteSyncRevoked))
    });
    assert_eq!(b.core.remote_sync_state().status, RemoteStatus::Revoked);
    assert!(find_text(&b.core, "name test").is_some());
    shutdown(&[&a, &b]);
}

/// 用测试触发器模拟接收时 SQLite 暂时不可写，解除后不应跳过之前的失败项。
#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn failed_insert_is_retried_before_the_following_item() {
    let (_server, a, b) = fixture(false, true);
    let execute = |sql: &'static str| {
        let inner = b.core.0.clone();
        block_on(b.core.hop(async move {
            sqlx::query(sql)
                .execute(&inner.db.pool().await)
                .await
                .unwrap();
            Ok(())
        }))
        .unwrap();
    };
    execute("CREATE TRIGGER deny_first BEFORE INSERT ON clipboard_items WHEN NEW.content='first' BEGIN SELECT RAISE(ABORT, 'write error'); END");
    store(&a.core, text("first"));
    store(&a.core, text("second"));
    wait_until("storage error", || {
        matches!(
            b.core.remote_sync_state().status,
            RemoteStatus::Offline { .. }
        )
    });
    assert!(views(&b.core).is_empty());
    execute("DROP TRIGGER deny_first");
    wait_until("caught up", || find_text(&b.core, "second").is_some());
    assert!(find_text(&b.core, "first").is_some());
    shutdown(&[&a, &b]);
}

/// 同步 300 条历史只需按页刷新，允许慢速机器按时间间隔增加少量刷新。
#[test]
#[ignore = "requires KWIKPASTE_SYNC_TEST_SERVER"]
fn catch_up_batches_status_and_list_events() {
    let (_server, a, b) = fixture(false, true);
    block_on(
        b.core
            .update_settings(json!({"sync":{"remote":{"enabled":false}}})),
    )
    .unwrap();
    wait_until("b offline", || {
        a.core
            .remote_sync_state()
            .devices
            .iter()
            .any(|d| !d.is_self && !d.online)
    });
    for n in 1..=300 {
        store(&a.core, text(&format!("history {n}")));
    }
    wait_until("all uploads", || {
        let file = std::fs::read(a.fixture.paths.sync_dir().join("remote.json")).unwrap();
        serde_json::from_slice::<Value>(&file).unwrap()["cursor"]
            .as_u64()
            .unwrap()
            >= 300
    });
    b.fixture.take_events();
    block_on(
        b.core
            .update_settings(json!({"sync":{"remote":{"enabled":true}}})),
    )
    .unwrap();
    wait_until("last item", || views(&b.core).len() == 300);
    let events = b.fixture.take_events();
    let status = events
        .iter()
        .filter(|e| matches!(e, CoreEvent::RemoteSyncChanged))
        .count();
    let reloads = events
        .iter()
        .filter(|e| matches!(e, CoreEvent::ClipboardReloaded))
        .count();
    let items = events
        .iter()
        .filter(|e| matches!(e, CoreEvent::ClipboardUpserted { .. }))
        .count();
    println!("300 records: {status} status, {reloads} reloads, {items} per-item events");
    assert!((1..60).contains(&status) && (1..60).contains(&reloads));
    assert_eq!(items, 0);
    shutdown(&[&a, &b]);
}
