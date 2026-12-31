//! 记录、分组与应用操作的端到端测试：真实的 core（临时目录 + 内存数据库文件），
//! 内存剪贴板与假的平台层，绝不碰本机剪贴板。

use std::time::Duration;

use serde_json::json;

use super::{ClipboardGroupInput, ClipboardGroupLayoutInput};
use crate::clipboard::watcher::RepeatFilter;
use crate::clipboard::{
    html_read_back, ClipboardBackend, ClipboardFragment, ClipboardReader, MemoryClipboard,
    MemoryState, PrivateFormat,
};
use crate::db::models::{ClipboardItemQuery, ClipboardKind};
use crate::db::overview::{ClearScope, ContentCategory};
use crate::events::CoreEvent;
use crate::presenter::ClipboardAction;
use crate::root::Core;
use crate::settings::CopySoundTone;
use crate::testing::{block_on, sample_png, Fixture};

const NO_RETRY: [Duration; 0] = [];

/// 让「别的应用」往内存剪贴板里复制一次，再按监听路径入库，返回生效行 id。
/// 每次都是一次独立的复制（不合并重复通知），合并见 [`notify_in`]。
fn copy_in(core: &Core, state: MemoryState) -> Option<String> {
    notify_in(core, state, &mut RepeatFilter::new(Duration::ZERO))
}

/// 用临时图片的实际落盘大小触发超限，检查调整上限、切换处理方式以及保护后目标不可达。
#[test]
fn history_preview_storage_only_removes_reachable_excess_when_enabled() {
    use crate::settings::{StorageLimitAction, MIN_STORAGE_LIMIT_MB};

    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(40, 24)),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let row = block_on(core.find_item(&id)).unwrap().unwrap();
    let image = core.image_origin_path(&row.content).unwrap();
    let bytes = u64::from(MIN_STORAGE_LIMIT_MB + 1) * 1024 * 1024;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&image)
        .unwrap()
        .set_len(bytes)
        .unwrap();

    let saved = core.settings().clipboard.history;
    let mut policy = saved.clone();
    policy.storage_limit_mb = MIN_STORAGE_LIMIT_MB;
    assert_eq!(
        block_on(core.preview_cleanup(policy.clone()))
            .unwrap()
            .removed,
        0
    );
    policy.storage_limit_action = StorageLimitAction::Cleanup;
    let preview = block_on(core.preview_cleanup(policy.clone())).unwrap();
    assert_eq!((preview.removed, preview.over_storage), (1, 1));
    assert!(preview.freed_bytes >= bytes);
    assert_eq!(image.metadata().unwrap().len(), bytes);
    assert!(block_on(core.find_item(&id)).unwrap().is_some());
    policy.storage_limit_mb = saved.storage_limit_mb;
    assert_eq!(
        block_on(core.preview_cleanup(policy.clone()))
            .unwrap()
            .removed,
        0
    );

    block_on(core.toggle_favorite(&id)).unwrap();
    policy.storage_limit_mb = MIN_STORAGE_LIMIT_MB;
    let blocked = block_on(core.preview_cleanup(policy)).unwrap();
    assert_eq!((blocked.removed, blocked.protected), (0, 1));
    assert!(blocked.storage_blocked);
    assert!(image.exists());
    assert_eq!(core.settings().clipboard.history, saved);
    block_on(core.shutdown()).unwrap();
}

/// 同一批记录按第一条启用且匹配的规则处理，预演后改顺序、缩短时长都必须重新计数。
#[test]
fn history_preview_honors_first_matching_rule_and_applies_only_the_reviewed_policy() {
    use crate::settings::{Retention, RetentionRule, RetentionUnit};

    let fixture = Fixture::new();
    let core = fixture.start();
    let old = copy_in(&core, text("older")).unwrap();
    let keep = copy_in(&core, text("protected")).unwrap();
    block_on(core.update_note(&keep, Some("note".to_owned()))).unwrap();
    block_on(core.hop({
        let core = core.clone();
        async move {
            sqlx::query("UPDATE clipboard_items SET last_used_at = '2000-01-01T00:00:00Z'")
                .execute(&core.0.db.pool().await)
                .await
                .unwrap();
            Ok(())
        }
    }))
    .unwrap();
    let recent = copy_in(&core, text("recent")).unwrap();
    let saved = core.settings().clipboard.history;
    let mut policy = saved.clone();
    policy.rules = vec![
        RetentionRule {
            id: "keep".into(),
            ..Default::default()
        },
        RetentionRule {
            id: "short".into(),
            keep: Retention {
                value: 1,
                unit: RetentionUnit::Days,
            },
            ..Default::default()
        },
    ];
    let preview = block_on(core.preview_cleanup(policy.clone())).unwrap();
    assert_eq!(
        (
            preview.removed,
            preview.rules[0].matched,
            preview.rules[1].matched
        ),
        (0, 2, 0)
    );
    policy.rules[0].enabled = false;
    assert_eq!(
        block_on(core.preview_cleanup(policy.clone()))
            .unwrap()
            .expired,
        1
    );
    policy.rules[0].enabled = true;
    policy.rules.swap(0, 1);
    let preview = block_on(core.preview_cleanup(policy.clone())).unwrap();
    assert_eq!(
        (preview.expired, preview.rules[0].expired, preview.protected),
        (1, 1, 1)
    );
    policy.rules[0].keep = Retention::default();
    assert_eq!(
        block_on(core.preview_cleanup(policy.clone()))
            .unwrap()
            .removed,
        0
    );
    policy.rules[0].keep = Retention {
        value: 1,
        unit: RetentionUnit::Hours,
    };
    assert_eq!(
        block_on(core.preview_cleanup(policy.clone()))
            .unwrap()
            .removed,
        1
    );
    assert!(block_on(core.find_item(&old)).unwrap().is_some());
    assert_eq!(core.settings().clipboard.history, saved);

    assert!(block_on(core.apply_reviewed_history(saved, policy.clone())).unwrap());
    // 后台可能已消费保存时的调度请求。同步跑完同一策略后，最终记录集必须与预演相符。
    assert!(block_on(core.run_reviewed_cleanup(policy))
        .unwrap()
        .is_some());
    assert!(block_on(core.find_item(&old)).unwrap().is_none());
    assert!(block_on(core.find_item(&recent)).unwrap().is_some());
    assert!(block_on(core.find_item(&keep)).unwrap().is_some());
    block_on(core.shutdown()).unwrap();
}

/// 预演期间载入了其它策略时，确认不能覆盖新规则，也不能误用新规则清理。
#[test]
fn reviewed_cleanup_rejects_stale_policies_but_accepts_unrelated_changes() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let base = core.settings().clipboard.history;
    let mut candidate = base.clone();
    candidate.max_count = 100;
    assert_eq!(
        block_on(core.preview_cleanup(candidate.clone()))
            .unwrap()
            .removed,
        0
    );
    block_on(core.update_settings(serde_json::json!({"appearance":{"theme":"dark"}}))).unwrap();
    assert!(block_on(core.apply_reviewed_history(base.clone(), candidate.clone())).unwrap());
    assert_eq!(
        serde_json::to_value(core.settings()).unwrap()["appearance"]["theme"],
        "dark"
    );
    let mut stale = base.clone();
    stale.max_count = 5;
    assert!(!block_on(core.apply_reviewed_history(base.clone(), stale)).unwrap());
    assert!(block_on(core.run_reviewed_cleanup(base)).unwrap().is_none());
    assert_eq!(core.settings().clipboard.history, candidate);
    assert_eq!(
        block_on(core.run_reviewed_cleanup(candidate))
            .unwrap()
            .unwrap()
            .removed,
        0
    );
    block_on(core.shutdown()).unwrap();
}

/// 调低上限时只计算普通记录，取消预演也不应改变配置或历史。
#[test]
fn history_preview_counts_only_excess_ordinary_records_and_rolls_back() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let mut ids = Vec::new();
    for n in 0..120 {
        ids.push(copy_in(&core, text(&format!("regular-{n}"))).unwrap());
    }
    let favorite = copy_in(&core, text("favorite")).unwrap();
    block_on(core.toggle_favorite(&favorite)).unwrap();
    let pinned = copy_in(&core, text("pinned")).unwrap();
    block_on(core.toggle_pinned(&pinned)).unwrap();
    let noted = copy_in(&core, text("noted")).unwrap();
    block_on(core.update_note(&noted, Some("keep".to_owned()))).unwrap();
    let grouped = copy_in(&core, text("grouped")).unwrap();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Keep".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    block_on(core.set_item_group(&grouped, &group.id)).unwrap();

    let initial = core.settings().clipboard.history;
    let mut candidate = initial.clone();
    candidate.max_count = 100;
    let preview = block_on(core.preview_cleanup(candidate.clone())).unwrap();
    assert_eq!(preview.removed, 20);
    assert_eq!(preview.over_count, 20);
    assert_eq!(preview.protected, 4);
    assert_eq!(core.settings().clipboard.history, initial);
    assert_eq!(block_on(core.preview_cleanup(candidate)).unwrap(), preview);
    ids.extend([favorite, pinned, noted, grouped]);
    for id in ids {
        assert!(block_on(core.find_item(&id)).unwrap().is_some());
    }
    block_on(core.shutdown()).unwrap();
}

