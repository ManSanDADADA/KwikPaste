use super::screenshot::{direction, translate_batched};
use super::*;
use crate::clipboard::{ClipboardPayload, TextPayload};
use crate::testing::{block_on, Fixture};

fn text_item(core: &Core, text: &str) -> ClipboardItem {
    let payload = ClipboardPayload::Text(TextPayload {
        text: text.into(),
        html: None,
        rtf: None,
    });
    core.build_item(&payload).unwrap().unwrap()
}

/// 放一个占位文件当扩展：解析路径只看文件在不在，这些测试不会启动它。
fn install(fixture: &Fixture, core: &Core) {
    let staged = fixture.root().join("translate-staged");
    std::fs::write(&staged, b"stub").unwrap();
    block_on(core.install_extension(
        "translate",
        "1.0.0",
        crate::extensions::TRANSLATE_PROTOCOL,
        &staged,
    ))
    .unwrap();
}

fn save_translation(core: &Core, id: &str, text: &'static str) {
    let id = id.to_owned();
    block_on(core.hop({
        let core = core.clone();
        async move {
            let pool = core.0.db.pool().await;
            let item = find_item_by_id(&pool, &id).await?.unwrap();
            let saved = save(
                &pool,
                &id,
                &item.content_hash,
                text,
                Some("en"),
                "zh-Hans",
                "volc",
            )
            .await
            .unwrap();
            assert!(saved);
            Ok(())
        }
    }))
    .unwrap();
}

#[test]
fn only_plain_non_sensitive_text_within_the_limit_is_translatable() {
    let fixture = Fixture::new();
    let core = fixture.start();
    assert!(translatable(&text_item(&core, "Hello there, general.")));
    assert!(translatable(&text_item(&core, &"字".repeat(MAX_CHARS))));
    assert!(!translatable(&text_item(
        &core,
        &"字".repeat(MAX_CHARS + 1)
    )));
    assert!(!translatable(&text_item(&core, "https://example.com/path")));
    assert!(!translatable(&text_item(&core, "#ff8800")));
    let link = ClipboardPayload::Text(TextPayload {
        text: "https://example.com/path".into(),
        html: Some("<a href=\"https://example.com/path\">https://example.com/path</a>".into()),
        rtf: None,
    });
    let link = core.build_item(&link).unwrap().unwrap();
    assert_eq!(link.sub_kind, Some(ClipboardSubKind::Html));
    assert!(!translatable(&link));
    let mut sensitive = text_item(&core, "plain words");
    sensitive.is_sensitive = true;
    assert!(!translatable(&sensitive));
    block_on(core.shutdown()).unwrap();
}

