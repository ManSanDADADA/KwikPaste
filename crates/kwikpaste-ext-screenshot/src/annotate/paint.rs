//! 用 GPUI 画标注。标注的坐标是这块屏的截图像素；画在选区位置的标注层里，
//! 层内坐标是逻辑像素，原点是选区左上角。

use std::sync::Arc;

use gpui::{
    AnyElement, Font, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, ParentElement as _,
    PathBuilder, Pixels, RenderImage, Styled as _, StyledImage as _, Window, canvas, div, img,
    point, px,
};
use kwikpaste_ui::theme::fonts;

use super::model::{Annotation, Color, Shape};
use crate::geometry::{Point, Rect};

/// 椭圆用 4 段三次贝塞尔近似时控制点的系数。
const KAPPA: f32 = 0.5523;
/// 荧光笔的不透明度。
const HIGHLIGHTER_OPACITY: f32 = 0.4;
/// 箭头头部最短的长度（逻辑像素）；宽是长的 0.8。
const ARROW_MIN: f32 = 10.;
const ARROW_WIDTH: f32 = 0.8;
/// 文字标注的行高（字号的倍数）。
pub const TEXT_LINE_HEIGHT: f32 = 1.3;

/// 标注颜色（固定的 6 色，不跟主题）。
pub fn color(color: Color) -> Hsla {
    gpui::rgb(color.rgb()).into()
}

/// 正文字体（常规字重）：文字标注、译文排版和量宽都用它。
pub fn ui_font() -> Font {
    let mut font = gpui::font(fonts::UI_FAMILY);
    font.fallbacks = Some(fonts::ui_fallbacks());
    font.weight = FontWeight::NORMAL;
    font
}