/// 一次剪贴板通知按监听路径入库；`repeats` 跨调用保留时，同一次复制的重复通知会被合并。
fn notify_in(core: &Core, state: MemoryState, repeats: &mut RepeatFilter) -> Option<String> {
    let reader = ClipboardReader::with_backend(MemoryClipboard::with_state(state));
    let (item, source, _publication) = crate::clipboard::watcher::capture_change(
        &core.0,
        &reader,
        Some((0, 0)),
        &NO_RETRY,
        repeats,
    )?;
    let result = block_on(core.hop({
        let core = core.clone();
        async move {
            crate::clipboard::persist::persist_and_notify(&core.0, &item, source.as_ref()).await
        }
    }))
    .unwrap();
    Some(result.id)
}

fn text(value: &str) -> MemoryState {
    MemoryState {
        text: Some(value.to_owned()),
        ..MemoryState::default()
    }
}

fn use_count(core: &Core, id: &str) -> i64 {
    block_on(core.find_item(id)).unwrap().unwrap().use_count
}

#[test]
fn capture_records_source_app_plays_sound_and_dedups() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(json!({"clipboard": {"feedback": {"copySound": true}}})))
        .unwrap();
    fixture
        .platform
        .set_frontmost("C:/Apps/Editor.exe", "Editor");

    let first = copy_in(&core, text("e2e kwikpaste watcher")).unwrap();
    let again = copy_in(&core, text("e2e kwikpaste watcher")).unwrap();

    assert_eq!(first, again);
    assert_eq!(use_count(&core, &first), 2);
    let stored = block_on(core.find_item(&first)).unwrap().unwrap();
    assert_eq!(stored.content, "e2e kwikpaste watcher");
    assert_eq!(stored.source_app_id.as_deref(), Some("C:/Apps/Editor.exe"));
    assert_eq!(
        block_on(core.list_apps(vec!["C:/Apps/Editor.exe".to_owned()]))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fixture.platform.sounds(), 2);
    assert_eq!(
        *fixture.platform.played_sounds.lock().unwrap(),
        [(CopySoundTone::Classic, 100); 2]
    );

    let upserts: Vec<bool> = fixture
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            CoreEvent::ClipboardUpserted { deduplicated, .. } => Some(deduplicated),
            _ => None,
        })
        .collect();
    assert_eq!(upserts, [false, true]);
}

#[test]
fn capture_uses_current_tone_and_volume_and_preview_passes_its_own() {
    let fixture = Fixture::new();
    let core = fixture.start();
    copy_in(&core, text("sound disabled"));
    assert_eq!(fixture.platform.sounds(), 0);
    for (tone, volume) in [("chirp", 80), ("classic", 0), ("tick", 255)] {
        block_on(core.update_settings(json!({"clipboard": {"feedback": {
            "copySound": true, "copySoundVolume": volume, "copySoundTone": tone
        }}})))
        .unwrap();
        copy_in(&core, text(&format!("volume {volume}")));
    }
    core.play_copy_sound(CopySoundTone::Chime, 25);
    core.play_copy_sound(CopySoundTone::Bubble, 255);
    block_on(core.update_settings(json!({"clipboard": {"feedback": {"copySound": false}}})))
        .unwrap();
    copy_in(&core, text("sound disabled again"));
    assert_eq!(
        *fixture.platform.played_sounds.lock().unwrap(),
        [
            (CopySoundTone::Chirp, 80),
            (CopySoundTone::Classic, 0),
            (CopySoundTone::Tick, 100),
            (CopySoundTone::Chime, 25),
            (CopySoundTone::Bubble, 100),
        ]
    );
    assert_eq!(fixture.platform.sounds(), 5);
}

/// 同步计数器的当前值与某条记录的序号。
fn sync_numbers(core: &Core, id: &str) -> (i64, Option<i64>) {
    block_on(core.hop({
        let core = core.clone();
        let id = id.to_owned();
        async move {
            let pool = core.0.db.pool().await;
            let seq: Option<i64> =
                sqlx::query_scalar("SELECT sync_seq FROM clipboard_items WHERE id = ?")
                    .bind(&id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            Ok((crate::db::sync::sync_counter(&pool).await?, seq))
        }
    }))
    .unwrap()
}

#[test]
fn official_wetype_writes_are_recorded_without_a_sync_number() {
    let fixture = Fixture::new();
    let core = fixture.start();
    fixture.platform.set_frontmost(
        r"C:\Program Files\Tencent\WeType\3.0.3.11\wetype_server.exe",
        "wetype_server",
    );
    let relayed = copy_in(&core, text("sent from the phone")).unwrap();
    fixture
        .platform
        .set_frontmost("C:/Apps/Editor.exe", "Editor");
    let local = copy_in(&core, text("copied here")).unwrap();

    assert_eq!(sync_numbers(&core, &relayed).1, None);
    assert_eq!(sync_numbers(&core, &local), (1, Some(1)));
}

#[test]
fn one_copy_takes_one_sync_number() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(json!({"clipboard": {"feedback": {"copySound": true}}})))
        .unwrap();
    let mut repeats = RepeatFilter::new(Duration::from_secs(60));

    // .NET 的 Clipboard.SetText 这类写法：一次复制，两次剪贴板通知。
    let first = notify_in(&core, text("copied once"), &mut repeats).unwrap();
    assert_eq!(notify_in(&core, text("copied once"), &mut repeats), None);
    assert_eq!(sync_numbers(&core, &first), (1, Some(1)));
    assert_eq!(use_count(&core, &first), 1);
    assert_eq!(fixture.platform.sounds(), 1);

    let other = notify_in(&core, text("something else"), &mut repeats).unwrap();
    assert_eq!(sync_numbers(&core, &other), (2, Some(2)));

    // 中间复制过别的内容，再复制一次是真的再次复制：重新编号。
    assert_eq!(
        notify_in(&core, text("copied once"), &mut repeats),
        Some(first.clone())
    );
    assert_eq!(sync_numbers(&core, &first), (3, Some(3)));
    assert_eq!(use_count(&core, &first), 2);
    assert_eq!(fixture.platform.sounds(), 3);
}

#[test]
fn writing_back_a_just_copied_record_still_consumes_the_writeback_guard() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let mut repeats = RepeatFilter::new(Duration::from_secs(60));

    let id = notify_in(&core, text("pasted right back"), &mut repeats).unwrap();
    block_on(core.copy_item(&id, false)).unwrap();
    let state = fixture.clipboard.snapshot();
    // 写回的通知既是自身写回，也是刚才那次复制的「重复」。
    assert_eq!(notify_in(&core, state.clone(), &mut repeats), None);

    // 过了合并窗口再复制同样的内容，是真的复制：写回登记已经消费掉，不会把它吞掉。
    assert_eq!(copy_in(&core, state), Some(id));
}

#[test]
fn capture_skips_excluded_apps_self_writes_and_pauses() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(
        json!({"clipboard": {"filters": {"excludedAppIds": ["C:/Apps/Vault.exe"]}}}),
    ))
    .unwrap();

    fixture.platform.set_frontmost("C:/Apps/Vault.exe", "Vault");
    assert_eq!(copy_in(&core, text("hunter2 secret")), None);

    fixture
        .platform
        .set_frontmost("C:/Apps/Editor.exe", "Editor");
    core.set_capture_paused(true);
    assert_eq!(copy_in(&core, text("while paused")), None);
    core.set_capture_paused(false);

    // 自己写回的内容被回环抑制吞掉一次；再复制一次同样的内容就是用户的真实复制。
    let id = copy_in(&core, text("self writeback content")).unwrap();
    block_on(core.copy_item(&id, false)).unwrap();
    let state = fixture.clipboard.snapshot();
    assert_eq!(copy_in(&core, state.clone()), None);
    assert_eq!(copy_in(&core, state), Some(id));
}

/// 密码管理器等带「不要记录」标记的复制默认不入库；不带标记、或关掉这个设置时照常收录。
#[test]
fn capture_skips_copies_marked_as_excluded() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let marked = MemoryState {
        excluded: true,
        ..text("hunter2")
    };

    assert_eq!(copy_in(&core, marked.clone()), None);
    let id = copy_in(&core, text("hunter2"));
    assert!(id.is_some());

    block_on(core.update_settings(json!({"clipboard": {"capture": {"skipMarked": false}}})))
        .unwrap();
    assert_eq!(copy_in(&core, marked), id);
}