#[test]
fn translation_shows_only_for_the_current_content_while_enabled() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let item = text_item(&core, "The clipboard manager keeps everything you copy.");
    let id = block_on(core.store_item(item, None)).unwrap().id;
    save_translation(&core, &id, "剪贴板管理器会保存你复制的所有内容。");

    // 扩展没装：不显示译文，没有翻译动作，手动翻译直接报错。
    let card = block_on(core.list_item(&id)).unwrap().unwrap();
    assert_eq!(card.translation, None);
    assert!(!card.available_actions.contains(&ClipboardAction::Translate));
    assert_eq!(
        block_on(core.translation_view(&id)).unwrap(),
        TranslationView::default()
    );
    assert!(block_on(core.translate_item(&id)).is_err());

    install(&fixture, &core);
    let card = block_on(core.list_item(&id)).unwrap().unwrap();
    assert_eq!(
        card.translation.as_deref(),
        Some("剪贴板管理器会保存你复制的所有内容。")
    );
    let split = card
        .available_actions
        .iter()
        .position(|action| *action == ClipboardAction::SplitWords)
        .unwrap();
    assert_eq!(
        card.available_actions[split + 1..split + 3],
        [
            ClipboardAction::CopyTranslation,
            ClipboardAction::PasteTranslation
        ]
    );
    let view = block_on(core.translation_view(&id)).unwrap();
    assert!(view.translatable);
    assert_eq!(view.state, TranslationState::Idle);
    assert_eq!(view.translation.unwrap().provider, "volc");

    // 复制译文：写进剪贴板的是译文全文。
    block_on(core.copy_translation(&id)).unwrap();
    assert_eq!(
        fixture.clipboard.snapshot().text.as_deref(),
        Some("剪贴板管理器会保存你复制的所有内容。")
    );
    // 复制译文里选中的词：按译文的拆词序号取（汉字逐字成词）。
    let words = crate::clipboard::ClipboardFragment::TranslationWords {
        indices: vec![0, 1, 2],
    };
    block_on(core.copy_fragment(&id, words.clone())).unwrap();
    assert_eq!(fixture.clipboard.snapshot().text.as_deref(), Some("剪贴板"));

    // 改了原文：旧译文不再显示，动作变回「翻译」；恢复原文后又对得上。
    block_on(core.update_text_content(&id, "Something else entirely.".into())).unwrap();
    let card = block_on(core.list_item(&id)).unwrap().unwrap();
    assert_eq!(card.translation, None);
    assert!(card.available_actions.contains(&ClipboardAction::Translate));
    assert!(block_on(core.copy_translation(&id)).is_err());
    block_on(core.restore_original_content(&id)).unwrap();
    assert!(block_on(core.list_item(&id))
        .unwrap()
        .unwrap()
        .translation
        .is_some());

    // 清除译文。
    block_on(core.clear_translations()).unwrap();
    assert_eq!(
        block_on(core.translation_view(&id)).unwrap().translation,
        None
    );

    // 翻译后才变成敏感的记录：预览和复制都不再给出译文。
    save_translation(&core, &id, "剪贴板管理器会保存你复制的所有内容。");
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
    assert_eq!(
        block_on(core.translation_view(&id)).unwrap(),
        TranslationView::default()
    );
    assert!(block_on(core.copy_translation(&id)).is_err());
    assert!(block_on(core.copy_fragment(&id, words)).is_err());
    block_on(core.shutdown()).unwrap();
}

#[test]
fn list_keeps_translation_actions_and_snippets_on_eligible_rows_only() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let add = |item| block_on(core.store_item(item, None)).unwrap().id;
    let translated = add(text_item(&core, "Translate this"));
    let plain = add(text_item(&core, "Another message"));
    let long = add(text_item(&core, &"字".repeat(MAX_CHARS + 1)));
    let mut secret = text_item(&core, "private");
    secret.is_sensitive = true;
    let secret = add(secret);
    save_translation(&core, &translated, "译文");
    save_translation(&core, &secret, "private translation");
    install(&fixture, &core);

    let page = block_on(core.list_items(Default::default())).unwrap();
    let card = |id: &str| page.list.iter().find(|v| v.item.id == id).unwrap();
    assert_eq!(card(&translated).translation.as_deref(), Some("译文"));
    assert!(card(&translated)
        .available_actions
        .contains(&ClipboardAction::CopyTranslation));
    assert!(card(&plain)
        .available_actions
        .contains(&ClipboardAction::Translate));
    for id in [&secret, &long] {
        assert!(card(id).translation.is_none());
        assert!(!card(id)
            .available_actions
            .contains(&ClipboardAction::Translate));
    }
    block_on(core.shutdown()).unwrap();
}

#[test]
fn auto_mode_queues_re_copied_text_unless_already_translated() {
    let fixture = Fixture::new();
    let core = fixture.start();
    install(&fixture, &core);
    let translated = text_item(&core, "The clipboard manager keeps everything you copy.");
    let untranslated = text_item(&core, "Find anything you copied before.");
    let translated_id = block_on(core.store_item(translated.clone(), None))
        .unwrap()
        .id;
    let untranslated_id = block_on(core.store_item(untranslated.clone(), None))
        .unwrap()
        .id;
    save_translation(
        &core,
        &translated_id,
        "剪贴板管理器会保存你复制的所有内容。",
    );
    block_on(
        core.update_settings(serde_json::json!({"extensions": {"translate": {"auto": true}}})),
    )
    .unwrap();

    // 再复制一次（去重命中）：有译文的不排队；没有的排上（占位扩展起不来，之后会记成失败）。
    block_on(core.store_item(translated, None)).unwrap();
    assert_eq!(
        core.0.translate.status(&translated_id),
        TranslationState::Idle
    );
    block_on(core.store_item(untranslated, None)).unwrap();
    assert_ne!(
        core.0.translate.status(&untranslated_id),
        TranslationState::Idle
    );
    block_on(core.shutdown()).unwrap();
}

