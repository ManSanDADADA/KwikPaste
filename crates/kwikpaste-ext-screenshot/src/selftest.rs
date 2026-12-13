//! 自测：`--selftest-screenshot <png>` 且 `KWIKPASTE_SELFTEST=1`。不接主程序，图片当作一块屏，
//! 放进普通窗口（不置顶、不全屏、不装键盘钩子），自动框选一块，把各阶段耗时写到 stderr，几秒后自己退出。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::App;

use crate::capture::{self, Capture, Frame, Monitor};
use crate::geometry::{Point, Rect};
use crate::overlay;

const FLAG: &str = "--selftest-screenshot";
const SHOW_FOR: Duration = Duration::from_secs(3);

/// 要自测的图片；没要求自测时为 `None`。
pub fn requested() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != FLAG {
        return None;
    }
    let path = args.next()?;
    if std::env::var_os("KWIKPASTE_SELFTEST").is_none_or(|value| value != "1") {
        log::warn!("{FLAG} needs KWIKPASTE_SELFTEST=1");
        return None;
    }
    Some(path.into())
}

pub fn run(path: &Path, cx: &mut App) {
    let started = Instant::now();
    let monitor = match load(path) {
        Ok(monitor) => monitor,
        Err(err) => {
            log::error!("selftest: {} could not be loaded: {err:#}", path.display());
            cx.quit();
            return;
        }
    };
    log::info!(
        "selftest: loaded {}×{} in {} ms",
        monitor.width,
        monitor.height,
        started.elapsed().as_millis()
    );
    let bounds = monitor.pixel_bounds();
    // 一个假窗口，单击时选中它。
    let window = Rect {
        left: bounds.width() / 10,
        top: bounds.height() / 10,
        right: bounds.width() / 2,
        bottom: bounds.height() / 2,
    };
    let capture = Capture {
        monitors: vec![monitor],
        windows: vec![window],
    };
    let Some((handle, session)) = overlay::open_selftest(capture, cx) else {
        cx.quit();
        return;
    };
    let _ = handle.update(cx, |_, window, _| {
        window.on_next_frame(move |_, _| {
            log::info!("selftest: first frame {} ms", started.elapsed().as_millis());
        });
    });

    let from = Point {
        x: bounds.width() / 4,
        y: bounds.height() / 4,
    };
    let to = Point {
        x: bounds.width() * 3 / 4,
        y: bounds.height() * 3 / 5,
    };
    let selected = session.update(cx, |session, cx| {
        session.press(0, from, 8, cx);
        session.moved(0, to, cx);
        session.released(to, cx);
        session.selection
    });
    log::info!("selftest: selected {selected:?}");

    let crop_started = Instant::now();
    let image =
        selected.and_then(|selection| session.read(cx).monitors.first()?.crop(selection.rect));
    let cropped = crop_started.elapsed();
    match image.map(|image| capture::encode_png(&image)) {
        Some(Ok(png)) => log::info!(
            "selftest: crop {} ms, png {} ms ({} bytes)",
            cropped.as_millis(),
            (crop_started.elapsed() - cropped).as_millis(),
            png.len()
        ),
        Some(Err(err)) => log::error!("selftest: png encoding failed: {err}"),
        None => log::error!("selftest: nothing was selected"),
    }

    cx.spawn(async move |cx| {
        cx.background_executor().timer(SHOW_FOR).await;
        log::info!(
            "selftest: closing after {} ms",
            started.elapsed().as_millis()
        );
        cx.update(overlay::close);
    })
    .detach();
}

fn load(path: &Path) -> anyhow::Result<Monitor> {
    let mut image = image::open(path)?.into_rgba8();
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let (width, height) = image.dimensions();
    Monitor::new(Frame {
        bounds: Rect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        },
        width,
        height,
        bgra: image.into_raw(),
        display: 0,
    })
    .ok_or_else(|| anyhow::anyhow!("the image has no pixels"))
}