#[test]
fn local_captures_auto_group_by_first_enabled_app_match() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Work".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    let old = r"C:\Apps\Editor\app-1.0.0\Editor.exe";
    let new = r"C:\Apps\Editor\app-2.0.0\Editor.exe";
    block_on(core.update_settings(json!({"clipboard": {"autoGroupRules": [
        {"id": "disabled", "enabled": false, "groupId": "missing", "appIds": [old, "disabled.app"]},
        {"id": "first", "groupId": group.id, "appIds": [old]},
        {"id": "later", "groupId": "missing", "appIds": [old]}
    ]}})))
    .unwrap();
    fixture.take_events();

    for (app, content, expected) in [
        (old, "matching", Some(group.id.clone())),
        (new, "new version", Some(group.id.clone())),
        ("other.app", "nonmatching", None),
        ("disabled.app", "disabled", None),
    ] {
        fixture.platform.set_frontmost(app, "Test app");
        let id = copy_in(&core, text(content)).unwrap();
        assert!(fixture.take_events().iter().any(|event| matches!(
            event,
            CoreEvent::ClipboardUpserted { group_id, .. } if *group_id == expected
        )));
        assert_eq!(
            block_on(core.find_item(&id)).unwrap().unwrap().group_id,
            expected
        );
    }

    fixture.platform.set_frontmost(new, "Editor");
    ClipboardBackend::set_text(&fixture.clipboard, "manual grouped read".to_owned()).unwrap();
    let manual = block_on(core.read_clipboard_now()).unwrap().unwrap();
    assert_eq!(
        block_on(core.find_item(&manual.id))
            .unwrap()
            .unwrap()
            .group_id,
        Some(group.id)
    );
}

/// 截图工具名单只改图片的来源：文字、没列入的应用、光标下认不出程序时都照旧；
/// 自动分组仍按截图工具判断。
#[test]
fn listed_screenshot_tools_credit_images_to_the_app_under_the_cursor() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Shots".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    let (tool, target) = ("C:/Apps/Shot.exe", "C:/Apps/Browser.exe");
    fixture.platform.set_frontmost(target, "Browser");
    let browser = fixture.platform.frontmost.lock().unwrap().clone();
    *fixture.platform.under_cursor.lock().unwrap() = browser;
    fixture.platform.set_frontmost(tool, "Shot");
    let png = |size| MemoryState {
        png: Some(sample_png(size, size)),
        ..MemoryState::default()
    };
    let captured = |state| {
        let id = copy_in(&core, state).unwrap();
        let item = block_on(core.find_item(&id)).unwrap().unwrap();
        (item.source_app_id.unwrap(), item.group_id)
    };

    // 名单默认是空的。
    assert_eq!(captured(png(2)), (tool.to_owned(), None));

    block_on(core.update_settings(json!({"clipboard": {
        "capture": {"screenshotAppIds": [tool]},
        "autoGroupRules": [
            {"id": "browser", "groupId": "missing", "appIds": [target]},
            {"id": "shots", "groupId": group.id, "appIds": [tool]}
        ]
    }})))
    .unwrap();
    assert_eq!(
        captured(png(3)),
        (target.to_owned(), Some(group.id.clone()))
    );
    assert_eq!(
        captured(text("recognized")),
        (tool.to_owned(), Some(group.id.clone()))
    );

    *fixture.platform.under_cursor.lock().unwrap() = None;
    assert_eq!(captured(png(4)), (tool.to_owned(), Some(group.id)));
}

#[test]
fn recopy_auto_groups_only_ungrouped_items_and_notifies_effective_id() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let groups = ["Automatic", "Chosen"].map(|name| {
        block_on(core.create_group(ClipboardGroupInput {
            name: name.to_owned(),
            icon: String::new(),
            is_hidden: false,
        }))
        .unwrap()
    });
    fixture.platform.set_frontmost("other.app", "Other");
    let ungrouped = copy_in(&core, text("initially ungrouped")).unwrap();
    let chosen = copy_in(&core, text("user grouped")).unwrap();
    block_on(core.set_item_group(&chosen, &groups[1].id)).unwrap();
    block_on(
        core.update_settings(json!({"clipboard": {"autoGroupRules": [
            {"id": "editor", "groupId": groups[0].id, "appIds": ["editor.app"]}
        ]}})),
    )
    .unwrap();
    fixture.platform.set_frontmost("editor.app", "Editor");
    fixture.take_events();

    for (content, id, expected_group) in [
        ("initially ungrouped", &ungrouped, &groups[0].id),
        ("user grouped", &chosen, &groups[1].id),
    ] {
        assert_eq!(copy_in(&core, text(content)).as_ref(), Some(id));
        let stored = block_on(core.find_item(id)).unwrap().unwrap();
        assert_eq!(stored.group_id.as_ref(), Some(expected_group));
        assert_eq!(stored.use_count, 2);
        let events = fixture.take_events();
        assert!(events.iter().any(|event| matches!(
            event,
            CoreEvent::ClipboardUpserted { id: event_id, deduplicated: true, .. }
                if event_id == id
        )));
        let refreshed = block_on(core.list_item(id)).unwrap().unwrap();
        assert_eq!(refreshed.item.group_id.as_ref(), Some(expected_group));
    }
}

#[test]
fn stale_auto_group_rule_keeps_new_and_recopied_content_ungrouped() {
    let fixture = Fixture::new();
    let core = fixture.start();
    fixture.platform.set_frontmost("editor.app", "Editor");
    let existing = copy_in(&core, text("existing content")).unwrap();
    block_on(
        core.update_settings(json!({"clipboard": {"autoGroupRules": [
            {"id": "stale", "groupId": "missing-group", "appIds": ["editor.app"]}
        ]}})),
    )
    .unwrap();

    let new = copy_in(&core, text("new content")).unwrap();
    assert_eq!(
        copy_in(&core, text("existing content")),
        Some(existing.clone())
    );
    for (id, content, count) in [(new, "new content", 1), (existing, "existing content", 2)] {
        let stored = block_on(core.find_item(&id)).unwrap().unwrap();
        assert_eq!(stored.content, content);
        assert_eq!(stored.group_id, None);
        assert_eq!(stored.use_count, count);
    }
}

#[test]
fn delete_group_removes_targeting_rules_and_persists_settings_event() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Delete me".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    block_on(
        core.update_settings(json!({"clipboard": {"autoGroupRules": [
            {"id": "remove-enabled", "groupId": group.id, "appIds": ["editor.app"]},
            {"id": "keep", "groupId": "another-group", "appIds": ["terminal.app"]},
            {"id": "remove-disabled", "enabled": false, "groupId": group.id, "appIds": []}
        ]}})),
    )
    .unwrap();
    fixture.platform.set_frontmost("editor.app", "Editor");
    let item = copy_in(&core, text("keep when group deleted")).unwrap();
    fixture.take_events();

    block_on(core.delete_group(&group.id)).unwrap();
    let rules = core.settings().clipboard.auto_group_rules;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, "keep");
    assert_eq!(
        block_on(core.find_item(&item)).unwrap().unwrap().group_id,
        None
    );
    let saved = crate::settings::SettingsStore::new(&fixture.paths, None).unwrap();
    assert_eq!(saved.snapshot().clipboard.auto_group_rules, rules);
    let events = fixture.take_events();
    assert!(events
        .iter()
        .any(|event| matches!(event, CoreEvent::GroupsUpdated)));
    assert!(events.iter().any(|event| matches!(
        event,
        CoreEvent::SettingsUpdated { settings, delta }
            if settings.clipboard.auto_group_rules == rules
                && delta.touches("clipboard.autoGroupRules")
    )));
}

/// 勾选时存下的是商店应用旧版本的路径；应用升级换了包目录后，新版本复制的内容照样不入库。
#[test]
fn capture_skips_later_versions_of_excluded_apps() {
    let old = r"C:\Program Files\WindowsApps\Claude_2.19675.0.0_x64__pzs8sxrjxfjjc\app\claude.exe";
    let new = r"C:\Program Files\WindowsApps\Claude_2.19675.1.0_x64__pzs8sxrjxfjjc\app\claude.exe";
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(json!({"clipboard": {"filters": {"excludedAppIds": [old]}}})))
        .unwrap();

    fixture.platform.set_frontmost(new, "claude");
    assert_eq!(copy_in(&core, text("from the updated app")), None);

    fixture.platform.set_frontmost(
        r"C:\Program Files\WindowsApps\OpenAI.Codex_26.930.3930.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe",
        "ChatGPT",
    );
    assert!(copy_in(&core, text("from another store app")).is_some());
    assert_eq!(core.settings().clipboard.filters.excluded_app_ids, [old]);
}

