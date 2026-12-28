use super::*;
use crate::testing::{block_on, Fixture};

fn staged(temp: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = temp.path().join(name);
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn legacy_screenshot_runs_without_the_new_toolbar_field_until_updated() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    for (version, protocol) in [("1.0.0", 1), ("1.1.0", SCREENSHOT_PROTOCOL)] {
        let source = staged(&temp, "stage", b"screenshot");
        store
            .install("screenshot", version, protocol, &source)
            .unwrap();
        assert!(store.enabled("screenshot"));
        assert!(store.resolve("screenshot").is_some());
        assert_eq!(
            store.screenshot_toolbar_supported(),
            protocol == SCREENSHOT_PROTOCOL || cfg!(kwikpaste_local_extensions)
        );
    }
}

#[test]
fn installed_json_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let entries = BTreeMap::from([(
        "ocr".into(),
        InstalledExtension {
            version: "1.0.0".into(),
            protocol: OCR_PROTOCOL,
            enabled: true,
            ocr_usage: None,
        },
    )]);
    store.save(entries.clone()).unwrap();
    let loaded = ExtensionStore::load(store.dir.clone());
    assert_eq!(loaded.list(), entries);
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(store.dir.join("installed.json")).unwrap()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"ocr":{"version":"1.0.0","protocol":OCR_PROTOCOL,"enabled":true}})
    );
}

#[test]
fn load_ignores_corrupt_registry_without_failing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("extensions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("installed.json"), b"not json").unwrap();

    let store = ExtensionStore::load(dir);

    assert!(store.list().is_empty());
}

#[test]
fn load_accepts_new_fields_and_drops_unknown_ids_and_invalid_versions() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("extensions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("installed.json"),
        br#"{
            "ocr":{"version":"1.0.0","protocol":1,"enabled":true,"future_field":true},
            "unknown":{"version":"1.0.0","protocol":1,"enabled":true}
        }"#,
    )
    .unwrap();

    let store = ExtensionStore::load(dir);

    assert_eq!(store.list().len(), 1);
    assert_eq!(store.list()["ocr"].version, "1.0.0");

    fs::write(
        store.dir.join("installed.json"),
        br#"{"ocr":{"version":"not-a-version","protocol":1,"enabled":true}}"#,
    )
    .unwrap();
    assert!(ExtensionStore::load(store.dir.clone()).list().is_empty());
}

#[test]
fn resolution_requires_installed_enabled_compatible_and_present_file() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    assert!(store.resolve("ocr").is_none());
    assert!(store.resolve("../ocr").is_none());
    let source = staged(&temp, "staged", b"first");
    store
        .install("ocr", "1.0.0", OCR_PROTOCOL, &source)
        .unwrap();
    let exe = store.resolve("ocr").unwrap();
    store.set_enabled("ocr", false).unwrap();
    assert!(store.resolve("ocr").is_none());
    store.set_enabled("ocr", true).unwrap();
    let mut entries = store.list();
    entries.get_mut("ocr").unwrap().protocol += 1;
    store.save(entries).unwrap();
    assert!(store.resolve("ocr").is_none());
    let mut entries = store.list();
    entries.get_mut("ocr").unwrap().protocol = OCR_PROTOCOL;
    store.save(entries).unwrap();
    fs::remove_file(exe).unwrap();
    assert!(store.resolve("ocr").is_none());
}

#[test]
fn install_replaces_version_preserves_state_and_consumes_stage() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let source = staged(&temp, "first", b"first");
    store
        .install("ocr", "1.0.0", OCR_PROTOCOL, &source)
        .unwrap();
    assert!(!source.exists());
    let old = store.resolve("ocr").unwrap().parent().unwrap().to_owned();
    let state = store.dir.join("ocr/state/identity");
    fs::write(&state, b"retained").unwrap();
    store.set_enabled("ocr", false).unwrap();
    let source = staged(&temp, "second", b"second");
    store
        .install("ocr", "1.1.0", OCR_PROTOCOL, &source)
        .unwrap();
    assert!(!store.list()["ocr"].enabled);
    assert!(store.resolve("ocr").is_none());
    store.set_enabled("ocr", true).unwrap();
    assert_eq!(fs::read(store.resolve("ocr").unwrap()).unwrap(), b"second");
    assert!(!old.exists());
    assert_eq!(fs::read(state).unwrap(), b"retained");
    assert_eq!(store.list()["ocr"].version, "1.1.0");
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(store.resolve("ocr").unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
}

#[test]
fn uninstall_removes_state_and_all_versions() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let source = staged(&temp, "first", b"first");
    store
        .install("ocr", "1.0.0", OCR_PROTOCOL, &source)
        .unwrap();
    fs::write(store.dir.join("ocr/state/data"), b"private state").unwrap();
    store.uninstall("ocr").unwrap();
    assert!(!store.dir.join("ocr").exists());
    assert!(store.list().is_empty());
    assert!(ExtensionStore::load(store.dir.clone()).list().is_empty());
    store.uninstall("ocr").unwrap();
}

