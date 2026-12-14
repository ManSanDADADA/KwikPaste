//! 译文排版：每段译文盖在原文的段落框上，背景色和文字色取自截图，字号缩到放得下。
//!
//! - 背景色：段落框外侧 2 像素一圈的中位色（只取截图内的部分；一圈都在截图外时取框内的中位色）。
//! - 文字色：框内与背景色 RGB 距离大于 60 的像素里，离背景最远的四分之一的中位色（抗锯齿的笔画边缘
//!   比笔画本身多，全取会偏向底色）；取不到或与背景对比度低于 3:1 时，按背景用黑色或白色。
//! - 字号：从行高中位数的 0.95 倍开始（识字框贴着笔画，高度约等于原文字号），行距 1.25，按框宽折行；放不下每次减 0.5，最小 9；
//!   最小字号还放不下时框向下延伸。

use crate::geometry::{Point, Rect};

pub type Rgb = [u8; 3];

const RING: i32 = 2;
const TEXT_DISTANCE: u32 = 60;
const MIN_CONTRAST: f32 = 3.;

pub const START_RATIO: f32 = 0.95;
pub const LINE_HEIGHT: f32 = 1.25;
const STEP: f32 = 0.5;
const MIN_SIZE: f32 = 9.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub background: Rgb,
    pub text: Rgb,
}

/// 取 `area` 的背景色和文字色；`image` 是截图的范围，`pixel` 读一个像素。
pub fn sample(area: Rect, image: Rect, pixel: impl Fn(Point) -> Option<Rgb>) -> Colors {
    let pixel = &pixel;
    let area = area.intersect(image).unwrap_or_default();
    let outer = Rect {
        left: area.left - RING,
        top: area.top - RING,
        right: area.right + RING,
        bottom: area.bottom + RING,
    }
    .intersect(image)
    .unwrap_or_default();

    let mut ring = Median::default();
    for y in outer.top..outer.bottom {
        for x in outer.left..outer.right {
            let at = Point { x, y };
            if !area.contains(at)
                && let Some(rgb) = pixel(at)
            {
                ring.add(rgb);
            }
        }
    }
    let inside = || {
        (area.top..area.bottom)
            .flat_map(move |y| (area.left..area.right).map(move |x| Point { x, y }))
            .filter_map(pixel)
    };
    let background = ring.get().unwrap_or_else(|| {
        let mut all = Median::default();
        inside().for_each(|rgb| all.add(rgb));
        all.get().unwrap_or([255; 3])
    });

    let mut by_distance = [0u32; 442];
    for rgb in inside() {
        let d = distance(rgb, background);
        if d > TEXT_DISTANCE
            && let Some(count) = by_distance.get_mut(d as usize)
        {
            *count += 1;
        }
    }
    let total: u32 = by_distance.iter().sum();
    let mut seen = 0;
    let cut = by_distance
        .iter()
        .position(|count| {
            seen += count;
            seen > 0 && seen >= total - total / 4
        })
        .unwrap_or(0) as u32;
    let mut text = Median::default();
    inside()
        .filter(|rgb| {
            let d = distance(*rgb, background);
            d > TEXT_DISTANCE && d >= cut
        })
        .for_each(|rgb| text.add(rgb));
    let text = text
        .get()
        .filter(|text| contrast(*text, background) >= MIN_CONTRAST)
        .unwrap_or_else(|| {
            if contrast([0; 3], background) >= contrast([255; 3], background) {
                [0; 3]
            } else {
                [255; 3]
            }
        });
    Colors { background, text }
}

/// 逐通道的中位数，用直方图算，大段落也不用排序。
struct Median {
    counts: [[u32; 256]; 3],
    total: u32,
}

impl Default for Median {
    fn default() -> Self {
        Self {
            counts: [[0; 256]; 3],
            total: 0,
        }
    }
}

impl Median {
    fn add(&mut self, rgb: Rgb) {
        for (counts, value) in self.counts.iter_mut().zip(rgb) {
            if let Some(count) = counts.get_mut(usize::from(value)) {
                *count += 1;
            }
        }
        self.total += 1;
    }

    fn get(&self) -> Option<Rgb> {
        if self.total == 0 {
            return None;
        }
        let half = self.total.div_ceil(2);
        Some(self.counts.map(|counts| {
            let mut seen = 0;
            counts
                .iter()
                .position(|count| {
                    seen += count;
                    seen >= half
                })
                .map_or(0, |value| value as u8)
        }))
    }
}