#[test]
fn captured_images_store_the_origin_and_thumbnail_lazily() {
    let fixture = Fixture::new();
    let core = fixture.start();

    let id = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(40, 24)),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let item = block_on(core.find_item(&id)).unwrap().unwrap();

    assert_eq!(item.kind, ClipboardKind::Image);
    assert_eq!((item.width, item.height), (Some(40), Some(24)));
    assert!(core.image_origin_path(&item.content).unwrap().is_file());
    assert!(!core.image_store().thumbnail_path(&item.content).exists());
    assert!(block_on(core.ensure_thumbnail(&item.content))
        .unwrap()
        .is_file());
}

/// WPS 多选几张图复制时剪贴板上的位图只是一张合成图，各张图在它的私有格式里：
/// 随图保存，粘回时一起放上去；删记录时一起删，合计超过图片上限时只存图。
#[test]
fn images_keep_the_source_apps_private_formats_for_paste_back() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let format = |name: &str, data: &[u8]| PrivateFormat {
        name: name.to_owned(),
        data: data.to_vec(),
    };
    let wps = format("Kingsoft WPS 9.0 Format", b"two pictures");

    let id = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(40, 24)),
            formats: vec![
                format("DataObject", b"ole"),
                wps.clone(),
                format("GIF", b"composite"),
            ],
            ..MemoryState::default()
        },
    )
    .unwrap();
    let file = block_on(core.find_item(&id)).unwrap().unwrap().content;
    let sidecar = core.image_store().formats_path(&file);
    assert!(sidecar.is_file());
    block_on(core.clean_resource_cache()).unwrap();
    assert!(sidecar.is_file());

    block_on(core.copy_item(&id, false)).unwrap();
    assert_eq!(fixture.clipboard.snapshot().formats, [wps]);
    assert!(copy_in(&core, fixture.clipboard.snapshot()).is_none());

    block_on(core.delete_item(&id)).unwrap();
    assert!(!sidecar.exists());

    block_on(core.update_settings(json!({"clipboard": {"capture": {"maxImageMb": 1}}}))).unwrap();
    let id = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(41, 24)),
            formats: vec![format("Kingsoft WPS 9.0 Format", &[0; 1024 * 1024])],
            ..MemoryState::default()
        },
    )
    .unwrap();
    let file = block_on(core.find_item(&id)).unwrap().unwrap().content;
    assert!(core.image_origin_path(&file).unwrap().is_file());
    assert!(!core.image_store().formats_path(&file).exists());
}

#[test]
fn read_clipboard_now_captures_and_dedups() {
    let fixture = Fixture::new();
    let core = fixture.start();

    assert!(block_on(core.read_clipboard_now()).unwrap().is_none());

    ClipboardBackend::set_text(&fixture.clipboard, "manual read".to_owned()).unwrap();
    let first = block_on(core.read_clipboard_now()).unwrap().unwrap();
    let second = block_on(core.read_clipboard_now()).unwrap().unwrap();

    assert!(!first.deduplicated);
    assert!(second.deduplicated);
    assert_eq!(first.id, second.id);
    assert_eq!(first.item.content, "manual read");
}

#[test]
fn copy_and_paste_follow_plain_text_settings_and_reuse() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(
        &core,
        MemoryState {
            text: Some("Hello World".to_owned()),
            html: Some("<b>Hello</b> World".to_owned()),
            ..MemoryState::default()
        },
    )
    .unwrap();
    fixture.take_events();

    let outcome = block_on(core.copy_item(&id, false)).unwrap();
    assert!(!outcome.hide_window);
    assert_eq!(
        fixture.clipboard.snapshot(),
        MemoryState {
            text: Some("Hello World".to_owned()),
            html: Some(html_read_back("<b>Hello</b> World")),
            ..MemoryState::default()
        }
    );
    // 默认不计复用：次数不变、不发入库事件，只记下最后使用时间。
    // 后台清理随时可能发出 CleanupStatus，所以只看入库事件。
    assert_eq!(use_count(&core, &id), 1);
    assert!(!fixture
        .take_events()
        .iter()
        .any(|event| matches!(event, CoreEvent::ClipboardUpserted { .. })));

    block_on(core.update_settings(json!({"clipboard": {"content": {
        "pastePlain": true, "updateOnReuse": true, "copyThenHideWindow": true
    }}})))
    .unwrap();
    fixture.take_events();

    block_on(core.prepare_paste(&id, false)).unwrap();
    assert_eq!(
        fixture.clipboard.snapshot(),
        MemoryState {
            text: Some("Hello World".to_owned()),
            ..MemoryState::default()
        }
    );
    assert_eq!(use_count(&core, &id), 2);
    assert!(fixture.take_events().iter().any(|event| matches!(
        event,
        CoreEvent::ClipboardUpserted {
            deduplicated: true,
            ..
        }
    )));

    assert!(block_on(core.copy_item(&id, false)).unwrap().hide_window);
    assert!(block_on(core.copy_item("missing", false)).is_err());
}

#[test]
fn text_selection_joins_in_list_order_using_full_plain_text() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let mut ids = Vec::new();
    let mut plain_texts = std::collections::HashMap::new();
    for state in [
        text("plain"),
        text("https://example.com"),
        text("test@example.com"),
        text("#123456"),
        text("C:\\fixture.txt"),
        MemoryState {
            text: Some("HTML plain text".repeat(100)),
            html: Some("<b>HTML plain text</b>".repeat(100)),
            ..Default::default()
        },
        MemoryState {
            text: Some("RTF plain text".into()),
            rtf: Some("{\\rtf1 RTF plain text}".into()),
            ..Default::default()
        },
    ] {
        let plain = state.text.clone().unwrap();
        let id = copy_in(&core, state).unwrap();
        plain_texts.insert(id.clone(), plain);
        ids.push(id);
    }
    block_on(core.toggle_pinned(&ids[0])).unwrap();
    block_on(core.update_settings(json!({"clipboard": {"content": {
        "updateOnReuse": true, "copyThenHideWindow": true
    }}})))
    .unwrap();
    block_on(core.hop({
        let core = core.clone();
        let id = ids[0].clone();
        async move {
            sqlx::query("UPDATE clipboard_items SET is_sensitive = 1 WHERE id = ?")
                .bind(id)
                .execute(&core.0.db.pool().await)
                .await
                .unwrap();
            Ok(())
        }
    }))
    .unwrap();
    let query = ClipboardItemQuery {
        limit: 1,
        offset: 1,
        ..Default::default()
    };
    let refs = block_on(core.list_item_refs(query.clone())).unwrap();
    let expected = refs
        .iter()
        .map(|item| plain_texts[&item.id].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let reversed = refs.iter().rev().map(|item| item.id.clone()).collect();

    let outcome = block_on(core.copy_selection(reversed, query, false, false))
        .unwrap()
        .unwrap();
    assert!(outcome.hide_window);
    assert_eq!(fixture.clipboard.snapshot(), text(&expected));
    assert!(core
        .writeback_guard()
        .should_skip(&crate::db::items::content_hash(
            ClipboardKind::Text,
            &expected
        )));
    for id in ids {
        assert_eq!(use_count(&core, &id), 2);
    }
}

#[test]
fn merged_text_follows_list_order_or_its_reverse_and_saves_as_a_new_record() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let ids: Vec<String> = ["one", "two", "three"]
        .into_iter()
        .map(|value| copy_in(&core, text(value)).unwrap())
        .collect();
    let query = ClipboardItemQuery::default();
    let refs = block_on(core.list_item_refs(query.clone())).unwrap();
    let in_list_order = refs
        .iter()
        .map(|item| block_on(core.find_item(&item.id)).unwrap().unwrap().content)
        .collect::<Vec<_>>();

    let forward = block_on(core.merge_selected_text(ids.clone(), query.clone(), false)).unwrap();
    assert_eq!(forward.1, 0);
    let forward = forward.0;
    let reversed = block_on(core.merge_selected_text(ids.clone(), query.clone(), true))
        .unwrap()
        .0;
    assert_eq!(forward, in_list_order.join("\n"));
    assert_eq!(
        reversed,
        in_list_order
            .iter()
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(block_on(core.merge_selected_text(ids[..1].to_vec(), query, false)).is_err());

    let before = block_on(core.list_item_refs(ClipboardItemQuery::default()))
        .unwrap()
        .len();
    let created = block_on(core.create_text_item(forward.clone())).unwrap();
    assert_eq!(
        block_on(core.find_item(&created)).unwrap().unwrap().content,
        forward
    );
    let after = block_on(core.list_item_refs(ClipboardItemQuery::default()))
        .unwrap()
        .len();
    assert_eq!(after, before + 1);
    for id in &ids {
        assert!(block_on(core.find_item(id)).unwrap().is_some());
    }
    assert!(block_on(core.create_text_item(" \n".into())).is_err());
}

