//! 译文排版和绘制共用同一组位置。留空、未改写或无法安全容纳的段落只提供悬停卡片。
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, FontWeight, Hsla, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, TextRun, Window, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px, size,
};
use kwikpaste_ui::wrap_rows;

use super::view::logical;
use crate::annotate::paint::ui_font;
use crate::capture::Monitor;
use crate::geometry::{Point, Rect};
use crate::layout::{self, Rgb};
use crate::paragraphs::{Area, Kind, Paragraph, padding};

#[derive(Clone)]
pub(super) struct Patch {
    pub bounds: Bounds<Pixels>,
    pub overflow: bool,
    body: Option<Rc<Body>>,
}

struct Body {
    placed: Rect,
    paper: Vec<(Bounds<Pixels>, gpui::Background)>,
    ink: Hsla,
    fit: layout::Fit,
    text: SharedString,
    weight: FontWeight,
    centered: bool,
    multiline: bool,
}

impl Patch {
    /// 按原文行分别擦底，段落末尾的留白和行间的装饰保留原图。
    pub fn element(&self) -> Option<AnyElement> {
        let body = self.body.as_ref()?;
        let bounds = self.bounds;
        Some(
            div()
                .absolute()
                .size_full()
                .children(body.paper.iter().map(|(line, bg)| {
                    div()
                        .absolute()
                        .left(line.left())
                        .top(line.top())
                        .w(line.size.width)
                        .h(line.size.height)
                        .bg(*bg)
                }))
                .child(
                    div()
                        .absolute()
                        .left(bounds.left())
                        .top(bounds.top())
                        .w(bounds.size.width)
                        .h(bounds.size.height)
                        .flex()
                        .flex_col()
                        .when(!body.multiline, |el| el.justify_center())
                        .overflow_hidden()
                        .text_color(body.ink)
                        .font(ui_font())
                        .font_weight(body.weight)
                        .text_size(px(body.fit.font_size))
                        .line_height(px(body.fit.line_height))
                        .when(body.centered, |el| el.text_center())
                        .whitespace_nowrap()
                        .child(body.text.clone()),
                )
                .into_any_element(),
        )
    }
}

fn pixels(area: Area) -> Rect {
    Rect {
        left: area.left.floor() as i32,
        top: area.top.floor() as i32,
        right: area.right.ceil() as i32,
        bottom: area.bottom.ceil() as i32,
    }
}

/// 按两段实际笔画间的中线平分紧邻的内边距。原始框本身重叠时保守地保留原图。
fn padded(area: Rect, ink: Rect, others: &[Rect], index: usize) -> Option<Rect> {
    let mut a = area;
    for (i, &b) in others.iter().enumerate() {
        // 相邻段落也可能往外补最多四个像素，双方都要在中线停下。
        let margin = Rect {
            left: b.left - 4,
            right: b.right + 4,
            top: b.top - 4,
            bottom: b.bottom + 4,
        };
        if i == index || area.intersect(margin).is_none() {
            continue;
        }
        if b.top >= ink.bottom {
            a.bottom = a.bottom.min((b.top + ink.bottom) / 2);
        } else if b.bottom <= ink.top {
            a.top = a.top.max((b.bottom + ink.top) / 2);
        } else if b.left >= ink.right {
            a.right = a.right.min((b.left + ink.right) / 2);
        } else if b.right <= ink.left {
            a.left = a.left.max((b.right + ink.left) / 2);
        } else {
            return None;
        }
    }
    Some(a)
}

/// 原图颜色只用于图片内容，不参与界面配色。
pub(super) fn color([r, g, b]: Rgb) -> Hsla {
    gpui::rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// 中西文之间加窄空格，仅用于量宽和绘制，复制时仍返回未改写的译文。
fn display_text(text: &str) -> String {
    let han = |c: char| matches!(c, '\u{3400}'..='\u{9fff}');
    let mut display = String::with_capacity(text.len());
    let mut previous = ' ';
    for c in text.chars() {
        if (han(previous) && c.is_ascii_alphabetic()) || (previous.is_ascii_alphabetic() && han(c))
        {
            display.push('\u{2009}');
        }
        display.push(c);
        previous = c;
    }
    display
}

struct Page<'a> {
    screen: &'a Monitor,
    clip: Rect,
    scale: f32,
    window: &'a Window,
    cx: &'a App,
}