#[test]
fn stopped_queue_drops_new_jobs_until_released() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let _paused = block_on(core.0.translate.stop());
    core.0.translate.enqueue("held".into(), false);
    assert!(!core.0.translate.pending("held"));
    block_on(core.shutdown()).unwrap();
}

#[test]
fn languages_fall_back_to_the_interface_language_and_stay_distinct() {
    let mut settings = TranslateSettings::default();
    assert_eq!(
        languages(&settings, Language::ZhCN),
        ("zh-Hans".into(), "en".into())
    );
    assert_eq!(
        languages(&settings, Language::EnUS),
        ("en".into(), "zh-Hans".into())
    );
    settings.first_language = "ja".into();
    settings.second_language = "ja".into();
    assert_eq!(
        languages(&settings, Language::ZhCN),
        ("ja".into(), "en".into())
    );
    settings.second_language = "zh-Hant".into();
    assert_eq!(
        languages(&settings, Language::ZhCN),
        ("ja".into(), "zh-Hant".into())
    );
}

fn piece(text: &str) -> Piece {
    Piece {
        text: text.to_owned(),
        source: Some("en".into()),
        target: "zh-Hans".into(),
        provider: "volc".into(),
    }
}

fn paragraphs(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn paragraphs_are_joined_by_newline_and_split_back() {
    let calls = std::cell::RefCell::new(Vec::new());
    let (texts, meta, _) = block_on(translate_batched(
        &paragraphs(&["a", "b"]),
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |text, _| {
            calls.borrow_mut().push(text.clone());
            async move { Ok(piece(&text.to_uppercase())) }
        },
    ))
    .unwrap();
    assert_eq!(*calls.borrow(), ["a\nb"]);
    assert_eq!(texts, ["A", "B"]);
    assert_eq!(meta.target, "zh-Hans");
}

#[test]
fn mismatched_line_count_translates_each_paragraph_alone() {
    let calls = std::cell::RefCell::new(Vec::new());
    let (texts, _, _) = block_on(translate_batched(
        &paragraphs(&["a", "b"]),
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |text, _| {
            calls.borrow_mut().push(text.clone());
            // 合并请求被服务吞成一行。
            async move { Ok(piece(&text.replace('\n', " "))) }
        },
    ))
    .unwrap();
    assert_eq!(*calls.borrow(), ["a\nb", "a", "b"]);
    assert_eq!(texts, ["a", "b"]);
}

#[test]
fn batches_stay_within_the_character_limit() {
    let long = "x".repeat(MAX_CHARS - 10);
    let items = paragraphs(&[&long, "abcdefgh", "abc", &"y".repeat(MAX_CHARS + 5), "z"]);
    let calls = std::cell::RefCell::new(Vec::new());
    let (texts, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |input, target| {
            assert!(input.chars().count() <= MAX_CHARS);
            calls.borrow_mut().push((input.lines().count(), target));
            async move { Ok(piece(&input)) }
        },
    ))
    .unwrap();
    assert_eq!(texts, items);
    assert_eq!(*calls.borrow(), [(2, None), (2, Some("zh-Hans".into()))]);
}

#[test]
fn preserves_identifiers_and_restores_inline_shortcuts() {
    let items = paragraphs(&[
        "Ctrl + Shift + T",
        "v2.0.1",
        "a@example.com",
        "https://example.org",
        "09:30",
        "192.168.1.1",
        "$9.95",
        r"C:\Work\Docs",
        "let id = 3;",
        "Press Ctrl+K to open 12 files",
    ]);
    let (out, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |input, _| {
            assert_eq!(input, "Press {9_0} to open 12 files");
            async { Ok(piece("按 {9_0} 打开 12 个文件")) }
        },
    ))
    .unwrap();
    assert_eq!(out[..9], items[..9]);
    assert_eq!(out[9], "按 Ctrl+K 打开 12 个文件");
}

