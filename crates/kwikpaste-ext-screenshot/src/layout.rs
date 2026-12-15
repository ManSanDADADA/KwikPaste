//! 译文排版。按原图像素采样，先找可用空间，再在逻辑像素里确定字号和行距。
//! 原始文字、已排好的译文、打码区和分隔线都是不可侵占的边界。

use crate::geometry::{Point, Rect};

pub type Rgb = [u8; 3];

const RING: i32 = 2;
const TEXT_DISTANCE: u32 = 60;
const MIN_CONTRAST: f32 = 4.5;

pub const START_RATIO: f32 = 1.;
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

/// 背景变化平缓时用两个端点复原渐变。边缘跳色通常是边框或邻近图标，不做插值。
pub fn gradient(
    area: Rect,
    image: Rect,
    pixel: impl Fn(Point) -> Option<Rgb>,
) -> Option<(f32, Rgb, Rgb)> {
    let edge = |horizontal: bool| -> Option<(u32, Rgb, Rgb)> {
        let length = if horizontal {
            area.width()
        } else {
            area.height()
        };
        if length < 12 {
            return None;
        }
        let sample = |i: i32| {
            let mut median = Median::default();
            let mid = (length - 1) * i / 4;
            for at in (mid - 2).max(0)..=(mid + 2).min(length - 1) {
                for offset in [1, 2] {
                    let points = if horizontal {
                        [
                            Point {
                                x: area.left + at,
                                y: area.top - offset,
                            },
                            Point {
                                x: area.left + at,
                                y: area.bottom + offset - 1,
                            },
                        ]
                    } else {
                        [
                            Point {
                                x: area.left - offset,
                                y: area.top + at,
                            },
                            Point {
                                x: area.right + offset - 1,
                                y: area.top + at,
                            },
                        ]
                    };
                    for p in points {
                        if image.contains(p)
                            && let Some(rgb) = pixel(p)
                        {
                            median.add(rgb);
                        }
                    }
                }
            }
            median.get()
        };
        let a = sample(0)?;
        let b = sample(4)?;
        let span = distance(a, b);
        if !(7..=155).contains(&span) {
            return None;
        }
        for i in 1..4 {
            let expected = std::array::from_fn(|c| {
                ((i32::from(a[c]) * (4 - i) + i32::from(b[c]) * i) / 4) as u8
            });
            if distance(sample(i)?, expected) > 9 {
                return None;
            }
        }
        Some((span, a, b))
    };
    [true, false]
        .into_iter()
        .filter_map(|horizontal| {
            let (span, a, b) = edge(horizontal)?;
            Some((span, if horizontal { 90. } else { 180. }, a, b))
        })
        .max_by_key(|t| t.0)
        .map(|(_, angle, a, b)| (angle, a, b))
}

/// 同级的轻微高度抖动（OCR 框包含不同的上、下伸部）用相邻档位的中位数消除。
pub fn font_heights(paragraphs: &[crate::paragraphs::Paragraph]) -> Vec<f32> {
    let mut heights = paragraphs.iter().map(|p| p.line_height).collect::<Vec<_>>();
    use crate::paragraphs::Kind::*;
    for kind in [Heading, Label, Cell, Body] {
        let mut order: Vec<_> = paragraphs
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (p.kind == kind).then_some(i))
            .collect();
        order.sort_by(|&a, &b| heights[a].total_cmp(&heights[b]));
        let mut remaining = order.as_slice();
        while let Some(&first) = remaining.first() {
            let ceiling = heights[first] * 1.35;
            let n = remaining.partition_point(|&i| heights[i] <= ceiling).max(1);
            // 小字的最矮框常常不含下伸部，用该组的中位高度再吸收一次相近的框。
            let upper = heights[remaining[n / 2]] * 1.26;
            let n = remaining.partition_point(|&i| heights[i] <= upper).max(n);
            let (group, rest) = remaining.split_at(n);
            let median = heights[group[n / 2]];
            for &i in group {
                heights[i] = median;
            }
            remaining = rest;
        }
    }
    heights
}