#[test]
fn unknown_ids_and_unsafe_versions_do_not_touch_staged_file() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let source = staged(&temp, "first", b"first");
    assert!(store
        .install("../ocr", "1.0.0", OCR_PROTOCOL, &source)
        .is_err());
    assert!(store
        .install("ocr", "../state", OCR_PROTOCOL, &source)
        .is_err());
    assert!(source.exists());
    assert!(!store.dir.exists());
}

/// 此处无法使用依赖 crate 的 CARGO_BIN_EXE 变量，因此从当前测试 profile 目录查找二进制。
fn ocr_binary() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let deps = test.parent().unwrap();
    let profile = if deps.file_name().is_some_and(|name| name == "deps") {
        deps.parent().unwrap()
    } else {
        deps
    };
    let exe = profile.join(executable_name("ocr").unwrap());
    assert!(
        exe.is_file(),
        "build kwikpaste-ext-ocr for the current profile before testing: {}",
        exe.display()
    );
    exe
}

#[test]
fn real_ocr_process_frames_timeout_and_graceful_stop() {
    use kwikpaste_ext_protocol::{Request, Response};
    use std::time::Duration;
    let mut host = process::ProcessHost::<Request, Response>::start("ocr", &ocr_binary()).unwrap();
    assert!(matches!(
        host.request(Request::Probe, Duration::from_secs(60))
            .unwrap(),
        Response::Probe { .. }
    ));
    let child = host.child.clone();
    drop(host);
    assert!(child.lock().unwrap().try_wait().unwrap().is_some());
    let mut host = process::ProcessHost::<Request, Response>::start("ocr", &ocr_binary()).unwrap();
    let child = host.child.clone();
    assert_eq!(
        host.request(Request::Probe, Duration::ZERO)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::TimedOut
    );
    drop(host);
    assert!(child.lock().unwrap().try_wait().unwrap().is_some());
}

#[test]
fn real_ocr_install_disable_reinstall_and_uninstall_take_effect_without_restart() {
    use crate::clipboard::{ClipboardPayload, ImagePayload};
    let fixture = Fixture::new();
    let core = fixture.start();
    assert_eq!(
        block_on(core.ocr_support()).unwrap(),
        crate::OcrSupport::NotInstalled
    );
    let staged = fixture.root().join("ocr-staged");
    fs::copy(ocr_binary(), &staged).unwrap();
    block_on(core.install_extension("ocr", "1.0.0", OCR_PROTOCOL, &staged)).unwrap();
    assert!(core.ocr_enabled());
    assert!(matches!(
        block_on(core.ocr_support()).unwrap(),
        crate::OcrSupport::Available { .. }
    ));
    block_on(core.set_extension_enabled("ocr", false)).unwrap();
    assert!(!core.ocr_enabled());
    let bytes =
        include_bytes!("../../../kwikpaste-ext-ocr/fixtures/ocr/chinese-english.png").to_vec();
    let decoded = image::load_from_memory(&bytes).unwrap();
    let payload = ClipboardPayload::Image(ImagePayload {
        bytes,
        width: decoded.width(),
        height: decoded.height(),
    });
    let item = core.build_item(&payload).unwrap().unwrap();
    block_on(core.store_item(item.clone(), None)).unwrap();
    assert_eq!(block_on(core.ocr_status()).unwrap().pending, 1);
    assert!(!block_on(core.ocr_status()).unwrap().running);
    block_on(core.set_extension_enabled("ocr", true)).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let status = block_on(core.ocr_status()).unwrap();
        if !status.running && status.pending == 0 {
            assert_eq!(status.with_text, 1);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status:?}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(block_on(core.image_text(&item.id))
        .unwrap()
        .unwrap()
        .to_ascii_lowercase()
        .contains("kwikpaste"));
    block_on(core.set_extension_enabled("ocr", false)).unwrap();
    assert!(block_on(core.image_text_preview(&item.id))
        .unwrap()
        .is_none());
    assert!(block_on(core.copy_image_text(&item.id)).is_err());
    assert!(block_on(core.image_text(&item.id)).unwrap().is_some());
    // 安装前必须回收自己启动的子进程，否则 Windows 会锁定其可执行文件。
    let host = process::ProcessHost::<
        kwikpaste_ext_protocol::Request,
        kwikpaste_ext_protocol::Response,
    >::start(
        "ocr",
        &core.resolve_extension("ocr").unwrap_or_else(|| {
            core.paths()
                .extensions_dir()
                .join("ocr/1.0.0")
                .join(executable_name("ocr").unwrap())
        }),
    )
    .unwrap();
    let child = host.child.clone();
    core.0.ocr.track_child_for_test(child.clone());
    fs::copy(ocr_binary(), &staged).unwrap();
    block_on(core.install_extension("ocr", "1.1.0", OCR_PROTOCOL, &staged)).unwrap();
    assert!(child.lock().unwrap().try_wait().unwrap().is_some());
    drop(host);
    assert!(!core.ocr_enabled());
    assert!(!core.installed_extensions()["ocr"].enabled);
    block_on(core.set_extension_enabled("ocr", true)).unwrap();
    assert!(core.ocr_enabled());
    assert!(block_on(core.image_text_preview(&item.id))
        .unwrap()
        .is_some());
    block_on(core.uninstall_extension("ocr")).unwrap();
    assert!(!core.ocr_enabled());
    assert!(!core.paths().extensions_dir().join("ocr").exists());
    assert!(block_on(core.image_text(&item.id)).unwrap().is_some());
    block_on(core.shutdown()).unwrap();
}

