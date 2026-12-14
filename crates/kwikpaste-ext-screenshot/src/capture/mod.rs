//! 截屏：所有屏同一时刻各截一帧（BGRA），同时取顶层窗口列表（按 Z 序从上到下）。
//!
//! 「屏幕坐标」在 Windows 是物理像素，在 macOS 是 point（原点在主屏左上角、向下为正）；
//! 每块屏的截图按它的物理像素存，[`Monitor`] 负责两者换算。

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use std::sync::Arc;

use gpui::RenderImage;
use image::{ExtendedColorType, ImageEncoder as _, RgbImage, codecs::png};
use kwikpaste_ext_protocol::CaptureFailure;

#[cfg(target_os = "macos")]
use self::macos as platform;
#[cfg(target_os = "windows")]
use self::windows as platform;

use crate::geometry::{Point, Rect};

pub struct Capture {
    pub monitors: Vec<Monitor>,
    /// 截屏那一刻的顶层窗口（屏幕坐标），按 Z 序从上到下。
    pub windows: Vec<Rect>,
}

/// 平台截到的一块屏。
pub struct Frame {
    /// 屏幕坐标里的范围。
    pub bounds: Rect,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// GPUI `DisplayId` 的原始值，macOS 建窗时用。
    pub display: u64,
}

pub struct Monitor {
    pub bounds: Rect,
    pub width: u32,
    pub height: u32,
    pub image: Arc<RenderImage>,
    pub display: u64,
}

/// 截所有屏。某块屏失败只跳过它（平台层记日志），一块都没截到才算失败。
pub fn capture() -> Result<Capture, CaptureFailure> {
    let (frames, windows) = platform::capture()?;
    let monitors: Vec<_> = frames.into_iter().filter_map(Monitor::new).collect();
    if monitors.is_empty() {
        return Err(CaptureFailure::Other {
            message: "no screen could be captured".into(),
        });
    }
    Ok(Capture { monitors, windows })
}

impl Monitor {
    pub fn new(frame: Frame) -> Option<Self> {
        let Some(pixels) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) else {
            log::warn!(
                "a {}×{} frame has the wrong size",
                frame.width,
                frame.height
            );
            return None;
        };
        Some(Self {
            bounds: frame.bounds,
            width: frame.width,
            height: frame.height,
            image: Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])),
            display: frame.display,
        })
    }

    pub fn pixel_bounds(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        }
    }

    /// 截图像素 / 屏幕单位（Windows 为 1，Retina 为 2）。
    fn scale(&self) -> (f64, f64) {
        (
            f64::from(self.width) / f64::from(self.bounds.width().max(1)),
            f64::from(self.height) / f64::from(self.bounds.height().max(1)),
        )
    }

    /// 屏幕坐标里的矩形换成这块屏的像素，并与屏相交。
    pub fn to_pixels(&self, rect: Rect) -> Option<Rect> {
        let (sx, sy) = self.scale();
        let x = |value: i32| (f64::from(value - self.bounds.left) * sx).round() as i32;
        let y = |value: i32| (f64::from(value - self.bounds.top) * sy).round() as i32;
        Rect {
            left: x(rect.left),
            top: y(rect.top),
            right: x(rect.right),
            bottom: y(rect.bottom),
        }
        .intersect(self.pixel_bounds())
    }

    /// 这块屏的像素换成屏幕坐标。
    pub fn to_screen(&self, p: Point) -> Point {
        let (sx, sy) = self.scale();
        Point {
            x: self.bounds.left + (f64::from(p.x) / sx).floor() as i32,
            y: self.bounds.top + (f64::from(p.y) / sy).floor() as i32,
        }
    }

    /// 这块屏在整个桌面像素里的左上角，放大镜显示坐标用。
    pub fn pixel_origin(&self) -> Point {
        let (sx, sy) = self.scale();
        Point {
            x: (f64::from(self.bounds.left) * sx).round() as i32,
            y: (f64::from(self.bounds.top) * sy).round() as i32,
        }
    }

    /// 一个像素的 RGB；越界为 `None`。
    pub fn rgb(&self, p: Point) -> Option<[u8; 3]> {
        if !self.pixel_bounds().contains(p) {
            return None;
        }
        let index = (p.y as usize * self.width as usize + p.x as usize) * 4;
        let bgra = self.image.as_bytes(0)?.get(index..index + 4)?;
        Some([bgra[2], bgra[1], bgra[0]])
    }

    /// 按像素裁出一块，转成 RGB。
    pub fn crop(&self, rect: Rect) -> Option<RgbImage> {
        let rect = rect.intersect(self.pixel_bounds())?;
        let bytes = self.image.as_bytes(0)?;
        let stride = self.width as usize * 4;
        let mut rgb = Vec::with_capacity(rect.width() as usize * rect.height() as usize * 3);
        for y in rect.top as usize..rect.bottom as usize {
            let row = bytes
                .get(y * stride + rect.left as usize * 4..y * stride + rect.right as usize * 4)?;
            for bgra in row.chunks_exact(4) {
                rgb.extend_from_slice(&[bgra[2], bgra[1], bgra[0]]);
            }
        }
        RgbImage::from_raw(rect.width() as u32, rect.height() as u32, rgb)
    }

    /// 按像素裁出一块 BGRA（马赛克、模糊用）；`rect` 要整个在这块屏里。
    pub fn bgra(&self, rect: Rect) -> Option<Vec<u8>> {
        if rect.intersect(self.pixel_bounds()) != Some(rect) {
            return None;
        }
        let bytes = self.image.as_bytes(0)?;
        let stride = self.width as usize * 4;
        let mut bgra = Vec::with_capacity(rect.width() as usize * rect.height() as usize * 4);
        for y in rect.top as usize..rect.bottom as usize {
            bgra.extend_from_slice(
                bytes.get(
                    y * stride + rect.left as usize * 4..y * stride + rect.right as usize * 4,
                )?,
            );
        }
        Some(bgra)
    }
}

