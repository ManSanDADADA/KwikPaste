use super::*;
use crate::ocr::protocol::TextLine;
use crate::testing::{block_on, sample_png, Fixture};

#[test]
fn toolbar_changes_reach_the_running_extension_as_context() {
    use crate::settings::ScreenshotToolbarLayout;

    let fixture = Fixture::new();
    let dir = fixture.paths.extensions_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let registry = serde_json::json!({"screenshot":{
        "version":"1.1.0", "protocol":crate::extensions::SCREENSHOT_PROTOCOL, "enabled":true
    }});
    std::fs::write(dir.join("installed.json"), registry.to_string()).unwrap();
    let core = fixture.start();
    assert_eq!(
        context(&core.0).toolbar_layout,
        Some(ScreenshotToolbarLayout::Capsule)
    );
    let (tx, rx) = mpsc::sync_channel(2);
    *lock(&core.0.screenshot.sender) = Some(Arc::new(tx));
    for layout in [
        ScreenshotToolbarLayout::Grouped,
        ScreenshotToolbarLayout::Stacked,
        ScreenshotToolbarLayout::Capsule,
    ] {
        block_on(core.update_settings(serde_json::json!({
            "extensions":{"screenshot":{"toolbarLayout":layout}}
        })))
        .unwrap();
        let Command::Context(updated) = rx.try_recv().unwrap() else {
            panic!("expected updated screenshot context");
        };
        assert_eq!(updated.toolbar_layout, Some(layout));
    }
}

#[test]
fn only_files_under_the_screenshot_directory_are_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shots");
    std::fs::create_dir_all(&root).unwrap();
    let inside = root.join("a.png");
    let outside = dir.path().join("b.png");
    std::fs::write(&inside, b"x").unwrap();
    std::fs::write(&outside, b"x").unwrap();
    assert!(checked_in(&root, inside.to_str().unwrap()).is_ok());
    assert!(checked_in(&root, outside.to_str().unwrap()).is_err());
    let sneaky = root.join("..").join("b.png");
    assert!(checked_in(&root, sneaky.to_str().unwrap()).is_err());
}

#[test]
fn stored_screenshot_with_lines_is_not_queued_for_ocr() {
    let fixture = Fixture::new();
    let core = fixture.start();
    block_on(core.update_settings(
        serde_json::json!({ "extensions": { "screenshot": { "storeHistory": true } } }),
    ))
    .unwrap();
    let dir = std::env::temp_dir().join(TEMP_DIR).join("core-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shot.png");
    std::fs::write(&path, sample_png(8, 8)).unwrap();
    let path = path.to_string_lossy().into_owned();
    let lines = vec![TextLine {
        text: "hello".into(),
        quad: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
    }];

    let inner = core.0.clone();
    let stored = lines.clone();
    block_on(core.hop(async move {
        store(&inner, &path, stored)
            .await
            .map_err(crate::AppError::from)
    }))
    .unwrap();
    let status = block_on(core.ocr_status()).unwrap();
    assert_eq!((status.total_images, status.pending), (1, 0));

    // 没有已识别的行时留给调度器。
    let other = dir.join("other.png");
    std::fs::write(&other, sample_png(9, 9)).unwrap();
    let other = other.to_string_lossy().into_owned();
    let inner = core.0.clone();
    block_on(core.hop(async move {
        store(&inner, &other, Vec::new())
            .await
            .map_err(crate::AppError::from)
    }))
    .unwrap();
    let status = block_on(core.ocr_status()).unwrap();
    assert_eq!((status.total_images, status.pending), (2, 1));
    let _ = std::fs::remove_dir_all(dir);
    block_on(core.shutdown()).unwrap();
}