/// 画一个标注。`origin` 是选区左上角（像素），`k` 是像素 / 逻辑像素。
/// `patch` 是马赛克或模糊的结果图和它盖住的范围（区域在屏内的部分，像素），只有 Filter 用。
pub fn element(
    annotation: &Annotation,
    origin: Point,
    k: f32,
    patch: Option<(Rect, Arc<RenderImage>)>,
) -> AnyElement {
    let at = |p: Point| {
        point(
            px((p.x - origin.x) as f32 / k),
            px((p.y - origin.y) as f32 / k),
        )
    };
    let style = annotation.style;
    let ink = color(style.color);
    let width = px(style.level.stroke());
    match &annotation.shape {
        Shape::Rect {
            rect,
            ellipse,
            filled,
        } => {
            let (a, b) = corners(*rect, at);
            let (ellipse, filled) = (*ellipse, *filled);
            layer(move |o, window| {
                let mut path = if filled {
                    PathBuilder::fill()
                } else {
                    PathBuilder::stroke(width)
                };
                let (a, b) = (o + a, o + b);
                if ellipse {
                    ellipse_path(&mut path, a, b);
                } else {
                    path.move_to(a);
                    path.line_to(point(b.x, a.y));
                    path.line_to(b);
                    path.line_to(point(a.x, b.y));
                    path.close();
                }
                paint(path, ink, window);
            })
        }
        Shape::Line { from, to, arrow } => {
            let (a, b) = (at(*from), at(*to));
            let head = arrow.then(|| (style.level.stroke() * 3.).max(ARROW_MIN));
            layer(move |o, window| line(o + a, o + b, head, width, ink, window))
        }
        Shape::Pen {
            points,
            highlighter,
        } => {
            let points: Vec<_> = points.iter().map(|p| at(*p)).collect();
            let ink = if *highlighter {
                ink.opacity(HIGHLIGHTER_OPACITY)
            } else {
                ink
            };
            layer(move |o, window| {
                let [first, rest @ ..] = points.as_slice() else {
                    return;
                };
                let mut path = PathBuilder::stroke(width);
                path.move_to(o + *first);
                for p in rest {
                    path.line_to(o + *p);
                }
                paint(path, ink, window);
            })
        }
        Shape::Text { at: p, text, .. } => {
            let p = at(*p);
            let size = style.level.font();
            div()
                .absolute()
                .left(p.x)
                .top(p.y)
                .font(ui_font())
                .text_size(px(size))
                .line_height(px(size * TEXT_LINE_HEIGHT))
                .text_color(ink)
                .whitespace_nowrap()
                .child(text.clone())
                .into_any_element()
        }
        Shape::Number { center, value } => {
            let c = at(*center);
            let radius = style.level.number_radius();
            let digits = if style.color == Color::White {
                color(Color::Black)
            } else {
                color(Color::White)
            };
            div()
                .absolute()
                .left(c.x - px(radius))
                .top(c.y - px(radius))
                .size(px(radius * 2.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(ink)
                .font(ui_font())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(radius * 1.1))
                .line_height(px(radius * 2.))
                .text_color(digits)
                .child(value.to_string())
                .into_any_element()
        }
        Shape::Filter { .. } => match patch {
            Some((rect, image)) => {
                let (a, b) = corners(rect, at);
                img(ImageSource::Render(image))
                    .absolute()
                    .left(a.x)
                    .top(a.y)
                    .w(b.x - a.x)
                    .h(b.y - a.y)
                    .object_fit(ObjectFit::Fill)
                    .into_any_element()
            }
            None => div().into_any_element(),
        },
    }
}

fn corners(
    rect: Rect,
    at: impl Fn(Point) -> gpui::Point<Pixels>,
) -> (gpui::Point<Pixels>, gpui::Point<Pixels>) {
    (
        at(Point {
            x: rect.left,
            y: rect.top,
        }),
        at(Point {
            x: rect.right,
            y: rect.bottom,
        }),
    )
}

/// 铺满标注层的画布；`draw` 拿到层左上角在窗口里的位置。
fn layer(draw: impl FnOnce(gpui::Point<Pixels>, &mut Window) + 'static) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| draw(bounds.origin, window),
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// 路径细分失败（比如退化成一个点）时不画。
fn paint(path: PathBuilder, color: Hsla, window: &mut Window) {
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// `a`、`b` 张成的矩形的内切椭圆。
fn ellipse_path(path: &mut PathBuilder, a: gpui::Point<Pixels>, b: gpui::Point<Pixels>) {
    let (rx, ry) = ((b.x - a.x) / 2., (b.y - a.y) / 2.);
    let (cx, cy) = (a.x + rx, a.y + ry);
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    path.move_to(point(cx + rx, cy));
    path.cubic_bezier_to(
        point(cx, cy + ry),
        point(cx + rx, cy + ky),
        point(cx + kx, cy + ry),
    );
    path.cubic_bezier_to(
        point(cx - rx, cy),
        point(cx - kx, cy + ry),
        point(cx - rx, cy + ky),
    );
    path.cubic_bezier_to(
        point(cx, cy - ry),
        point(cx - rx, cy - ky),
        point(cx - kx, cy - ry),
    );
    path.cubic_bezier_to(
        point(cx + rx, cy),
        point(cx + kx, cy - ry),
        point(cx + rx, cy - ky),
    );
    path.close();
}

/// 直线；`head` 是箭头头部的长度（逻辑像素），头部是实心三角，尖在 `b`。
fn line(
    a: gpui::Point<Pixels>,
    b: gpui::Point<Pixels>,
    head: Option<f32>,
    width: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let (dx, dy) = (f32::from(b.x - a.x), f32::from(b.y - a.y));
    let length = (dx * dx + dy * dy).sqrt();
    let (shaft_end, head) = match head {
        Some(head) if length > 0. => {
            let head = head.min(length);
            let (ux, uy) = (dx / length, dy / length);
            let base = point(b.x - px(ux * head), b.y - px(uy * head));
            let (nx, ny) = (
                px(-uy * head * ARROW_WIDTH / 2.),
                px(ux * head * ARROW_WIDTH / 2.),
            );
            (
                base,
                Some([
                    point(base.x + nx, base.y + ny),
                    point(base.x - nx, base.y - ny),
                ]),
            )
        }
        _ => (b, None),
    };
    let mut shaft = PathBuilder::stroke(width);
    shaft.move_to(a);
    shaft.line_to(shaft_end);
    paint(shaft, color, window);
    if let Some([left, right]) = head {
        let mut tip = PathBuilder::fill();
        tip.move_to(b);
        tip.line_to(left);
        tip.line_to(right);
        tip.close();
        paint(tip, color, window);
    }
}