#[test]
fn a_fragmented_url_keeps_the_original_without_a_network_request() {
    let items = paragraphs(&["https://example ℃ rg/docs", "Ctrl+N", "12:30"]);
    let (out, meta, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async { panic!("protected text sent to translation") },
    ))
    .unwrap();
    assert_eq!(out, items);
    assert!(meta.provider.is_empty());
}

#[test]
fn damaged_markers_and_empty_lines_keep_original_pixels() {
    let items = paragraphs(&["A 2026", "B", "C"]);
    let (out, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async { Ok(piece("2025\n\n丙")) },
    ))
    .unwrap();
    assert_eq!(out, ["A 2026", "B", "丙"]);
}

#[test]
fn contextual_terms_and_reordered_numbers_are_checked_per_segment() {
    let items = paragraphs(&[
        "Keyboard shortcuts",
        "Disabled",
        "72% of 500 GB",
        "Press Ctrl+K",
        "Press Ctrl+P",
    ]);
    let (out, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async {
            Ok(piece("键盘快捷键\n残疾人\n500 GB 的 72%\n按{4_0}\n按{4_0}"))
        },
    ))
    .unwrap();
    assert_eq!(
        out,
        [
            "键盘快捷键",
            "已禁用",
            "500 GB 的 72%",
            "Press Ctrl+K",
            "按Ctrl+P"
        ]
    );
    let (out, _, _) = block_on(translate_batched(
        &paragraphs(&["Disabled"]),
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async { Ok(piece("残疾人士")) },
    ))
    .unwrap();
    assert_eq!(out, ["残疾人士"]);
}

#[test]
fn damaged_short_controls_keep_the_original_image() {
    let items = paragraphs(&[
        "Settings",
        "Open syn 〔",
        "Sea r 戊 ch",
        "Open 《 Docs 》",
        "Enable 中文 input",
    ]);
    let (texts, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |input, _| async move {
            assert_eq!(input, "Settings\nOpen 《 Docs 》\nEnable 中文 input");
            Ok(piece("设置\n打开《文档》\n启用中文输入"))
        },
    ))
    .unwrap();
    assert_eq!(
        texts,
        [
            "设置",
            "Open syn 〔",
            "Sea r 戊 ch",
            "打开《文档》",
            "启用中文输入"
        ]
    );
}

#[test]
fn interface_terms_disambiguate_background_work_and_keyboard_shortcuts() {
    let items = paragraphs(&[
        "Editor preferences",
        "Network settings",
        "Resume background downloads",
        "Change background image",
        "Press a shortcut",
        "Create a desktop shortcut",
    ]);
    let (out, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async {
            Ok(piece(
                "编辑器偏好\n网络设置\n恢复背景下载\n更改背景图片\n按快捷方式\n创建桌面快捷方式",
            ))
        },
    ))
    .unwrap();
    assert_eq!(
        out,
        [
            "编辑器偏好设置",
            "网络设置",
            "恢复后台下载",
            "更改背景图片",
            "按快捷键",
            "创建桌面快捷方式"
        ]
    );
}

#[test]
fn previews_are_contiguous_and_keep_protected_items_and_repeated_labels() {
    let mut items = vec!["Archive".to_owned(); 61];
    items[0] = "Settings".into();
    items.insert(1, "Ctrl+K".into());
    let mut previews = vec![];
    let mut calls = 0;
    let (out, _, complete) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        Some(&mut |offset, lines| previews.push((offset, lines.to_vec()))),
        |input, locked| {
            assert_eq!(locked.as_deref(), (calls > 0).then_some("zh-Hans"));
            let word = if calls == 0 { "归档" } else { "档案" };
            calls += 1;
            async move {
                Ok(piece(
                    &input.replace("Settings", "设置").replace("Archive", word),
                ))
            }
        },
    ))
    .unwrap();
    assert!(complete);
    assert_eq!(calls, 3);
    assert_eq!(out[..2], ["设置", "Ctrl+K"]);
    assert!(out[2..].iter().all(|s| s == "归档"));
    assert_eq!(
        previews,
        [(0, out[..13].to_vec()), (13, out[13..61].to_vec())]
    );
}