/// 可用空间只向空白处扩展。每一列和每一行都检查背景，遇到控件边缘或其他内容立即停下。
pub fn room(
    area: Rect,
    clip: Rect,
    obstacles: &[Rect],
    background: Rgb,
    pixel: impl Fn(Point) -> Option<Rgb>,
) -> Rect {
    let mut bounds = area;
    let mut right = clip.right.min(area.right + area.height().min(80) * 5);
    let mut bottom = clip.bottom.min(area.bottom + area.height().min(80));
    for other in obstacles {
        if other.left >= area.right && other.top < area.bottom && other.bottom > area.top {
            right = right.min(other.left - 1);
        }
    }
    let blank = |x, y| pixel(Point { x, y }).is_some_and(|rgb| distance(rgb, background) < 22);
    for x in area.right..right {
        if !(area.top..area.bottom).all(|y| blank(x, y)) {
            break;
        }
        bounds.right = x + 1;
    }
    for other in obstacles {
        if other.top >= area.bottom && other.left < bounds.right && other.right > area.left {
            bottom = bottom.min(other.top - 1);
        }
    }
    for y in area.bottom..bottom {
        if !(area.left..bounds.right).all(|x| blank(x, y)) {
            break;
        }
        bounds.bottom = y + 1;
    }
    bounds
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub font_size: f32,
    pub line_height: f32,
    pub width: f32,
    pub height: f32,
}

/// 同一字号先尝试原框，再用可用的宽度，最后压缩行距或缩字号。无法放下时不画覆盖块。
pub fn fit(
    base: (f32, f32),
    room: (f32, f32),
    start: f32,
    mut rows: impl FnMut(f32, f32) -> usize,
) -> Option<Fit> {
    let mut font_size = start.max(MIN_SIZE);
    let minimum = MIN_SIZE.max(font_size * 0.72);
    loop {
        let mut best = None;
        for width in [base.0, room.0] {
            if width <= 1. {
                continue;
            }
            let count = rows(font_size, width).max(1) as f32;
            let line_height = (base.1 / count).clamp(font_size * 1.12, font_size * LINE_HEIGHT);
            let needed = line_height * count;
            if needed <= room.1 {
                let fit = Fit {
                    font_size,
                    line_height,
                    width,
                    height: base.1.max(needed),
                };
                if needed <= base.1 {
                    return Some(fit);
                }
                if best.is_none_or(|old: Fit| fit.height < old.height) {
                    best = Some(fit);
                }
            }
            if base.0 == room.0 {
                break;
            }
        }
        if best.is_some() || font_size <= minimum {
            return best;
        }
        font_size = (font_size - STEP).max(minimum);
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
    fn small_labels_with_descenders_keep_the_same_size() {
        use crate::paragraphs::{Area, Kind, Paragraph};
        let labels = [10., 11., 12., 12., 12., 14., 15., 20.].map(|line_height| Paragraph {
            text: String::new(),
            area: Area::default(),
            lines: vec![],
            line_height,
            kind: Kind::Cell,
        });
        assert_eq!(
            font_heights(&labels),
            [12., 12., 12., 12., 12., 12., 12., 20.]
        );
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
    fn spare_width_wins_over_shrinking_and_overflow_is_explicit() {
        let rows = |size: f32, width: f32| (30. * size / width).ceil() as usize;
        let fit = fit((200., 60.), (300., 60.), 20., rows).unwrap();
        assert_eq!(fit.font_size, 20.);
        assert_eq!(fit.width, 300.);
        assert!(super::fit((40., 20.), (40., 20.), 16., |_, _| 4).is_none());
        assert_eq!(
            super::fit((40., 100.), (40., 100.), 6., |_, _| 1)
                .unwrap()
                .font_size,
            9.
        );
    }

    #[test]
    fn expansion_stops_at_ui_edges_and_other_blocks() {
        let white = [255; 3];
        let a = area(1, 1, 10, 10);
        let room = room(a, IMAGE, &[area(20, 1, 35, 15)], white, |p| {
            Some(if p.y == 13 { [0; 3] } else { white })
        });
        assert_eq!(room, area(1, 1, 19, 13));
        assert!(room.intersect(area(20, 1, 35, 15)).is_none());
    }

    #[test]
    fn smooth_backgrounds_follow_the_ramp_but_dividers_do_not() {
        let a = area(4, 5, 36, 15);
        let ramp = gradient(a, IMAGE, |p| Some([p.x as u8 * 2, 120, 240])).unwrap();
        assert_eq!(ramp.0, 90.);
        assert!(ramp.1[0] < ramp.2[0]);
        assert!(
            gradient(a, IMAGE, |p| Some([
                if p.x < 20 { 10 } else { 110 },
                120,
                240
            ]))
            .is_none()
        );
    }
}