#[cfg(target_os = "windows")]
#[test]
fn local_package_uses_all_bundled_helpers_without_changing_installed_files() {
    let temp = tempfile::tempdir().unwrap();
    let local = temp.path().join("local-extensions");
    fs::create_dir(&local).unwrap();
    let mut store = ExtensionStore::load(temp.path().join("extensions"));
    store.local_dir = Some(local.clone());

    for id in ["screenshot", "translate", "wetype", "ocr"]
        .into_iter()
        .chain(OCR_TIERS)
    {
        let name = executable_name(id).unwrap();
        let bundled = local.join(&name);
        fs::write(&bundled, b"current").unwrap();
        assert!(store.resolve(id).is_none());
        let source = staged(&temp, "stage", b"download");
        store
            .install(id, "1.0.0", known(id).unwrap(), &source)
            .unwrap();
        assert_eq!(store.resolve(id).as_ref(), Some(&bundled));
        store.set_enabled(id, false).unwrap();
        assert!(store.resolve(id).is_none());
        store.set_enabled(id, true).unwrap();
        let normal = ExtensionStore::load(store.dir.clone());
        assert_eq!(fs::read(normal.resolve(id).unwrap()).unwrap(), b"download");
    }

    store.select_ocr(OcrTarget::History, "ocr-small").unwrap();
    store
        .select_ocr(OcrTarget::Screenshot, "ocr-medium")
        .unwrap();
    assert_eq!(store.resolve_ocr(), store.resolve("ocr-small"));
    assert_eq!(
        store.resolve_ppocr(OcrTarget::Screenshot).unwrap().1,
        local.join(executable_name("ocr-medium").unwrap())
    );
    fs::remove_file(local.join(executable_name("ocr-medium").unwrap())).unwrap();
    assert!(store.resolve_ppocr(OcrTarget::Screenshot).is_none());
    fs::remove_file(local.join(executable_name("screenshot").unwrap())).unwrap();
    assert!(store.resolve("screenshot").is_none());
}

#[cfg(target_os = "windows")]
#[test]
fn ocr_engine_resolution_keeps_feature_gate_and_falls_back() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let source = staged(&temp, "tiny", b"tiny");
    store
        .install("ocr-tiny", "1.0.0", OCR_PROTOCOL, &source)
        .unwrap();
    assert!(store.resolve_ocr().is_none());
    assert_eq!(
        store.resolve_ppocr(OcrTarget::Screenshot).unwrap().0,
        "ocr-tiny"
    );
    store.select_ocr(OcrTarget::History, "ocr-tiny").unwrap();
    let source = staged(&temp, "system", b"system");
    store
        .install("ocr", "1.0.0", OCR_PROTOCOL, &source)
        .unwrap();
    let system = store.resolve("ocr").unwrap();
    let tiny = store.resolve("ocr-tiny").unwrap();
    assert_eq!(store.resolve_ocr(), Some(tiny.clone()));
    store.set_enabled("ocr", false).unwrap();
    assert!(store.resolve_ocr().is_none());
    store.set_enabled("ocr", true).unwrap();
    store.set_enabled("ocr-tiny", false).unwrap();
    assert_eq!(store.resolve_ocr(), Some(system.clone()));
    store.set_enabled("ocr-tiny", true).unwrap();
    let mut entries = store.list();
    entries.get_mut("ocr-tiny").unwrap().protocol += 1;
    store.save(entries).unwrap();
    assert_eq!(store.resolve_ocr(), Some(system.clone()));
    let mut entries = store.list();
    entries.get_mut("ocr-tiny").unwrap().protocol = OCR_PROTOCOL;
    store.save(entries).unwrap();
    fs::remove_file(tiny).unwrap();
    assert_eq!(store.resolve_ocr(), Some(system));
    store.uninstall("ocr").unwrap();
    assert!(store.resolve_ocr().is_none());
}