/// 光标下最上层的窗口与这块屏相交的部分（像素）。
pub fn window_at(windows: &[Rect], monitor: &Monitor, p: Point) -> Option<Rect> {
    let screen = monitor.to_screen(p);
    windows
        .iter()
        .find(|window| window.contains(screen))
        .and_then(|window| monitor.to_pixels(*window))
}

/// 截图选区编码成 PNG：截屏内容大多是界面，快速压缩已经足够小。
pub fn encode_png(image: &RgbImage) -> image::ImageResult<Vec<u8>> {
    let mut png = Vec::new();
    png::PngEncoder::new_with_quality(
        &mut png,
        png::CompressionType::Fast,
        png::FilterType::Adaptive,
    )
    .write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        ExtendedColorType::Rgb8,
    )?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(bounds: Rect, width: u32, height: u32) -> Monitor {
        let mut bgra = vec![0; width as usize * height as usize * 4];
        // 像素 (x, y) 的 B、G、R 分别是 x、y、7。
        for (index, pixel) in bgra.chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(&[
                (index % width as usize) as u8,
                (index / width as usize) as u8,
                7,
                255,
            ]);
        }
        Monitor::new(Frame {
            bounds,
            width,
            height,
            bgra,
            display: 0,
        })
        .expect("a valid frame")
    }

    #[test]
    fn crop_converts_bgra_to_rgb_and_stays_inside_the_screen() {
        let screen = monitor(
            Rect {
                left: 0,
                top: 0,
                right: 8,
                bottom: 4,
            },
            8,
            4,
        );
        let image = screen
            .crop(Rect {
                left: 6,
                top: 2,
                right: 20,
                bottom: 3,
            })
            .expect("a crop");
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.as_raw(), &vec![7, 2, 6, 7, 2, 7]);
        assert_eq!(screen.rgb(Point { x: 1, y: 3 }), Some([7, 3, 1]));
        assert_eq!(screen.rgb(Point { x: 8, y: 0 }), None);
    }

    #[test]
    fn windows_are_clipped_to_the_monitor_in_its_pixels() {
        // Retina：100×50 point 的屏，截图 200×100 像素，位于主屏右边。
        let screen = monitor(
            Rect {
                left: 100,
                top: 0,
                right: 200,
                bottom: 50,
            },
            200,
            100,
        );
        let windows = [
            Rect {
                left: 150,
                top: 10,
                right: 300,
                bottom: 20,
            },
            Rect {
                left: 0,
                top: 0,
                right: 200,
                bottom: 50,
            },
        ];
        assert_eq!(
            window_at(&windows, &screen, Point { x: 120, y: 30 }),
            Some(Rect {
                left: 100,
                top: 20,
                right: 200,
                bottom: 40,
            })
        );
        assert_eq!(
            window_at(&windows, &screen, Point { x: 10, y: 10 }),
            Some(screen.pixel_bounds())
        );
    }
}