#[test]
fn merged_text_ignores_non_text_items_when_two_texts_remain() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let one = copy_in(&core, text("one")).unwrap();
    let files = copy_in(
        &core,
        MemoryState {
            files: Some(vec!["C:/missing.txt".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    let two = copy_in(&core, text("two")).unwrap();
    let query = ClipboardItemQuery::default();

    let (merged, ignored) = block_on(core.merge_selected_text(
        vec![one.clone(), files.clone(), two.clone()],
        query.clone(),
        true,
    ))
    .unwrap();
    assert_eq!(merged, "one\ntwo");
    assert_eq!(ignored, 1);

    let error = block_on(core.merge_selected_text(vec![one, files], query, false)).unwrap_err();
    assert!(matches!(error, crate::error::AppError::Clipboard(_)));
}
#[test]
fn selection_of_images_and_files_becomes_one_file_list() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    let file = file.to_string_lossy().into_owned();
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(2, 2)),
            ..Default::default()
        },
    )
    .unwrap();
    let files = copy_in(
        &core,
        MemoryState {
            files: Some(vec![file.clone(), "C:/missing.txt".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    let source = block_on(core.prepare_image_save(&image))
        .unwrap()
        .source
        .to_string_lossy()
        .into_owned();
    let expected: Vec<String> = block_on(core.list_item_refs(ClipboardItemQuery::default()))
        .unwrap()
        .into_iter()
        .map(|item| {
            if item.id == image {
                source.clone()
            } else {
                file.clone()
            }
        })
        .collect();

    assert!(block_on(core.copy_selection(
        vec![image.clone(), files.clone()],
        ClipboardItemQuery::default(),
        false,
        false,
    ))
    .unwrap()
    .is_some());
    assert_eq!(
        fixture.clipboard.snapshot(),
        MemoryState {
            files: Some(expected),
            ..Default::default()
        }
    );
    assert!(copy_in(&core, fixture.clipboard.snapshot()).is_none());
}

#[test]
fn file_selection_can_write_paths_without_changing_ordinary_copy() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let dir = tempfile::tempdir().unwrap();
    let mut ids = Vec::new();
    for name in ["first.txt", "second.txt"] {
        let path = dir.path().join(name);
        std::fs::write(&path, name).unwrap();
        ids.push(
            copy_in(
                &core,
                MemoryState {
                    files: Some(vec![path.to_string_lossy().into_owned()]),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
    }
    let query = ClipboardItemQuery::default();
    let paths: Vec<String> = block_on(core.list_item_refs(query.clone()))
        .unwrap()
        .iter()
        .map(|item| block_on(core.find_item(&item.id)).unwrap().unwrap().content)
        .collect();

    block_on(core.copy_selection(ids.clone(), query.clone(), true, false)).unwrap();
    assert_eq!(fixture.clipboard.snapshot(), text(&paths.join("\n")));
    assert!(copy_in(&core, fixture.clipboard.snapshot()).is_none());

    block_on(core.copy_selection(ids, query, false, false)).unwrap();
    assert_eq!(
        fixture.clipboard.snapshot(),
        MemoryState {
            files: Some(paths),
            ..Default::default()
        }
    );
}

// 开着「粘贴文件为路径」：聊天目录里的文件默认粘贴文件本身，显式纯文本粘贴仍给路径；别处的文件照设置给路径。
#[test]
fn chat_files_paste_as_files_despite_the_path_setting() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(json!({"clipboard": {"content": {
        "pasteFilesAsPath": true
    }}})))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let add = |folder: &str, name: &str| {
        let folder = dir.path().join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        std::fs::write(&path, name).unwrap();
        let path = path.to_string_lossy().into_owned();
        let files = MemoryState {
            files: Some(vec![path.clone()]),
            ..Default::default()
        };
        (copy_in(&core, files.clone()).unwrap(), path, files)
    };
    let (wechat, wechat_path, wechat_files) = add("xwechat_files/wxid_x/msg/video", "a.mp4");
    let (qq, _, qq_files) = add("Tencent Files/10000/nt_qq/nt_data/Video", "b.mp4");
    let (other, other_path, _) = add("Videos", "c.mp4");

    block_on(core.prepare_paste(&wechat, false)).unwrap();
    assert_eq!(fixture.clipboard.snapshot(), wechat_files);
    block_on(core.prepare_paste(&qq, false)).unwrap();
    assert_eq!(fixture.clipboard.snapshot(), qq_files);
    block_on(core.prepare_paste(&wechat, true)).unwrap();
    assert_eq!(fixture.clipboard.snapshot(), text(&wechat_path));
    block_on(core.prepare_paste(&other, false)).unwrap();
    assert_eq!(fixture.clipboard.snapshot(), text(&other_path));

    let paste = |ids: [&String; 2]| {
        let ids = ids.map(String::clone).to_vec();
        block_on(core.copy_selection(ids, ClipboardItemQuery::default(), false, true)).unwrap();
        fixture.clipboard.snapshot()
    };
    assert_eq!(paste([&wechat, &qq]).files.unwrap().len(), 2);
    assert!(paste([&wechat, &other]).files.is_none());
}

#[test]
fn mixed_selection_is_refused_without_writing() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let first = copy_in(&core, text("first")).unwrap();
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(2, 2)),
            ..Default::default()
        },
    )
    .unwrap();
    fixture.clipboard.set_text("unchanged".into()).unwrap();

    assert!(block_on(core.copy_selection(
        vec![first, image.clone()],
        ClipboardItemQuery::default(),
        false,
        false
    ))
    .is_err());
    assert_eq!(fixture.clipboard.snapshot(), text("unchanged"));
    assert_eq!(use_count(&core, &image), 1);
}

#[test]
fn paste_image_as_file_uses_original_and_suppresses_writeback() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let png = sample_png(3, 3);
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(png.clone()),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let source = block_on(core.prepare_image_save(&image)).unwrap().source;
    block_on(core.update_settings(json!({"clipboard": {"content": {
        "pasteFilesAsPath": true, "updateOnReuse": true
    }}})))
    .unwrap();

    block_on(core.prepare_paste_image_as_file(&image)).unwrap();
    assert_eq!(
        fixture.clipboard.snapshot(),
        MemoryState {
            files: Some(vec![source.to_string_lossy().into_owned()]),
            ..MemoryState::default()
        }
    );
    assert_eq!(std::fs::read(&source).unwrap(), png);
    assert_eq!(use_count(&core, &image), 2);
    assert!(copy_in(&core, fixture.clipboard.snapshot()).is_none());

    let text_id = copy_in(&core, text("not an image")).unwrap();
    for (id, message) in [
        (&text_id, "selected item is not an image"),
        (&image, "image file does not exist"),
    ] {
        if id == &image {
            std::fs::remove_file(&source).unwrap();
        }
        let before = fixture.clipboard.snapshot();
        let error = block_on(core.prepare_paste_image_as_file(id)).unwrap_err();
        assert!(matches!(error, crate::AppError::Clipboard(ref value) if value == message));
        assert_eq!(fixture.clipboard.snapshot(), before);
    }
}

#[test]
fn fragments_and_word_split_follow_the_record() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(&core, text("订单 20260924 已发货")).unwrap();

    block_on(core.copy_fragment(
        &id,
        ClipboardFragment::Snippet {
            text: "20260924".to_owned(),
        },
    ))
    .unwrap();
    assert_eq!(
        fixture.clipboard.snapshot().text.as_deref(),
        Some("20260924")
    );

    block_on(core.prepare_paste_fragment(
        &id,
        ClipboardFragment::Words {
            indices: vec![0, 1],
        },
    ))
    .unwrap();
    assert_eq!(fixture.clipboard.snapshot().text.as_deref(), Some("订单"));

    let err = block_on(core.copy_fragment(
        &id,
        ClipboardFragment::Snippet {
            text: "不存在".to_owned(),
        },
    ))
    .unwrap_err();
    assert_eq!(err.to_string(), "所选内容已不在这条记录中");

    let split = block_on(core.split_item(&id)).unwrap();
    assert_eq!(split.tokens[0].text, "订");

    let secret = copy_in(&core, text("sk-abcdefghijklmnopqrstuvwxyzABCDE1234567890")).unwrap();
    assert_eq!(
        block_on(core.split_item(&secret)).unwrap_err().to_string(),
        "敏感内容已脱敏显示，不能拆词"
    );
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(2, 2)),
            ..MemoryState::default()
        },
    )
    .unwrap();
    assert_eq!(
        block_on(core.split_item(&image)).unwrap_err().to_string(),
        "只有文本记录可以拆词"
    );
}

