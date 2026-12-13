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
    let (texts, meta) = block_on(translate_batched(&paragraphs(&["a", "b"]), |text| {
        calls.borrow_mut().push(text.clone());
        async move { Ok(piece(&text.to_uppercase())) }
    }))
    .unwrap();
    assert_eq!(*calls.borrow(), ["a\nb"]);
    assert_eq!(texts, ["A", "B"]);
    assert_eq!(meta.target, "zh-Hans");
}

#[test]
fn mismatched_line_count_translates_each_paragraph_alone() {
    let calls = std::cell::RefCell::new(Vec::new());
    let (texts, _) = block_on(translate_batched(&paragraphs(&["a", "b"]), |text| {
        calls.borrow_mut().push(text.clone());
        // 合并请求被服务吞成一行。
        async move { Ok(piece(&text.replace('\n', " "))) }
    }))
    .unwrap();
    assert_eq!(*calls.borrow(), ["a\nb", "a", "b"]);
    assert_eq!(texts, ["a", "b"]);
}

#[test]
fn batches_stay_within_the_character_limit() {
    let long = "x".repeat(MAX_CHARS - 10);
    let items = paragraphs(&[&long, "12345678", "abc", &"y".repeat(MAX_CHARS + 5), "z"]);
    let sizes: Vec<usize> = batches(&items).iter().map(|batch| batch.len()).collect();
    // 第二段刚好放得下（含换行），第三段另起一批，超长的单段自成一批。
    assert_eq!(sizes, [2, 1, 1, 1]);
    for batch in batches(&items) {
        let chars = batch.join("\n").chars().count();
        assert!(chars <= MAX_CHARS || batch.len() == 1);
    }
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
        pair("ja", "zh-Hans")
    );
    assert_eq!(
        direction("zh-Hans".into(), "en".into(), Some("zh-Hans")),
        pair("zh-Hans", "en")
    );
}