#[test]
fn ordinary_screen_translates_in_one_request_without_preview() {
    let items = vec!["Hello".to_owned(); 30];
    let (_, _, complete) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        Some(&mut |_, _| panic!("unexpected partial reply")),
        |input, _| async move {
            assert_eq!(input.lines().count(), 30);
            Ok(piece(&input.to_uppercase()))
        },
    ))
    .unwrap();
    assert!(complete);
}

#[test]
fn status_accounts_for_fallback_providers_on_later_batches() {
    let items = vec!["Hello".to_owned(); 49];
    let (_, meta, complete) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        Some(&mut |_, _| {}),
        |input, locked| async move {
            let mut reply = piece(&input.to_uppercase());
            if locked.is_some() {
                reply.provider = "microsoft".into();
            }
            Ok(reply)
        },
    ))
    .unwrap();
    assert!(complete);
    assert_eq!(meta.provider, kwikpaste_ext_protocol::MIXED_PROVIDERS);
}

#[test]
fn a_late_failure_preserves_successful_batches_and_original_order() {
    let mut items = vec!["hello".to_owned(); 48];
    items.push("last".into());
    let (texts, _, complete) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |input, _| async move {
            if input == "last" {
                anyhow::bail!("unavailable");
            }
            Ok(piece(&input.to_uppercase()))
        },
    ))
    .unwrap();
    assert_eq!(texts[..48], vec!["HELLO"; 48]);
    assert_eq!(texts[48], "last");
    assert!(!complete, "partial results must never enter the cache");
}

#[test]
fn broken_line_mapping_has_a_bounded_retry_budget() {
    let calls = std::cell::Cell::new(0);
    let items = vec!["Hello".to_owned(); 30];
    let result = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, target| {
            if calls.get() > 0 {
                assert_eq!(target.as_deref(), Some("zh-Hans"));
            }
            calls.set(calls.get() + 1);
            async { Ok(piece("一整段")) }
        },
    ));
    assert!(result.is_err());
    assert_eq!(calls.get(), 7);
}

#[test]
fn retained_english_product_names_are_consistent_with_titles() {
    let items = paragraphs(&[
        "Settings",
        "Bluebird Docs",
        "Bluebird stores your notes.",
        "User Guide",
        "Contact Bluebird",
    ]);
    let (texts, _, _) = block_on(translate_batched(
        &items,
        "zh-Hans",
        Language::ZhCN,
        None,
        None,
        |_, _| async {
            Ok(piece(
                "设置\n蓝鸟文档\nBlueBird存储您的笔记。\n用户指南\n联系蓝鸟",
            ))
        },
    ))
    .unwrap();
    assert_eq!(
        texts,
        [
            "设置",
            "Bluebird 文档",
            "Bluebird存储您的笔记。",
            "用户指南",
            "联系蓝鸟"
        ]
    );
}

#[test]
fn numbered_screenshot_batches_preserve_ids_and_custom_prompts() {
    use super::screenshot::{numbered_input, restore_order};
    use kwikpaste_ext_protocol::TranslateEngine;
    let mut engine = TranslateEngine::OpenAi {
        base_url: String::new(),
        api_key: String::new(),
        model: String::new(),
        prompt: None,
    };
    assert_eq!(
        numbered_input(&mut engine, "a\nb"),
        Some(("[0] a\n[1] b".into(), 2))
    );
    assert!(numbered_input(&mut engine, "c\nd").is_none());
    assert_eq!(
        restore_order("[1] 乙\n[0] 甲", 2).as_deref(),
        Some("甲\n乙")
    );
    assert!(restore_order("[0] a\n[0] b", 2).is_none());
    assert!(restore_order("[2] a\n[1] b", 2).is_none());
    assert!(restore_order("[1] b", 2).is_none());
}

#[test]
fn explicit_target_sets_the_direction() {
    let pair = |first: &str, second: &str| (first.to_owned(), second.to_owned());
    assert_eq!(
        direction("zh-Hans".into(), "en".into(), None),
        pair("zh-Hans", "en")
    );
    assert_eq!(
        direction("zh-Hans".into(), "en".into(), Some("ja")),
        pair("ja", "ja")
    );
    assert_eq!(
        direction("zh-Hans".into(), "en".into(), Some("zh-Hans")),
        pair("zh-Hans", "zh-Hans")
    );
}