#[test]
fn quick_paste_writes_the_nth_record_once_at_a_time() {
    let fixture = Fixture::new();
    let core = fixture.start();
    copy_in(&core, text("older")).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    let newest = copy_in(&core, text("newest")).unwrap();

    let ticket = block_on(core.prepare_quick_paste(0)).unwrap().unwrap();
    assert_eq!(ticket.item_id, newest);
    assert_eq!(fixture.clipboard.snapshot().text.as_deref(), Some("newest"));
    // 上一次还没粘完：新的触发直接忽略。
    assert!(block_on(core.prepare_quick_paste(1)).unwrap().is_none());

    drop(ticket);
    let second = block_on(core.prepare_quick_paste(1)).unwrap().unwrap();
    assert_eq!(fixture.clipboard.snapshot().text.as_deref(), Some("older"));
    drop(second);

    assert!(block_on(core.prepare_quick_paste(9)).unwrap().is_none());
    assert!(block_on(core.prepare_quick_paste(0)).unwrap().is_some());
}

#[test]
fn quick_paste_respects_hidden_favorites_in_all() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let visible = copy_in(&core, text("visible")).unwrap();
    let favorite = copy_in(&core, text("favorite")).unwrap();
    block_on(core.toggle_favorite(&favorite)).unwrap();
    block_on(core.toggle_pinned(&favorite)).unwrap();
    block_on(core.update_settings(json!({"clipboard": {"content": {"hideFavoritesInAll": true}}})))
        .unwrap();

    let ticket = block_on(core.prepare_quick_paste(0)).unwrap().unwrap();
    assert_eq!(ticket.item_id, visible);
    assert_eq!(
        fixture.clipboard.snapshot().text.as_deref(),
        Some("visible")
    );
    drop(ticket);
    assert!(block_on(core.prepare_quick_paste(1)).unwrap().is_none());

    block_on(
        core.update_settings(json!({"clipboard": {"content": {"hideFavoritesInAll": false}}})),
    )
    .unwrap();
    let ticket = block_on(core.prepare_quick_paste(0)).unwrap().unwrap();
    assert_eq!(ticket.item_id, favorite);
    drop(ticket);
    block_on(core.shutdown()).unwrap();
}

#[test]
fn switching_walks_the_history_without_reordering_it() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(json!({"clipboard": {"content": {
        "updateOnReuse": true, "sort": "updatedAtDesc"
    }}})))
    .unwrap();
    assert!(block_on(core.switch_clipboard(1, 3)).unwrap().is_none());

    for value in ["one", "two", "three", "four"] {
        copy_in(&core, text(value)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    let switch = |step| {
        let outcome = block_on(core.switch_clipboard(step, 3)).unwrap().unwrap();
        let rows: Vec<_> = outcome
            .rows
            .iter()
            .map(|row| row.item.summary.clone().unwrap())
            .collect();
        let written = fixture.clipboard.snapshot().text.unwrap();
        assert_eq!(rows[outcome.selected], written);
        (written, rows)
    };

    assert_eq!(switch(1).0, "three");
    let (written, rows) = switch(1);
    assert_eq!(written, "two");
    assert_eq!(rows, ["three", "two", "one"]);
    // 到头停住，再往回走一条。
    assert_eq!(switch(5).0, "one");
    assert_eq!(switch(-1).0, "two");
    assert_eq!(switch(-9).0, "four");

    // 新复制的内容重新成为起点。
    switch(2);
    copy_in(&core, text("five")).unwrap();
    assert_eq!(switch(1).0, "four");
}

#[test]
fn notes_marks_and_groups() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(&core, text("group me")).unwrap();

    assert!(block_on(core.toggle_favorite(&id)).unwrap());
    assert!(!block_on(core.toggle_favorite(&id)).unwrap());
    assert!(block_on(core.toggle_pinned(&id)).unwrap());

    let note = block_on(core.update_note(&id, Some("  记一下 ".to_owned()))).unwrap();
    assert_eq!(note.note.as_deref(), Some("记一下"));
    assert!(!note.auto_favorited);
    block_on(core.update_settings(json!({"clipboard": {"content": {"autoFavorite": true}}})))
        .unwrap();
    assert!(
        block_on(core.update_note(&id, Some("再记".to_owned())))
            .unwrap()
            .auto_favorited
    );
    assert!(block_on(core.find_item(&id)).unwrap().unwrap().is_favorite);
    assert_eq!(
        block_on(core.update_note(&id, Some("   ".to_owned())))
            .unwrap()
            .note,
        None
    );

    fixture.take_events();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: " 工作 ".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    assert_eq!(group.name, "工作");
    assert_eq!(group.icon, super::DEFAULT_CLIPBOARD_GROUP_ICON);
    assert!(block_on(core.set_item_group(&id, "nope")).is_err());
    block_on(core.set_item_group(&id, &group.id)).unwrap();
    assert_eq!(
        block_on(core.find_item(&id)).unwrap().unwrap().group_id,
        Some(group.id.clone())
    );

    block_on(core.update_group(
        &group.id,
        ClipboardGroupInput {
            name: "Work".to_owned(),
            icon: "i-lets-icons:star".to_owned(),
            is_hidden: false,
        },
    ))
    .unwrap();
    block_on(core.update_groups_layout(ClipboardGroupLayoutInput {
        order: vec![group.id.clone()],
        visible_ids: Vec::new(),
    }))
    .unwrap();
    let groups = block_on(core.list_groups()).unwrap();
    assert_eq!(groups[0].name, "Work");
    assert!(groups[0].is_hidden);
    block_on(core.delete_group(&group.id)).unwrap();
    assert_eq!(
        block_on(core.find_item(&id)).unwrap().unwrap().group_id,
        None
    );

    let updates = fixture
        .take_events()
        .iter()
        .filter(|event| matches!(event, CoreEvent::GroupsUpdated))
        .count();
    assert_eq!(updates, 4);

    let svg = fixture.root().join("icon.svg");
    std::fs::write(&svg, "<svg><path d='M0 0'/></svg>").unwrap();
    assert!(core.import_group_svg(&svg).is_ok());
    std::fs::write(&svg, "<svg><script/></svg>").unwrap();
    assert!(core.import_group_svg(&svg).is_err());
    assert!(core
        .import_group_svg(&fixture.root().join("icon.png"))
        .is_err());
}

#[test]
fn deletes_remove_image_files_and_clears_notify() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(8, 8)),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let file = block_on(core.find_item(&image)).unwrap().unwrap().content;
    let origin = core.image_origin_path(&file).unwrap();
    let kept = copy_in(&core, text("favorite")).unwrap();
    block_on(core.toggle_favorite(&kept)).unwrap();
    let a = copy_in(&core, text("a")).unwrap();
    let b = copy_in(&core, text("b")).unwrap();

    let refs = block_on(core.list_item_refs(ClipboardItemQuery::default())).unwrap();
    assert_eq!(refs.len(), 4);
    assert!(refs.iter().any(|r| r.id == kept && r.is_favorite));

    block_on(core.delete_item(&image)).unwrap();
    assert!(!origin.exists());
    assert_eq!(
        block_on(core.delete_items(vec![a, "missing".to_owned()], true, true)).unwrap(),
        1
    );

    fixture.take_events();
    assert_eq!(block_on(core.clear_items(false, false)).unwrap(), 1);
    assert!(block_on(core.find_item(&b)).unwrap().is_none());
    assert!(block_on(core.find_item(&kept)).unwrap().is_some());
    assert!(fixture
        .take_events()
        .iter()
        .any(|event| matches!(event, CoreEvent::ClipboardCleaned { removed: 1 })));

    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(9, 9)),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let origin = core
        .image_origin_path(&block_on(core.find_item(&image)).unwrap().unwrap().content)
        .unwrap();
    assert_eq!(
        block_on(core.clear_items_in_scope(ClearScope::Category {
            category: ContentCategory::Image
        }))
        .unwrap(),
        1
    );
    assert!(!origin.exists());
}

#[test]
fn link_reveal_and_image_save_targets() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let url = copy_in(&core, text("www.example.com")).unwrap();
    let image = copy_in(
        &core,
        MemoryState {
            png: Some(sample_png(3, 3)),
            ..MemoryState::default()
        },
    )
    .unwrap();

    assert_eq!(
        block_on(core.link_target(&url, false)).unwrap().as_deref(),
        Some("https://www.example.com")
    );
    assert_eq!(
        block_on(core.reveal_target(&url)).unwrap().as_deref(),
        Some("www.example.com")
    );

    let save = block_on(core.prepare_image_save(&image)).unwrap();
    assert!(save.source.is_file());
    assert!(save.default_file_name.starts_with("KwikPaste-image-"));
    assert!(block_on(core.prepare_image_save(&url)).is_err());
}