#[cfg(target_os = "windows")]
#[test]
fn models_coexist_and_switch_independently_across_updates() {
    use OcrTarget::*;
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let install = |id: &str, version: &str| {
        let source = staged(&temp, "stage", id.as_bytes());
        store.install(id, version, OCR_PROTOCOL, &source).unwrap();
    };
    install("ocr", "1.0.0");
    assert!(store.resolve_ppocr(Screenshot).is_none());
    assert!(store.select_ocr(Screenshot, "ocr").is_err());
    for id in OCR_TIERS {
        install(id, "1.0.0");
    }
    assert_eq!(store.list().len(), 4);
    assert_eq!(store.resolve_ocr(), store.resolve("ocr"));
    store.select_ocr(History, "ocr-small").unwrap();
    for id in OCR_TIERS {
        store.select_ocr(Screenshot, id).unwrap();
        let reloaded = ExtensionStore::load(store.dir.clone());
        assert_eq!(reloaded.resolve_ppocr(Screenshot).unwrap().0, id);
        assert_eq!(reloaded.resolve_ocr(), store.resolve("ocr-small"));
    }
    install("ocr-tiny", "2.0.0");
    install("ocr-medium", "2.0.0");
    assert_eq!(store.resolve_ppocr(Screenshot).unwrap().0, "ocr-medium");
    store.select_ocr(History, "ocr").unwrap();
    assert_eq!(store.resolve_ocr(), store.resolve("ocr"));
    store.set_enabled("ocr-medium", false).unwrap();
    assert!(store.resolve_ppocr(Screenshot).is_none());
    store.select_ocr(Screenshot, "ocr-medium").unwrap();
    store.uninstall("ocr").unwrap();
    assert_eq!(store.resolve_ppocr(Screenshot).unwrap().0, "ocr-medium");
    store.uninstall("ocr-medium").unwrap();
    assert!(store.resolve_ppocr(Screenshot).is_none());
    assert!(store.select_ocr(Screenshot, "ocr-medium").is_err());
    store.select_ocr(Screenshot, "ocr-tiny").unwrap();
    let previous = store.list();
    assert!(store
        .install(
            "ocr-small",
            "3.0.0",
            OCR_PROTOCOL,
            &temp.path().join("missing")
        )
        .is_err());
    assert_eq!(store.list(), previous);
    fs::remove_file(store.resolve("ocr-tiny").unwrap()).unwrap();
    assert!(store.resolve_ppocr(Screenshot).is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn screenshots_use_the_system_engine_until_a_model_is_selected() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    let engine = || store.resolve_screenshot_ocr().map(|(id, _)| id);
    for id in ["ocr", "ocr-tiny"] {
        assert_ne!(engine(), Some(id));
        store
            .install(id, "1.0.0", OCR_PROTOCOL, &staged(&temp, "stage", b"x"))
            .unwrap();
        assert_eq!(engine(), Some("ocr"));
    }
    store.select_ocr(OcrTarget::Screenshot, "ocr-tiny").unwrap();
    assert_eq!(engine(), Some("ocr-tiny"));
    store.select_ocr(OcrTarget::Screenshot, "ocr").unwrap();
    assert_eq!(engine(), Some("ocr"));
}

#[cfg(target_os = "windows")]
#[test]
fn legacy_single_tier_is_used_for_both_until_explicitly_changed() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::load(temp.path().join("extensions"));
    store
        .install(
            "ocr-small",
            "1.0.0",
            OCR_PROTOCOL,
            &staged(&temp, "stage", b"model"),
        )
        .unwrap();
    let mut entries = store.list();
    entries.get_mut("ocr-small").unwrap().ocr_usage = None;
    store.save(entries).unwrap();
    let reloaded = ExtensionStore::load(store.dir.clone());
    for purpose in [OcrTarget::History, OcrTarget::Screenshot] {
        assert_eq!(reloaded.resolve_ppocr(purpose).unwrap().0, "ocr-small");
    }
    reloaded.set_enabled("ocr-small", false).unwrap();
    reloaded
        .select_ocr(OcrTarget::Screenshot, "ocr-small")
        .unwrap();
    assert!(reloaded.resolve_ppocr(OcrTarget::History).is_none());
    reloaded
        .select_ocr(OcrTarget::History, "ocr-small")
        .unwrap();
    reloaded.select_ocr(OcrTarget::History, "ocr").unwrap();
    assert!(reloaded.resolve_ppocr(OcrTarget::History).is_none());
    assert_eq!(
        reloaded.resolve_ppocr(OcrTarget::Screenshot).unwrap().0,
        "ocr-small"
    );
}