#[cfg(target_os = "windows")]
#[test]
fn screenshot_never_uses_the_system_ocr_even_when_ppocr_fails() {
    let fixture = Fixture::new();
    let core = fixture.start();
    let stage = fixture.root().join("stage");
    for id in ["ocr", "ocr-tiny"] {
        std::fs::write(&stage, b"invalid helper").unwrap();
        block_on(core.install_extension(id, "1.0.0", crate::extensions::OCR_PROTOCOL, &stage))
            .unwrap();
        assert_eq!(context(&core.0).ocr, id == "ocr-tiny");
        let owner = core.0.clone();
        let png = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../kwikpaste-ext-screenshot/fixtures/screenshot-en.png");
        let error = block_on(core.hop(async move {
            Ok(crate::ocr::recognize_file(&owner, &png)
                .await
                .unwrap_err()
                .to_string())
        }))
        .unwrap();
        assert!(error.contains("PP-OCR"), "{error}");
    }
    block_on(core.shutdown()).unwrap();
}

#[cfg(target_os = "windows")]
/// 先构建三个扩展。使用临时配置、内存剪贴板和虚构样图，可用 HY_REPLAY_ENV 离线回放。
#[test]
#[ignore = "需要桌面、已构建的扩展和联网翻译，设置 KWIKPASTE_TEST_PNG 指定新文件"]
fn screenshot_translation_live() {
    use crate::extensions::{OCR_PROTOCOL, TRANSLATE_PROTOCOL};
    use kwikpaste_ext_protocol::{read_frame, write_frame};
    use std::process::Stdio;

    let output = PathBuf::from(std::env::var_os("KWIKPASTE_TEST_PNG").unwrap());
    assert!(!output.exists());
    let fixture = Fixture::new();
    let core = fixture.start();
    let current = std::env::current_exe().unwrap();
    let bin = |id: &str| {
        current.parent().unwrap().parent().unwrap().join(format!(
            "kwikpaste-ext-{id}{}",
            std::env::consts::EXE_SUFFIX
        ))
    };
    let install = |id: &str, protocol, exe: &Path| {
        let staged = fixture.root().join("staged");
        std::fs::copy(exe, &staged).unwrap();
        block_on(core.install_extension(id, "1.0.0", protocol, &staged)).unwrap();
    };
    install("translate", TRANSLATE_PROTOCOL, &bin("translate"));
    if let Some(path) = std::env::var_os(kwikpaste_ext_protocol::HY_REPLAY_ENV) {
        assert_eq!(std::env::var("KWIKPASTE_SELFTEST").as_deref(), Ok("1"));
        let replay: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let model = replay["model"].as_str().unwrap();
        assert!(crate::translate::HY_MT_MODELS.contains(&model));
        let ai = crate::translate::TranslateAiConfig {
            model: model.into(),
            base_url: crate::translate::TOKENHUB_URL.into(),
            api_key: "offline-replay".into(),
            prompt: String::new(),
        };
        block_on(core.set_translate_ai_config(ai)).unwrap();
        block_on(
            core.update_settings(serde_json::json!({"extensions":{"translate":{"engine":"ai"}}})),
        )
        .unwrap();
        core.0.translate.warm_screenshot();
    }
    let tier = std::env::var("KWIKPASTE_TEST_PP_MODEL").unwrap_or_else(|_| "ocr-tiny".into());
    assert!(crate::extensions::OCR_TIERS.contains(&tier.as_str()));
    let model = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions/ppocr/target/release")
        .join(crate::extensions::executable_name(&tier).unwrap());
    install(&tier, OCR_PROTOCOL, &model);
    assert!(context(&core.0).ocr);
    assert!(!core.ocr_enabled());
    let small = std::env::var_os("KWIKPASTE_TEST_SMALL").is_some();
    let repeat = std::env::var_os("KWIKPASTE_TEST_REPEAT").is_some();
    let sample = if small {
        "screenshot-small.png"
    } else if std::env::var_os("KWIKPASTE_TEST_SETTINGS").is_some() {
        "screenshot-settings.png"
    } else {
        "screenshot-en.png"
    };
    let image = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kwikpaste-ext-screenshot/fixtures")
        .join(sample);
    let mut process = std::process::Command::new(bin("screenshot"));
    process
        .env("KWIKPASTE_SELFTEST", "1")
        .arg("--selftest-translation")
        .arg(image)
        .arg(&output);
    if std::env::var_os("KWIKPASTE_TEST_SHIFT").is_some() {
        process.arg("shift");
    }
    let mut child = process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = Arc::new(Mutex::new(child.stdin.take().unwrap()));
    let send = |value| write_frame(&mut *lock(&input), &value, &mut Vec::new()).unwrap();
    send(Command::Context(context(&core.0)));
    let mut frame = vec![];
    let mut done = false;
    while let Some(event) = read_frame(child.stdout.as_mut().unwrap(), &mut frame).unwrap() {
        let owner = core.0.clone();
        let started = Instant::now();
        let (job_id, result) = match event {
            Event::Recognize { job_id, path } => {
                let reply = block_on(core.hop(async move {
                    let first = recognize(&owner, &path)
                        .await
                        .map_err(crate::AppError::from)?;
                    eprintln!("initial OCR {:?}", started.elapsed());
                    if repeat {
                        let again = Instant::now();
                        assert_eq!(
                            recognize(&owner, &path)
                                .await
                                .map_err(crate::AppError::from)?,
                            first
                        );
                        eprintln!("repeat OCR {:?}", again.elapsed());
                    }
                    Ok(first)
                }))
                .unwrap();
                if let Reply::Recognized {
                    ref lines,
                    ref engine,
                } = reply
                {
                    assert_eq!(engine, &tier);
                    eprintln!("{engine} ({} lines)", lines.len());
                }
                (job_id, reply)
            }
            Event::Translate {
                job_id, paragraphs, ..
            } => {
                eprintln!("{paragraphs:?}");
                let count = paragraphs.len();
                let pipe = input.clone();
                let id = job_id.clone();
                assert!(id.starts_with(kwikpaste_ext_protocol::PROGRESS_JOB_PREFIX));
                let reply = block_on(core.hop(async move {
                    let mut preview = vec![String::new(); count];
                    let mut update = |offset, texts: &[String]| {
                        assert!(offset + texts.len() <= count);
                        for (slot, text) in preview[offset..].iter_mut().zip(texts) {
                            assert!(slot.is_empty() || slot == text);
                            slot.clone_from(text);
                        }
                        let ready = preview.iter().filter(|s| !s.is_empty()).count();
                        eprintln!(
                            "partial translation {:?} ({ready}/{count})",
                            started.elapsed(),
                        );
                        let frame = Command::TranslationProgress {
                            job_id: id.clone(),
                            offset,
                            texts: texts.to_vec(),
                        };
                        write_frame(&mut *lock(&pipe), &frame, &mut Vec::new()).unwrap();
                    };
                    let first = translate(&owner, &paragraphs, Some("zh-Hans"), Some(&mut update))
                        .await
                        .map_err(crate::AppError::from)?;
                    eprintln!("initial translation {:?}", started.elapsed());
                    let Reply::Translated { texts, .. } = &first else {
                        panic!("lost preview")
                    };
                    for (early, final_text) in preview.iter().zip(texts) {
                        if !early.is_empty() {
                            assert_eq!(early, final_text);
                        }
                    }
                    if small {
                        assert!(preview.iter().any(|s| !s.is_empty()));
                        assert!(texts
                            .iter()
                            .all(|s| s.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))));
                    }
                    if repeat {
                        let again = Instant::now();
                        let second = translate(&owner, &paragraphs, Some("zh-Hans"), None)
                            .await
                            .map_err(crate::AppError::from)?;
                        assert_eq!(second, first);
                        eprintln!("repeat translation {:?}", again.elapsed());
                    }
                    Ok(first)
                }))
                .unwrap();
                if let Reply::Translated {
                    ref texts,
                    ref target,
                    ref provider,
                    ..
                } = reply
                {
                    eprintln!("{provider} {texts:?}");
                    assert_eq!(texts.len(), count);
                    assert_eq!(target, "zh-Hans");
                    done = count > 0;
                }
                (job_id, reply)
            }
            _ => panic!("unexpected screenshot event"),
        };
        send(Command::Reply { job_id, result });
    }
    assert!(child.wait().unwrap().success());
    block_on(core.shutdown()).unwrap();
    assert!(done && output.is_file());
}