#[test]
fn apps_list_merges_running_apps_and_manual_additions() {
    let fixture = Fixture::new();
    let core = fixture.start();
    fixture
        .platform
        .set_frontmost("C:/Apps/Editor.exe", "Editor");
    copy_in(&core, text("from editor")).unwrap();
    fixture
        .platform
        .running
        .lock()
        .unwrap()
        .push(crate::platform::ScannedApp {
            id: "C:/Apps/Browser.exe".to_owned(),
            name: "browser".to_owned(),
            path: None,
            platform: crate::db::models::Platform::Windows,
        });

    let apps = block_on(core.list_all_apps()).unwrap();
    let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
    assert_eq!(names, ["browser", "Editor"]);

    let added = block_on(core.add_app_from_path("C:/Tools/viewer.exe".into())).unwrap();
    assert_eq!(added.name, "viewer");
    assert!(block_on(core.add_app_from_path("C:/Tools/readme.txt".into())).is_err());

    let deleted = block_on(
        core.delete_unreferenced_apps(vec![added.id.clone(), "C:/Apps/Editor.exe".to_owned()]),
    )
    .unwrap();
    assert_eq!(deleted, [added.id]);
}

/// 复制的是单个图片文件：卡片按图片记录的规则给显示尺寸（读文件头）和已生成的缩略图；
/// 缩略图是缓存，清理缓存时整个清掉，之后照样能重建。
#[test]
fn single_image_file_records_preview_like_image_records() {
    use crate::presenter::{image_display_size, FilesPreviewKind};

    let fixture = Fixture::new();
    let core = fixture.start();
    let photo = fixture.root().join("photos").join("wide.png");
    std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
    std::fs::write(&photo, sample_png(900, 300)).unwrap();
    let photo_path = photo.to_string_lossy().into_owned();
    let id = copy_in(
        &core,
        MemoryState {
            files: Some(vec![photo_path.clone()]),
            ..MemoryState::default()
        },
    )
    .unwrap();
    let view = || block_on(core.list_item(&id)).unwrap().unwrap();

    let first = view();
    assert_eq!(
        first.files_preview_kind,
        Some(FilesPreviewKind::ImagePreview)
    );
    assert_eq!(
        first.image_display_size,
        Some(image_display_size(Some(900), Some(300), 64))
    );
    assert!(first.image_thumbnail_path.is_none());

    let thumb = block_on(core.ensure_file_thumbnail(&photo_path)).unwrap();
    assert!(thumb.is_file());
    assert_eq!(view().image_thumbnail_path.as_deref(), thumb.to_str());
    assert!(block_on(core.ensure_file_thumbnail("relative/wide.png")).is_err());
    assert!(block_on(core.ensure_file_thumbnail(&format!("{photo_path}.txt"))).is_err());

    let overview = block_on(core.storage_overview()).unwrap();
    assert_eq!(overview.reclaimable.files, 1);
    let cleaned = block_on(core.clean_resource_cache()).unwrap();
    assert_eq!(cleaned.removed_files, 1);
    assert!(!thumb.exists());
    assert!(view().image_thumbnail_path.is_none());
    assert_eq!(
        block_on(core.ensure_file_thumbnail(&photo_path)).unwrap(),
        thumb
    );
    block_on(core.shutdown()).unwrap();
}

/// 缓存清理绝不改历史，失效文件独立确认并在提交前重查磁盘与保护状态。
#[test]
fn cache_and_missing_files_are_separate_and_only_confirmed_items_can_be_removed() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let dir = fixture.root().join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let alive = dir.join("alive.txt");
    std::fs::write(&alive, b"x").unwrap();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let copy_files = |paths: Vec<String>| {
        copy_in(
            &core,
            MemoryState {
                files: Some(paths),
                ..MemoryState::default()
            },
        )
        .unwrap()
    };

    let all_gone = copy_files(vec![path("a.txt")]);
    let partly_gone = copy_files(vec![path("b.txt"), path("alive.txt")]);
    let favorite = copy_files(vec![path("c.txt")]);
    block_on(core.toggle_favorite(&favorite)).unwrap();

    let noted = copy_files(vec![path("noted.txt")]);
    let pinned = copy_files(vec![path("pinned.txt")]);
    let grouped = copy_files(vec![path("grouped.txt")]);
    let restored = copy_files(vec![path("back.txt")]);
    let changed = copy_files(vec![path("changed.txt")]);
    block_on(core.update_note(&noted, Some("keep".to_owned()))).unwrap();
    block_on(core.toggle_pinned(&pinned)).unwrap();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Docs".to_owned(),
        icon: String::new(),
        is_hidden: false,
    }))
    .unwrap();
    block_on(core.set_item_group(&grouped, &group.id)).unwrap();

    let exists = |id: &str| block_on(core.find_item(id)).unwrap().is_some();
    block_on(core.clean_resource_cache()).unwrap();
    assert!(exists(&all_gone));
    let preview = block_on(core.preview_missing_files()).unwrap();
    assert_eq!(preview.count(), 3);
    assert!(exists(&changed));
    std::fs::write(dir.join("back.txt"), b"restored").unwrap();
    block_on(core.update_note(&changed, Some("new note".to_owned()))).unwrap();
    let later = copy_files(vec![path("later.txt")]);

    assert_eq!(block_on(core.remove_missing_files(preview)).unwrap(), 1);
    assert!(!exists(&all_gone));
    for id in [
        &partly_gone,
        &favorite,
        &noted,
        &pinned,
        &grouped,
        &restored,
        &changed,
        &later,
    ] {
        assert!(exists(id));
    }
    assert_eq!(block_on(core.preview_missing_files()).unwrap().count(), 1);
    block_on(core.shutdown()).unwrap();
}

/// 图片扩展名的文件读不出图片头（没有读取权限、内容不是支持的格式）：按普通文件行显示，不画坏图。
#[test]
fn unreadable_image_file_records_preview_as_a_file_row() {
    use crate::presenter::FilesPreviewKind;

    let fixture = Fixture::new();
    let core = fixture.start();
    let photo = fixture.root().join("photos").join("broken.png");
    std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
    std::fs::write(&photo, b"not an image").unwrap();
    let id = copy_in(
        &core,
        MemoryState {
            files: Some(vec![photo.to_string_lossy().into_owned()]),
            ..MemoryState::default()
        },
    )
    .unwrap();

    let view = block_on(core.list_item(&id)).unwrap().unwrap();
    assert_eq!(view.files_preview_kind, Some(FilesPreviewKind::List));
    assert_eq!(view.image_display_size, None);
    block_on(core.shutdown()).unwrap();
}

/// 数据模型外的本地排序、最后使用时间和同步序号也必须原样保留。
fn edit_metadata(core: &Core, id: &str) -> (String, Option<i64>, Option<i64>, Option<i64>) {
    block_on(core.hop({
        let core = core.clone();
        let id = id.to_owned();
        async move {
            Ok(sqlx::query_as("SELECT last_used_at, sync_seq, pin_order, favorite_order FROM clipboard_items WHERE id = ?")
                .bind(id).fetch_one(&core.0.db.pool().await).await.unwrap())
        }
    })).unwrap()
}

#[test]
fn text_edit_rebuilds_content_and_search_without_changing_metadata() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(&core, text("oldneedle old record")).unwrap();
    let group = block_on(core.create_group(ClipboardGroupInput {
        name: "Edits".into(),
        icon: "folder".into(),
        is_hidden: false,
    }))
    .unwrap();
    block_on(core.set_item_group(&id, &group.id)).unwrap();
    block_on(core.update_note(&id, Some("kept note".into()))).unwrap();
    block_on(core.toggle_favorite(&id)).unwrap();
    block_on(core.toggle_pinned(&id)).unwrap();
    block_on(core.hop({
        let core = core.clone();
        let id = id.clone();
        async move {
            sqlx::query("UPDATE clipboard_items SET is_sensitive = 1 WHERE id = ?")
                .bind(id)
                .execute(&core.0.db.pool().await)
                .await
                .unwrap();
            Ok(())
        }
    }))
    .unwrap();
    let before = block_on(core.find_item(&id)).unwrap().unwrap();
    let metadata = edit_metadata(&core, &id);
    let sync = sync_numbers(&core, &id);
    fixture.take_events();
    // 编辑不是采集：禁用文本采集不能阻止修改现有记录。
    block_on(core.update_settings(json!({"clipboard": {"capture": {"text": false}}}))).unwrap();
    let content = "  https://example.com/newneedle\n";
    block_on(core.update_text_content(&id, content.to_owned())).unwrap();
    let after = block_on(core.find_item(&id)).unwrap().unwrap();
    assert_eq!(after.content, content);
    assert_eq!(
        after.content_hash,
        crate::db::items::content_hash(ClipboardKind::Text, content.trim())
    );
    assert_eq!(after.search_text.as_deref(), Some(content));
    assert_eq!(after.summary.as_deref(), Some(content.trim()));
    assert_eq!(
        after.sub_kind,
        Some(crate::db::models::ClipboardSubKind::Url)
    );
    assert_eq!(after.size, Some(content.len() as i64));
    assert_eq!(
        (after.file_types.as_ref(), after.width, after.height),
        (None, None, None)
    );
    let mut expected = before;
    crate::clipboard::rewrite_text_content(&mut expected, content);
    assert_eq!(
        serde_json::to_value(&after).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(edit_metadata(&core, &id), metadata);
    assert_eq!(sync_numbers(&core, &id), sync);
    for (keyword, total) in [("oldneedle", 0), ("newneedle", 1)] {
        assert_eq!(
            block_on(core.list_items(ClipboardItemQuery {
                keyword: Some(keyword.into()),
                ..Default::default()
            }))
            .unwrap()
            .total,
            total
        );
    }
    assert!(!fixture
        .take_events()
        .iter()
        .any(|event| matches!(event, CoreEvent::ClipboardUpserted { .. })));
}