fn distance(a: Rgb, b: Rgb) -> u32 {
    let squared: u32 = a
        .iter()
        .zip(b)
        .map(|(a, b)| u32::from(a.abs_diff(b)).pow(2))
        .sum();
    squared.isqrt()
}

/// WCAG 对比度。
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(rgb: Rgb) -> f32 {
    let [r, g, b] = rgb.map(|channel| {
        let c = f32::from(channel) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 排好的一段：字号和框高（逻辑像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub font_size: f32,
    pub height: f32,
}

/// 在 `height` 高的框里找字号：从 `start` 起，`rows(字号)` 给出按框宽折出的行数。
pub fn fit(height: f32, start: f32, mut rows: impl FnMut(f32) -> usize) -> Fit {
    let mut font_size = start.max(MIN_SIZE);
    loop {
        let needed = rows(font_size) as f32 * font_size * LINE_HEIGHT;
        if needed <= height || font_size <= MIN_SIZE {
            return Fit {
                font_size,
                height: needed.max(height),
            };
        }
        font_size = (font_size - STEP).max(MIN_SIZE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: Rect = Rect {
        left: 0,
        top: 0,
        right: 40,
        bottom: 20,
    };

    /// 白底，10..30 × 5..15 的段落框里竖着几道深灰的笔画。
    fn page(at: Point) -> Option<Rgb> {
        let stroke = (10..30).contains(&at.x) && (5..15).contains(&at.y) && at.x % 3 == 0;
        IMAGE.contains(at).then_some(if stroke {
            [40, 40, 40]
        } else {
            [255, 255, 255]
        })
    }

    fn area(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn colors_come_from_the_ring_and_the_strokes() {
        let colors = sample(area(10, 5, 30, 15), IMAGE, page);
        assert_eq!(
            colors,
            Colors {
                background: [255; 3],
                text: [40; 3],
            }
        );
    }

    #[test]
    fn antialiased_edges_do_not_lighten_the_text() {
        // 每道笔画一列实色、两列半灰的边缘：取笔画本身的颜色，不取边缘的灰。
        let soft = |at: Point| {
            let inside = (10..30).contains(&at.x) && (5..15).contains(&at.y);
            IMAGE.contains(at).then_some(match at.x % 4 {
                0 if inside => [30, 30, 30],
                1 | 2 if inside => [150, 150, 150],
                _ => [255, 255, 255],
            })
        };
        assert_eq!(sample(area(10, 5, 30, 15), IMAGE, soft).text, [30; 3]);
    }

    #[test]
    fn a_box_filling_the_screenshot_takes_its_background_from_inside() {
        let solid = |at: Point| IMAGE.contains(at).then_some([20, 30, 200]);
        let colors = sample(IMAGE, IMAGE, solid);
        assert_eq!(colors.background, [20, 30, 200]);
        // 没有文字像素：深蓝底上用白字。
        assert_eq!(colors.text, [255; 3]);
    }

    #[test]
    fn low_contrast_text_falls_back_to_black_or_white() {
        // 浅灰底上的“文字”与底色距离够大但对比度不到 3:1：退回黑字。
        let faint = |at: Point| {
            let stroke = (10..30).contains(&at.x) && (5..15).contains(&at.y) && at.x % 3 == 0;
            IMAGE.contains(at).then_some(if stroke {
                [150, 150, 150]
            } else {
                [230, 230, 230]
            })
        };
        let colors = sample(area(10, 5, 30, 15), IMAGE, faint);
        assert_eq!(colors.background, [230; 3]);
        assert_eq!(colors.text, [0; 3]);
    }

    #[test]
    fn the_font_shrinks_until_the_rows_fit() {
        // 30 个字、每字宽等于字号，框宽 200：字号 20 折 3 行要 75 高，放不进 60；缩到 16 正好。
        let rows = |size: f32| (30. * size / 200.).ceil() as usize;
        assert_eq!(
            fit(60., 20., rows),
            Fit {
                font_size: 16.,
                height: 60.,
            }
        );
        // 放得下就不缩。
        assert_eq!(
            fit(100., 20., rows),
            Fit {
                font_size: 20.,
                height: 100.,
            }
        );
    }

    #[test]
    fn the_font_stops_at_nine_pixels_and_the_box_grows() {
        let fit = fit(20., 16., |_| 4);
        assert_eq!(fit.font_size, 9.);
        assert_eq!(fit.height, 4. * 9. * LINE_HEIGHT);
        // 起始字号本来就小：直接从 9 开始。
        assert_eq!(super::fit(100., 6., |_| 1).font_size, 9.);
    }
}
