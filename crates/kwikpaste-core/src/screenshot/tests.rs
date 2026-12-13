use super::*;
use crate::ocr::protocol::TextLine;
use crate::testing::{block_on, sample_png, Fixture};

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
