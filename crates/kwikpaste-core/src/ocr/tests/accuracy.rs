//! 在三档 Release 模型上按位置配对，逐行计算字符编辑距离。
//! 在 extensions/ppocr 构建后，从仓库根目录运行 cargo test -p kwikpaste-core screenshot_ocr_accuracy -- --ignored --nocapture。
use super::super::{
    client::Client,
    protocol::{Outcome, Request, Response, SCREENSHOT_JOB},
};
use std::path::Path;

// 每行的参考中心（原图像素）和逐字原文，保留大小写、空格与标点。
type Row = (u32, u32, &'static str);
const DOCS: &[Row] = &[
    (80, 51, "Getting started"),
    (70, 96, "Installation"),
    (83, 140, "Configuration"),
    (105, 184, "Keyboard shortcuts"),
    (92, 228, "Troubleshooting"),
    (432, 66, "Northwind Docs"),
    (397, 104, "Last updated December 2026"),
    (
        687,
        155,
        "Northwind keeps a searchable history of everything you copy. Press the shortcut to open",
    ),
    (
        680,
        182,
        "the panel, type a few letters to filter, and press Enter to paste the selected item into the",
    ),
    (383, 210, "app you were using."),
    (
        686,
        305,
        "Images, links and files are stored as well. Pinned items stay at the top of the list until you",
    ),
    (
        640,
        330,
        "unpin them, and sensitive text such as passwords can be hidden automatically.",
    ),
    (
        658,
        475,
        "Tip: hold Shift while scrolling to move through the history one page at a time.",
    ),
    (380, 605, "Download now"),
];
const SETTINGS: &[Row] = &[
    (201, 53, "Keyboard shortcuts"),
    (218, 101, "Press Ctrl+K to search across all projects."),
    (113, 182, "Action"),
    (485, 182, "Shortcut"),
    (760, 182, "Status"),
    (164, 240, "Open a new window"),
    (478, 240, "Ctrl+N"),
    (765, 240, "Enabled"),
    (140, 303, "Save changes"),
    (478, 303, "Ctrl+S"),
    (765, 303, "Enabled"),
    (140, 365, "Print preview"),
    (478, 365, "Ctrl+P"),
    (766, 365, "Disabled"),
    (171, 444, "Storage used: 72% of 500 GB"),
    (155, 522, "https://example.org/docs"),
    (820, 520, "Save changes"),
];
const SMALL: &[Row] = &[
    (80, 21, "Project preferences"),
    (356, 21, "Search all folders"),
    (80, 47, "Language settings"),
    (356, 47, "Create a new file"),
    (80, 73, "Review pending changes"),
    (356, 73, "Download the latest version"),
    (80, 99, "Enable notifications"),
    (356, 99, "Save a local copy"),
    (80, 125, "Remove this folder"),
    (356, 125, "Show file extensions"),
    (80, 151, "Sort by last update"),
    (356, 151, "Open the backup folder"),
    (80, 177, "Copy selected items"),
    (356, 177, "Manage keyboard shortcuts"),
    (80, 203, "Check network connection"),
    (356, 203, "Restore default settings"),
    (80, 229, "Current workspace"),
    (356, 229, "Open the command menu"),
    (80, 255, "Find the next result"),
    (356, 255, "Preview selected files"),
    (80, 281, "Choose another account"),
    (356, 281, "Pause background sync"),
    (80, 307, "Change the display language"),
    (356, 307, "Close all other tabs"),
    (80, 333, "Check for updates"),
    (356, 333, "Cancel the download"),
    (80, 359, "Keep both versions"),
    (356, 359, "Show advanced options"),
    (80, 385, "Automatically save changes"),
    (356, 385, "View the full report"),
];

/// 按 Unicode 字符计插入、删除、替换，漏检行按整行删除。
fn distance(reference: &str, actual: &str) -> usize {
    let mut costs = (0..=actual.chars().count()).collect::<Vec<_>>();
    for (i, a) in reference.chars().enumerate() {
        let mut diagonal = i;
        costs[0] = i + 1;
        for (j, b) in actual.chars().enumerate() {
            let next = (costs[j].min(costs[j + 1]) + 1).min(diagonal + usize::from(a != b));
            diagonal = std::mem::replace(&mut costs[j + 1], next);
        }
    }
    *costs.last().unwrap()
}

/// `limits` 是每张图允许的编辑数；没有上限时只报告结果。
fn measure(exe: &Path, limits: Option<[usize; 3]>) {
    let job = SCREENSHOT_JOB;
    let mut helper = Client::start_screenshot(exe).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kwikpaste-ext-screenshot/fixtures");
    for (index, (image, rows)) in [("en", DOCS), ("settings", SETTINGS), ("small", SMALL)]
        .into_iter()
        .enumerate()
    {
        let path = root
            .join(format!("screenshot-{image}.png"))
            .canonicalize()
            .unwrap();
        let (width, height) = image::image_dimensions(&path).unwrap();
        let at = std::time::Instant::now();
        let response = helper
            .request(&Request::Recognize {
                job_id: job.to_owned(),
                path: path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let Response::Recognize {
            outcome: Outcome::Done { lines, .. },
            ..
        } = response
        else {
            panic!("OCR unavailable: {response:?}");
        };
        assert!(!lines.is_empty());
        let mut actual = vec![String::new(); rows.len()];
        for line in lines {
            // 文本长度会影响水平中心，以基线距离为主，横坐标用于区分同一行上的列。
            let x = (line.quad[0][0] + line.quad[2][0]) * 0.5 * width as f32;
            let y = (line.quad[0][1] + line.quad[2][1]) * 0.5 * height as f32;
            let slot = rows
                .iter()
                .enumerate()
                .min_by_key(|(_, (cx, cy, _))| {
                    (((x - *cx as f32) * 0.13).powi(2) + (y - *cy as f32).powi(2)) as u32
                })
                .unwrap()
                .0;
            actual[slot].push_str(&line.text);
        }
        let chars: usize = rows.iter().map(|r| r.2.chars().count()).sum();
        let detected = actual.iter().filter(|s| !s.is_empty()).count();
        let errors: usize = rows
            .iter()
            .zip(&actual)
            .map(|(r, s)| distance(r.2, s))
            .sum();
        eprintln!(
            "{} {job} {image}: {detected}/{} lines, {errors}/{chars} edits, CER {:.2}%, {:?}",
            exe.file_stem().unwrap().to_string_lossy(),
            rows.len(),
            100. * errors as f64 / chars as f64,
            at.elapsed()
        );
        if let Some(limit) = limits.map(|limits| limits[index]) {
            assert_eq!(detected, rows.len(), "missing lines: {image}");
            assert!(
                errors <= limit,
                "{image}: {errors} edits exceed {limit}, {actual:?}"
            );
        }
    }
}

#[test]
#[ignore = "需要本机构建三档 PP-OCR Release 扩展"]
fn screenshot_ocr_accuracy() {
    // 固定截图和随包模型的逐图基线，标点和词间空格也计入错误。
    for (tier, limits) in [
        ("ocr-tiny", [1, 0, 1]),
        ("ocr-small", [1, 0, 0]),
        ("ocr-medium", [0, 0, 0]),
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../extensions/ppocr/target/release")
            .join(format!(
                "kwikpaste-ext-{tier}{}",
                std::env::consts::EXE_SUFFIX
            ));
        measure(&path, Some(limits));
    }
}

/// 系统引擎识别同一组截图，作为 PP-OCR 的对照。
#[test]
#[ignore = "需要先构建 kwikpaste-ext-ocr"]
fn screenshot_ocr_accuracy_system() {
    let current = std::env::current_exe().unwrap();
    let path = current
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("kwikpaste-ext-ocr{}", std::env::consts::EXE_SUFFIX));
    measure(&path, None);
}