impl Page<'_> {
    /// 统一使用屏幕物理像素取样，最后一次转换为逻辑像素。分隔线和图标限制扩张。
    fn arrange(
        &self,
        p: &Paragraph,
        text: &str,
        base: Rect,
        occupied: &[Rect],
        height: f32,
    ) -> Option<Patch> {
        let k = self.scale;
        let sample = |at| self.screen.rgb(at);
        let colors = layout::sample(base, self.clip, sample);
        let space = layout::room(base, self.clip, occupied, colors.background, sample);
        let dimensions = |r: Rect| (r.width() as f32 / k, r.height() as f32 / k);
        let weight = if p.kind == Kind::Heading {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };
        let display = display_text(text);
        let text = display.as_str();
        let rows = |font_size: f32, width: f32| {
            let rows = wrap_rows(text, px(width), px(font_size), self.cx);
            for row in &rows {
                let line = text.get(row.clone()).unwrap_or_default();
                let mut font = ui_font();
                font.weight = weight;
                let run = TextRun {
                    len: line.len(),
                    font,
                    ..Default::default()
                };
                if self
                    .window
                    .text_system()
                    .layout_line(line, px(font_size), &[run], None)
                    .width
                    > px(width)
                {
                    return usize::MAX;
                }
            }
            rows.len()
        };
        let center = (p.lines.len() == 1 && p.kind != Kind::Body)
            .then(|| control_center(base, self.clip, colors.background, sample))
            .flatten();
        let ratio = match p.kind {
            Kind::Heading | Kind::Body => layout::START_RATIO,
            Kind::Cell | Kind::Label => 0.90,
        };
        let start = ratio * height / k;
        // 擦底留有容错边距，译文起点仍跟着原文的左边缘。
        let pad = padding(p.line_height, p.lines.len() > 1);
        let inset = pad.round() as i32;
        let mut text_box = Rect {
            left: (base.left + inset).min(base.right - 1),
            ..base
        };
        let mut centered = false;
        if let Some(x) = center {
            let radius = (x - base.left).min(base.right - x);
            let inner = Rect {
                left: x - radius,
                right: x + radius,
                ..base
            };
            if radius > 0 && rows(start, dimensions(inner).0) == 1 {
                text_box = inner;
                centered = true;
            }
        }
        let fit = layout::fit(
            dimensions(text_box),
            if centered {
                dimensions(text_box)
            } else {
                dimensions(Rect {
                    left: text_box.left,
                    ..space
                })
            },
            start,
            rows,
        )?;
        let placed = Rect {
            right: (text_box.left + (fit.width * k).ceil() as i32).min(space.right),
            bottom: (base.top + (fit.height * k).ceil() as i32).min(space.bottom),
            ..base
        };
        let text = wrap_rows(text, px(fit.width), px(fit.font_size), self.cx)
            .into_iter()
            .filter_map(|row| text.get(row))
            .collect::<Vec<_>>()
            .join("\n");
        let bounds = Bounds::new(
            logical(text_box, k).origin,
            size(px(fit.width), px(fit.height)),
        );
        let paper = p
            .lines
            .iter()
            .filter_map(|line| {
                let pad = pad.ceil() as i32;
                let ink = pixels(*line);
                let rect = Rect {
                    left: ink.left - pad,
                    top: ink.top - pad,
                    right: ink.right + pad,
                    bottom: ink.bottom + pad,
                }
                .intersect(base)?;
                let bg = match layout::gradient(rect, self.clip, sample) {
                    Some((angle, from, to)) => linear_gradient(
                        angle,
                        linear_color_stop(color(from), 0.),
                        linear_color_stop(color(to), 1.),
                    ),
                    None => gpui::solid_background(color(colors.background)),
                };
                Some((logical(rect, k), bg))
            })
            .collect();
        let body = Body {
            placed,
            paper,
            ink: color(colors.text),
            fit,
            text: text.into(),
            weight,
            centered,
            multiline: p.lines.len() > 1,
        };
        Some(Patch {
            bounds,
            body: Some(Rc::new(body)),
            overflow: false,
        })
    }
}

/// 左右紧邻相同底色、并在相近距离同时遇到边界的短标签按按钮居中。
fn control_center(
    rect: Rect,
    clip: Rect,
    bg: Rgb,
    sample: impl Fn(Point) -> Option<Rgb>,
) -> Option<i32> {
    let mid = (rect.top + rect.bottom) / 2;
    let limit = rect.height() * 2;
    let edge = |start: i32, step: i32| {
        // 沿着渐变逐像素比较，直接与中点比较会把渐变误判成边框。
        let mut previous = bg;
        for n in 0..limit {
            let p = Point {
                x: start + step * n,
                y: mid,
            };
            if !clip.contains(p) {
                return None;
            }
            let rgb = sample(p)?;
            let threshold = if n == 0 { 64 } else { 22 };
            if rgb
                .iter()
                .zip(previous)
                .any(|(&v, b)| v.abs_diff(b) > threshold)
            {
                return Some(n);
            }
            previous = rgb;
        }
        None
    };
    match (edge(rect.left - 1, -1), edge(rect.right, 1)) {
        (Some(a), Some(b)) if a.min(b) > 1 && (a - b).abs() <= rect.height() * 2 / 3 => {
            Some((rect.left + rect.right + b - a) / 2)
        }
        _ => None,
    }
}