#[test]
fn rich_text_edit_drops_formats_and_unchanged_save_is_a_noop() {
    let fixture = Fixture::new();
    let core = fixture.start();
    for state in [
        MemoryState {
            text: Some("HTML original".into()),
            html: Some("<b>HTML original</b>".into()),
            ..Default::default()
        },
        MemoryState {
            text: Some("RTF original".into()),
            rtf: Some(r"{\rtf1 RTF original}".into()),
            ..Default::default()
        },
    ] {
        let id = copy_in(&core, state).unwrap();
        let before = block_on(core.find_item(&id)).unwrap().unwrap();
        assert!(matches!(
            before.sub_kind,
            Some(
                crate::db::models::ClipboardSubKind::Html
                    | crate::db::models::ClipboardSubKind::Rtf
            )
        ));
        block_on(core.update_text_content(&id, before.search_text.clone().unwrap())).unwrap();
        assert!(!block_on(core.find_item(&id)).unwrap().unwrap().has_original);
        assert_eq!(
            serde_json::to_value(block_on(core.find_item(&id)).unwrap()).unwrap(),
            serde_json::to_value(Some(before)).unwrap()
        );
        block_on(core.update_text_content(&id, "  edited plain text  ".into())).unwrap();
        let after = block_on(core.find_item(&id)).unwrap().unwrap();
        assert_eq!(after.sub_kind, None);
        assert_eq!(after.content, "  edited plain text  ");
        block_on(core.copy_item(&id, false)).unwrap();
        assert_eq!(fixture.clipboard.snapshot(), text("  edited plain text  "));
        block_on(core.copy_item(&id, true)).unwrap();
        assert_eq!(fixture.clipboard.snapshot(), text("  edited plain text"));
        block_on(core.prepare_paste(&id, false)).unwrap();
        assert_eq!(fixture.clipboard.snapshot(), text("  edited plain text  "));
    }
}

#[test]
fn text_edits_restore_first_original_and_clear_snapshot() {
    for state in [
        text("https://example.com/originalneedle"),
        MemoryState {
            text: Some("originalneedle".into()),
            html: Some("<b>originalneedle</b>".into()),
            ..Default::default()
        },
        MemoryState {
            text: Some("originalneedle".into()),
            rtf: Some(r"{\rtf1 originalneedle}".into()),
            ..Default::default()
        },
    ] {
        let fixture = Fixture::new();
        let core = fixture.start();
        let id = copy_in(&core, state).unwrap();
        block_on(core.update_note(&id, Some("kept note".into()))).unwrap();
        block_on(core.toggle_pinned(&id)).unwrap();
        let before = block_on(core.find_item(&id)).unwrap().unwrap();
        let metadata = edit_metadata(&core, &id);
        let sync = sync_numbers(&core, &id);
        assert!(!block_on(core.find_item(&id)).unwrap().unwrap().has_original);
        fixture.take_events();

        for edit in ["firsteditneedle", "secondeditneedle"] {
            block_on(core.update_text_content(&id, edit.into())).unwrap();
            assert!(block_on(core.find_item(&id)).unwrap().unwrap().has_original);
        }
        let refreshed = block_on(core.list_item(&id)).unwrap().unwrap();
        let page = block_on(core.list_items(ClipboardItemQuery::default())).unwrap();
        for view in [refreshed, page.list.into_iter().next().unwrap()] {
            assert!(view.item.has_original);
            assert!(view.item.content.is_empty());
            assert!(view
                .available_actions
                .contains(&ClipboardAction::RestoreOriginal));
        }
        block_on(core.restore_original_content(&id)).unwrap();
        assert_eq!(
            serde_json::to_value(block_on(core.find_item(&id)).unwrap().unwrap()).unwrap(),
            serde_json::to_value(before).unwrap()
        );
        assert!(!block_on(core.find_item(&id)).unwrap().unwrap().has_original);
        let restored = block_on(core.list_item(&id)).unwrap().unwrap();
        assert!(!restored.item.has_original);
        assert!(!restored
            .available_actions
            .contains(&ClipboardAction::RestoreOriginal));
        assert_eq!(edit_metadata(&core, &id), metadata);
        assert_eq!(sync_numbers(&core, &id), sync);
        assert!(fixture.take_events().is_empty());
        for (keyword, total) in [
            ("originalneedle", 1),
            ("firsteditneedle", 0),
            ("secondeditneedle", 0),
        ] {
            assert_eq!(
                block_on(core.list_items(ClipboardItemQuery {
                    keyword: Some(keyword.into()),
                    ..Default::default()
                }))
                .unwrap()
                .total,
                total
            );
        }
        assert_eq!(
            block_on(core.restore_original_content(&id))
                .unwrap_err()
                .to_string(),
            "No original content to restore"
        );
        block_on(core.update_text_content(&id, "third edit".into())).unwrap();
        assert!(block_on(core.find_item(&id)).unwrap().unwrap().has_original);
        block_on(core.delete_item(&id)).unwrap();
        assert!(block_on(core.find_item(&id)).unwrap().is_none());
        block_on(core.shutdown()).unwrap();
    }
}

#[test]
fn text_edit_rejects_empty_and_non_text_records() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let id = copy_in(&core, text("keep me")).unwrap();
    for empty in ["", " \n\t", "\u{3000}"] {
        let error = block_on(core.update_text_content(&id, empty.into())).unwrap_err();
        assert!(matches!(error, crate::error::AppError::Clipboard(_)));
        assert_eq!(error.to_string(), "Content cannot be empty");
    }
    assert_eq!(
        block_on(core.find_item(&id)).unwrap().unwrap().content,
        "keep me"
    );
    block_on(core.update_text_content(&id, "keep me".into())).unwrap();
    for state in [
        MemoryState {
            png: Some(sample_png(2, 2)),
            ..Default::default()
        },
        MemoryState {
            files: Some(vec!["C:/fixture.txt".into()]),
            ..Default::default()
        },
    ] {
        let id = copy_in(&core, state).unwrap();
        let before = block_on(core.find_item(&id)).unwrap().unwrap();
        assert_eq!(
            block_on(core.update_text_content(&id, "text".into()))
                .unwrap_err()
                .to_string(),
            "Only text records can be edited"
        );
        assert_eq!(
            serde_json::to_value(block_on(core.find_item(&id)).unwrap()).unwrap(),
            serde_json::to_value(Some(before)).unwrap()
        );
    }
}

#[test]
fn text_edit_allows_duplicate_hashes_and_capture_reuses_newest_created() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let first = copy_in(&core, text("first unique")).unwrap();
    let second = copy_in(&core, text("shared content")).unwrap();
    // 明确创建时间以避免同一时钟精度下的并列。
    block_on(core.hop({
        let core = core.clone();
        let first = first.clone();
        async move {
            sqlx::query(
                "UPDATE clipboard_items SET created_at = '2000-01-01T00:00:00Z' WHERE id = ?",
            )
            .bind(first)
            .execute(&core.0.db.pool().await)
            .await
            .unwrap();
            Ok(())
        }
    }))
    .unwrap();
    block_on(core.update_text_content(&first, "shared content".into())).unwrap();
    assert_eq!(
        block_on(core.find_item(&first))
            .unwrap()
            .unwrap()
            .content_hash,
        block_on(core.find_item(&second))
            .unwrap()
            .unwrap()
            .content_hash
    );
    assert_eq!(copy_in(&core, text("shared content")).unwrap(), second);
    assert_eq!(use_count(&core, &first), 1);
    assert_eq!(use_count(&core, &second), 2);
    assert_eq!(
        block_on(core.list_items(ClipboardItemQuery::default()))
            .unwrap()
            .total,
        2
    );
    block_on(core.update_text_content(&second, "first unique".into())).unwrap();
    block_on(core.restore_original_content(&first)).unwrap();
    assert_eq!(use_count(&core, &first), 1);
    assert_eq!(use_count(&core, &second), 2);
    assert!(
        !block_on(core.find_item(&first))
            .unwrap()
            .unwrap()
            .has_original
    );
    assert_eq!(copy_in(&core, text("first unique")).unwrap(), second);
    assert_eq!(use_count(&core, &first), 1);
    assert_eq!(use_count(&core, &second), 3);
}