/// 先为所有原文占位，包括不翻译的原文；每个成功的排版再登记新增的占位。
pub(super) fn lay_out(
    paragraphs: &[Paragraph],
    texts: &[String],
    prefix: &[Patch],
    screen: &Monitor,
    clip: Rect,
    masks: &[Rect],
    (window, cx): (&Window, &App),
) -> Vec<Patch> {
    let scale = super::view::scale(screen, window);
    let page = Page {
        screen,
        clip,
        scale,
        window,
        cx,
    };
    let heights = layout::font_heights(paragraphs);
    let mut ink: Vec<_> = paragraphs
        .iter()
        .map(|p| {
            p.lines
                .iter()
                .copied()
                .map(pixels)
                .reduce(|a, b| Rect {
                    left: a.left.min(b.left),
                    top: a.top.min(b.top),
                    right: a.right.max(b.right),
                    bottom: a.bottom.max(b.bottom),
                })
                .unwrap_or_default()
        })
        .collect();
    ink.extend_from_slice(masks);
    let bases: Vec<_> = paragraphs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let rect = pixels(p.area).intersect(clip)?;
            padded(rect, *ink.get(i)?, &ink, i)
        })
        .collect();
    let mut occupied: Vec<_> = bases
        .iter()
        .zip(&ink)
        .map(|(base, &ink)| base.unwrap_or(ink))
        .collect();
    occupied.extend_from_slice(masks);
    let mut patches = Vec::with_capacity(paragraphs.len());
    // 后一段的可用空间取决于前面已排好的段落，复用时必须同时恢复它们的占位。
    patches.extend_from_slice(prefix);
    occupied.extend(prefix.iter().filter_map(|p| Some(p.body.as_ref()?.placed)));
    for (i, ((p, &base), height)) in paragraphs
        .iter()
        .zip(&bases)
        .zip(heights)
        .enumerate()
        .skip(prefix.len())
    {
        let text = texts.get(i).map_or("", |t| t.trim());
        let changed = !text.is_empty() && text != p.text;
        if changed
            && let Some(rect) = base
            && let Some(patch) = page.arrange(p, text, rect, &occupied, height)
        {
            if let Some(body) = &patch.body {
                occupied.push(body.placed);
            }
            patches.push(patch);
        } else {
            patches.push(Patch {
                bounds: logical(pixels(p.area), scale),
                body: None,
                overflow: changed,
            });
        }
    }
    patches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_script_spacing_preserves_shortcuts_and_numbers() {
        assert_eq!(
            display_text("按Ctrl+K搜索2026年"),
            "按\u{2009}Ctrl+K\u{2009}搜索2026年"
        );
    }

    #[test]
    fn gradient_button_uses_actual_edges_for_centering() {
        let clip = Rect {
            left: 0,
            top: 0,
            right: 220,
            bottom: 80,
        };
        let button = Rect {
            left: 54,
            top: 16,
            right: 152,
            bottom: 54,
        };
        let center = control_center(button, clip, [110, 80, 180], |p| {
            Some(if (20..200).contains(&p.x) {
                [p.x as u8, 80, 180]
            } else {
                [15; 3]
            })
        });
        assert_eq!(center, Some(110));
    }

    #[test]
    fn adjacent_cells_split_padding_and_never_cover_a_neighbour() {
        let a = Rect {
            left: 0,
            top: 0,
            right: 20,
            bottom: 18,
        };
        let b = Rect {
            top: 19,
            bottom: 35,
            ..a
        };
        let top = padded(Rect { bottom: 21, ..a }, a, &[a, b], 0).unwrap();
        let bottom = padded(Rect { top: 17, ..b }, b, &[a, b], 1).unwrap();
        assert!(top.intersect(bottom).is_none());
        assert!(padded(a, a, &[a, a], 0).is_none());
        let b = Rect { top: 21, ..b };
        let top = padded(Rect { bottom: 20, ..a }, a, &[a, b], 0).unwrap();
        let bottom = padded(Rect { top: 19, ..b }, b, &[a, b], 1).unwrap();
        assert!(top.intersect(bottom).is_none());
    }
}
