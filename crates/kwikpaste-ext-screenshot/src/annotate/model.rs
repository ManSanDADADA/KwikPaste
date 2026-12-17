//! 标注的数据模型、撤销栈和命中 / 移动 / 拖动的几何。坐标是这块屏的物理像素。

use crate::geometry::{Handle, Point, Rect, drag_handle, span};

/// 拖动标注时不夹在屏内用的大范围；不用 `i32::MIN/MAX`，`span` 里会做加减。
const UNBOUNDED: Rect = Rect {
    left: -(1 << 24),
    top: -(1 << 24),
    right: 1 << 24,
    bottom: 1 << 24,
};

/// tan(22.5°)：吸附 45° 时水平 / 竖直和对角线的分界。
const TAN_22_5: f32 = 0.414_213_57;

/// 命中时在线宽一半之外再放宽的逻辑像素。
const HIT_SLACK: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    White,
    Black,
}

impl Color {
    pub const ALL: [Color; 8] = [
        Color::Red,
        Color::Orange,
        Color::Yellow,
        Color::Green,
        Color::Blue,
        Color::Purple,
        Color::Black,
        Color::White,
    ];

    /// `0xRRGGBB`。
    pub fn rgb(self) -> u32 {
        match self {
            Color::Red => 0xf2555a,
            Color::Orange => 0xf59e0b,
            Color::Yellow => 0xffda32,
            Color::Green => 0x22c55e,
            Color::Blue => 0x3b82f6,
            Color::Purple => 0x875cf5,
            Color::White => 0xffffff,
            Color::Black => 0x111111,
        }
    }
}

/// 粗细、字号、大小、强度共用的三档。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Small,
    Medium,
    Large,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Small, Level::Medium, Level::Large];

    /// 线宽，逻辑像素。
    pub fn stroke(self) -> f32 {
        match self {
            Level::Small => 2.0,
            Level::Medium => 4.0,
            Level::Large => 8.0,
        }
    }

    /// 文字字号，逻辑像素。
    pub fn font(self) -> f32 {
        match self {
            Level::Small => 16.0,
            Level::Medium => 24.0,
            Level::Large => 36.0,
        }
    }

    /// 序号圆半径，逻辑像素。
    pub fn number_radius(self) -> f32 {
        match self {
            Level::Small => 10.0,
            Level::Medium => 14.0,
            Level::Large => 20.0,
        }
    }

    /// 马赛克块边长，物理像素。
    pub fn mosaic_block(self) -> usize {
        match self {
            Level::Small => 8,
            Level::Medium => 14,
            Level::Large => 22,
        }
    }

    /// 模糊半径，物理像素。
    pub fn blur_radius(self) -> usize {
        match self {
            Level::Small => 6,
            Level::Medium => 12,
            Level::Large => 20,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub color: Color,
    pub level: Level,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Mosaic,
    Blur,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Rect {
        rect: Rect,
        ellipse: bool,
        filled: bool,
    },
    Line {
        from: Point,
        to: Point,
        arrow: bool,
    },
    /// 画笔和荧光笔。
    Pen {
        points: Vec<Point>,
        highlighter: bool,
    },
    /// `extent` 是界面量出的文字宽高（像素），命中测试用；量出来之前是 (0, 0)。
    Text {
        at: Point,
        text: String,
        extent: (i32, i32),
    },
    Number {
        center: Point,
        value: u32,
    },
    Filter {
        rect: Rect,
        filter: Filter,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub id: u64,
    pub shape: Shape,
    pub style: Style,
}

/// 选中标注上能拖的点：矩形类的 8 个手柄，线的两端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Handle(Handle),
    Start,
    End,
}

/// 一次截图里的所有标注和撤销栈。撤销记整份快照（标注不多，最简单）。
#[derive(Debug, Default)]
pub struct Annotations {
    items: Vec<Annotation>,
    undo: Vec<Vec<Annotation>>,
    redo: Vec<Vec<Annotation>>,
    /// `begin` 时的快照；`Some` 表示一步改动正在进行。
    pending: Option<Vec<Annotation>>,
    next_id: u64,
    pub selected: Option<u64>,
}

impl Annotations {
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    pub fn get(&self, id: u64) -> Option<&Annotation> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 加在最上层并选中，返回 id。
    pub fn add(&mut self, shape: Shape, style: Style) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Annotation { id, shape, style });
        self.selected = Some(id);
        id
    }

    pub fn update(&mut self, id: u64, f: impl FnOnce(&mut Annotation)) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            f(item);
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
        self.drop_stale_selection();
    }

    /// 一步改动开始（按下鼠标、按下快捷键）：记下改动前的样子。已经开始了就不重记。
    pub fn begin(&mut self) {
        if self.pending.is_none() {
            self.pending = Some(self.items.clone());
        }
    }

    /// 一步改动结束：和开始时不同才进撤销栈，并清空重做栈。
    pub fn end(&mut self) {
        let Some(before) = self.pending.take() else {
            return;
        };
        if before != self.items {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.items, previous));
        self.drop_stale_selection();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.items, next));
        self.drop_stale_selection();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// `p` 落在哪个标注上：先看选中的那个（按它的外框算，好抓），再从上往下按形状算。
    pub fn hit(&self, p: Point, scale: f32) -> Option<u64> {
        if let Some(item) = self.selected.and_then(|id| self.get(id))
            && bounds(&item.shape, item.style, scale).contains(p)
        {
            return Some(item.id);
        }
        self.items
            .iter()
            .rev()
            .find(|item| hits(&item.shape, item.style, p, scale))
            .map(|item| item.id)
    }

    /// 橡皮擦：删掉形状碰到 `p` 的所有标注，返回是否删了。
    pub fn erase_at(&mut self, p: Point, scale: f32) -> bool {
        let before = self.items.len();
        self.items
            .retain(|item| !hits(&item.shape, item.style, p, scale));
        self.drop_stale_selection();
        self.items.len() != before
    }

    /// 下一个序号：现有最大值加 1，没有时是 1。
    pub fn next_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|item| match item.shape {
                Shape::Number { value, .. } => Some(value),
                _ => None,
            })
            .max()
            .map_or(1, |max| max.saturating_add(1))
    }

    /// 选中标注上 `p` 附近（横纵都不超过 `radius`）的抓点。
    pub fn grip_at(&self, p: Point, radius: i32) -> Option<Grip> {
        self.grips()
            .into_iter()
            .map(|(grip, at)| ((at.x - p.x).abs().max((at.y - p.y).abs()), grip))
            .filter(|(distance, _)| *distance <= radius)
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, grip)| grip)
    }

    /// 选中标注的抓点和位置（画手柄用）。
    pub fn grips(&self) -> Vec<(Grip, Point)> {
        let Some(item) = self.selected.and_then(|id| self.get(id)) else {
            return Vec::new();
        };
        match &item.shape {
            Shape::Rect { rect, .. } | Shape::Filter { rect, .. } => Handle::ALL
                .into_iter()
                .map(|handle| (Grip::Handle(handle), handle.anchor(*rect)))
                .collect(),
            Shape::Line { from, to, .. } => vec![(Grip::Start, *from), (Grip::End, *to)],
            _ => Vec::new(),
        }
    }

    fn drop_stale_selection(&mut self) {
        if self.selected.is_some_and(|id| self.get(id).is_none()) {
            self.selected = None;
        }
    }
}

/// 箭头头部长度（像素）。
fn arrow_len(style: Style, scale: f32) -> f32 {
    (10.0 * scale).max(style.level.stroke() * scale * 3.0)
}

fn inflate(rect: Rect, by: i32) -> Rect {
    Rect {
        left: rect.left - by,
        top: rect.top - by,
        right: rect.right + by,
        bottom: rect.bottom + by,
    }
}

/// 外框（像素，含线宽）。
pub fn bounds(shape: &Shape, style: Style, scale: f32) -> Rect {
    let half = (style.level.stroke() * scale / 2.0).ceil() as i32;
    match shape {
        Shape::Rect { rect, .. } => inflate(*rect, half),
        Shape::Line { from, to, arrow } => {
            let pad = if *arrow {
                half.max(arrow_len(style, scale).ceil() as i32)
            } else {
                half
            };
            inflate(span(*from, *to, UNBOUNDED), pad)
        }
        Shape::Pen { points, .. } => {
            let Some(first) = points.first() else {
                return Rect::default();
            };
            let init = Rect {
                left: first.x,
                top: first.y,
                right: first.x,
                bottom: first.y,
            };
            let all = points.iter().fold(init, |acc, p| Rect {
                left: acc.left.min(p.x),
                top: acc.top.min(p.y),
                right: acc.right.max(p.x),
                bottom: acc.bottom.max(p.y),
            });
            inflate(all, half)
        }
        Shape::Text { at, extent, .. } => Rect {
            left: at.x,
            top: at.y,
            right: at.x + extent.0,
            bottom: at.y + extent.1,
        },
        Shape::Number { center, .. } => {
            let r = (style.level.number_radius() * scale).ceil() as i32;
            Rect {
                left: center.x - r,
                top: center.y - r,
                right: center.x + r,
                bottom: center.y + r,
            }
        }
        Shape::Filter { rect, .. } => *rect,
    }
}

/// `p` 到线段 `a`–`b` 的距离。
fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (px, py) = (p.x as f32, p.y as f32);
    let (ax, ay) = (a.x as f32, a.y as f32);
    let (dx, dy) = (b.x as f32 - ax, b.y as f32 - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// 形状本身是否碰到 `p`：描边的看离线多近（线宽一半加 4 逻辑像素），填充的看是否在里面。
pub fn hits(shape: &Shape, style: Style, p: Point, scale: f32) -> bool {
    let tolerance = style.level.stroke() * scale / 2.0 + HIT_SLACK * scale;
    let slack = tolerance.ceil() as i32;
    match shape {
        Shape::Rect {
            rect,
            ellipse: false,
            filled,
        } => {
            if *filled {
                rect.contains(p)
            } else {
                inflate(*rect, slack).contains(p) && !inflate(*rect, -slack).contains(p)
            }
        }
        Shape::Rect {
            rect,
            ellipse: true,
            filled,
        } => {
            let rx = (rect.width() as f32 / 2.0).max(0.5);
            let ry = (rect.height() as f32 / 2.0).max(0.5);
            let cx = rect.left as f32 + rect.width() as f32 / 2.0;
            let cy = rect.top as f32 + rect.height() as f32 / 2.0;
            let d = (((p.x as f32 - cx) / rx).powi(2) + ((p.y as f32 - cy) / ry).powi(2)).sqrt();
            if *filled {
                d <= 1.0
            } else {
                (d - 1.0).abs() * rx.min(ry) <= tolerance
            }
        }
        Shape::Line { from, to, .. } => distance_to_segment(p, *from, *to) <= tolerance,
        Shape::Pen { points, .. } => match points.as_slice() {
            [] => false,
            [only] => distance_to_segment(p, *only, *only) <= tolerance,
            _ => points.windows(2).any(|pair| match pair {
                [a, b] => distance_to_segment(p, *a, *b) <= tolerance,
                _ => false,
            }),
        },
        Shape::Text { .. } => inflate(bounds(shape, style, scale), slack).contains(p),
        Shape::Number { center, .. } => {
            distance_to_segment(p, *center, *center) <= style.level.number_radius() * scale
        }
        Shape::Filter { rect, .. } => rect.contains(p),
    }
}

fn shift_point(p: Point, dx: i32, dy: i32) -> Point {
    Point {
        x: p.x + dx,
        y: p.y + dy,
    }
}

fn shift_rect(r: Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

pub fn translate(shape: &Shape, dx: i32, dy: i32) -> Shape {
    match shape {
        Shape::Rect {
            rect,
            ellipse,
            filled,
        } => Shape::Rect {
            rect: shift_rect(*rect, dx, dy),
            ellipse: *ellipse,
            filled: *filled,
        },
        Shape::Line { from, to, arrow } => Shape::Line {
            from: shift_point(*from, dx, dy),
            to: shift_point(*to, dx, dy),
            arrow: *arrow,
        },
        Shape::Pen {
            points,
            highlighter,
        } => Shape::Pen {
            points: points.iter().map(|p| shift_point(*p, dx, dy)).collect(),
            highlighter: *highlighter,
        },
        Shape::Text { at, text, extent } => Shape::Text {
            at: shift_point(*at, dx, dy),
            text: text.clone(),
            extent: *extent,
        },
        Shape::Number { center, value } => Shape::Number {
            center: shift_point(*center, dx, dy),
            value: *value,
        },
        Shape::Filter { rect, filter } => Shape::Filter {
            rect: shift_rect(*rect, dx, dy),
            filter: *filter,
        },
    }
}

/// 从拖动开始时的形状 `start` 出发拖抓点。矩形类用 `geometry::drag_handle`（越过对边翻过去），
/// 不夹在屏内（超出部分画的时候裁掉）；线的端点按 `shift` 吸附 45°。
pub fn drag_grip(start: &Shape, grip: Grip, dx: i32, dy: i32, shift: bool) -> Shape {
    match (start, grip) {
        (
            Shape::Rect {
                rect,
                ellipse,
                filled,
            },
            Grip::Handle(handle),
        ) => Shape::Rect {
            rect: drag_handle(*rect, handle, dx, dy, UNBOUNDED),
            ellipse: *ellipse,
            filled: *filled,
        },
        (Shape::Filter { rect, filter }, Grip::Handle(handle)) => Shape::Filter {
            rect: drag_handle(*rect, handle, dx, dy, UNBOUNDED),
            filter: *filter,
        },
        (Shape::Line { from, to, arrow }, Grip::Start | Grip::End) => {
            let start_end = grip == Grip::Start;
            let (moving, fixed) = if start_end {
                (*from, *to)
            } else {
                (*to, *from)
            };
            let moved = shift_point(moving, dx, dy);
            let moved = if shift { snap45(fixed, moved) } else { moved };
            let (from, to) = if start_end {
                (moved, fixed)
            } else {
                (fixed, moved)
            };
            Shape::Line {
                from,
                to,
                arrow: *arrow,
            }
        }
        _ => start.clone(),
    }
}

/// 两点张成的矩形；`shift` 时取正方形（边长取长的一边，方向跟着拖动）。
pub fn rect_from(from: Point, to: Point, shift: bool) -> Rect {
    if !shift {
        return span(from, to, UNBOUNDED);
    }
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let side = dx.abs().max(dy.abs());
    let end = Point {
        x: from.x + if dx < 0 { -side } else { side },
        y: from.y + if dy < 0 { -side } else { side },
    };
    span(from, end, UNBOUNDED)
}

/// `to` 吸附到从 `from` 出发 45° 的倍数：偏离水平 / 竖直不到 22.5° 时取水平 / 竖直，
/// 否则取对角线（边长取 |dx|、|dy| 的大者）。
pub fn snap45(from: Point, to: Point) -> Point {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let (ax, ay) = (dx.abs(), dy.abs());
    if (ay as f32) < ax as f32 * TAN_22_5 {
        return Point { x: to.x, y: from.y };
    }
    if (ax as f32) < ay as f32 * TAN_22_5 {
        return Point { x: from.x, y: to.y };
    }
    let side = ax.max(ay);
    Point {
        x: from.x + if dx < 0 { -side } else { side },
        y: from.y + if dy < 0 { -side } else { side },
    }
}

/// 画笔加点：和上一个点相同就不加。
pub fn push_point(points: &mut Vec<Point>, p: Point) {
    if points.last() != Some(&p) {
        points.push(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn style() -> Style {
        Style {
            color: Color::Red,
            level: Level::Medium,
        }
    }

    fn outline(r: Rect) -> Shape {
        Shape::Rect {
            rect: r,
            ellipse: false,
            filled: false,
        }
    }

    fn filled(r: Rect) -> Shape {
        Shape::Rect {
            rect: r,
            ellipse: false,
            filled: true,
        }
    }

    /// 一步改动：开始、加一个形状、结束。
    fn add_step(a: &mut Annotations, shape: Shape) -> u64 {
        a.begin();
        let id = a.add(shape, style());
        a.end();
        id
    }

    #[test]
    fn shift_makes_squares_in_the_drag_direction() {
        let p = |x, y| Point { x, y };
        assert_eq!(
            rect_from(p(10, 10), p(30, 20), true),
            Rect {
                left: 10,
                top: 10,
                right: 30,
                bottom: 30
            }
        );
        assert_eq!(
            rect_from(p(10, 10), p(0, 40), true),
            Rect {
                left: -20,
                top: 10,
                right: 10,
                bottom: 40
            }
        );
        assert_eq!(
            rect_from(p(10, 10), p(0, 40), false),
            Rect {
                left: 0,
                top: 10,
                right: 10,
                bottom: 40
            }
        );
    }

    #[test]
    fn lines_snap_to_45_degrees() {
        let o = Point { x: 0, y: 0 };
        assert_eq!(snap45(o, Point { x: 10, y: 1 }), Point { x: 10, y: 0 });
        assert_eq!(snap45(o, Point { x: 1, y: 10 }), Point { x: 0, y: 10 });
        assert_eq!(snap45(o, Point { x: 10, y: 9 }), Point { x: 10, y: 10 });
        assert_eq!(snap45(o, Point { x: -10, y: 9 }), Point { x: -10, y: 10 });
    }

    #[test]
    fn outlined_rect_hits_only_near_its_edge() {
        let shape = outline(rect(100, 100, 200, 200));
        assert!(!hits(&shape, style(), p(150, 150), 1.0));
        assert!(hits(&shape, style(), p(100, 150), 1.0));
        assert!(!hits(&shape, style(), p(50, 150), 1.0));
    }

    #[test]
    fn filled_rect_hits_inside() {
        let shape = filled(rect(100, 100, 200, 200));
        assert!(hits(&shape, style(), p(150, 150), 1.0));
        assert!(!hits(&shape, style(), p(250, 150), 1.0));
    }

    #[test]
    fn outlined_ellipse_hits_on_the_curve_not_the_corners() {
        let shape = Shape::Rect {
            rect: rect(0, 0, 100, 100),
            ellipse: true,
            filled: false,
        };
        assert!(!hits(&shape, style(), p(2, 2), 1.0));
        assert!(!hits(&shape, style(), p(50, 50), 1.0));
        assert!(hits(&shape, style(), p(0, 50), 1.0));
        assert!(hits(&shape, style(), p(50, 100), 1.0));
    }

    #[test]
    fn lines_and_pen_strokes_hit_by_distance_to_the_segment() {
        let line = Shape::Line {
            from: p(0, 0),
            to: p(100, 0),
            arrow: false,
        };
        assert!(hits(&line, style(), p(50, 2), 1.0));
        assert!(!hits(&line, style(), p(50, 20), 1.0));

        let pen = Shape::Pen {
            points: vec![p(0, 0), p(50, 0), p(50, 50)],
            highlighter: false,
        };
        assert!(hits(&pen, style(), p(50, 25), 1.0));
        assert!(hits(&pen, style(), p(25, 1), 1.0));
        assert!(!hits(&pen, style(), p(10, 40), 1.0));
    }

    #[test]
    fn hit_prefers_the_topmost_and_uses_the_bounds_of_the_selected() {
        let mut a = Annotations::default();
        let first = add_step(&mut a, filled(rect(0, 0, 100, 100)));
        let second = add_step(&mut a, filled(rect(50, 50, 150, 150)));
        a.selected = None;
        assert_eq!(a.hit(p(75, 75), 1.0), Some(second));
        assert_eq!(a.hit(p(10, 10), 1.0), Some(first));
        assert_eq!(a.hit(p(300, 300), 1.0), None);

        let mut b = Annotations::default();
        let ring = add_step(&mut b, outline(rect(100, 100, 200, 200)));
        assert_eq!(b.selected, Some(ring));
        assert_eq!(b.hit(p(150, 150), 1.0), Some(ring));
        b.selected = None;
        assert_eq!(b.hit(p(150, 150), 1.0), None);
    }

    #[test]
    fn translate_moves_every_shape_as_a_whole() {
        assert_eq!(
            translate(&outline(rect(0, 0, 10, 20)), 5, -3),
            outline(rect(5, -3, 15, 17))
        );
        let line = Shape::Line {
            from: p(0, 0),
            to: p(10, 10),
            arrow: true,
        };
        assert_eq!(
            translate(&line, 1, 2),
            Shape::Line {
                from: p(1, 2),
                to: p(11, 12),
                arrow: true
            }
        );
        let pen = Shape::Pen {
            points: vec![p(0, 0), p(1, 1)],
            highlighter: true,
        };
        assert_eq!(
            translate(&pen, 10, 10),
            Shape::Pen {
                points: vec![p(10, 10), p(11, 11)],
                highlighter: true
            }
        );
        let text = Shape::Text {
            at: p(5, 5),
            text: "a".into(),
            extent: (10, 10),
        };
        assert_eq!(
            translate(&text, -5, 5),
            Shape::Text {
                at: p(0, 10),
                text: "a".into(),
                extent: (10, 10)
            }
        );
        assert_eq!(
            translate(
                &Shape::Number {
                    center: p(1, 1),
                    value: 3
                },
                2,
                2
            ),
            Shape::Number {
                center: p(3, 3),
                value: 3
            }
        );
    }

    #[test]
    fn dragging_grips_resizes_flips_and_snaps() {
        let start = outline(rect(100, 100, 300, 200));
        assert_eq!(
            drag_grip(&start, Grip::Handle(Handle::BottomRight), 10, 5, false),
            outline(rect(100, 100, 310, 205))
        );
        // 左上手柄拖过右边：翻过去。
        assert_eq!(
            drag_grip(&start, Grip::Handle(Handle::TopLeft), 250, 0, false),
            outline(rect(300, 100, 350, 200))
        );
        let line = Shape::Line {
            from: p(0, 0),
            to: p(50, 0),
            arrow: false,
        };
        assert_eq!(
            drag_grip(&line, Grip::End, 0, 10, true),
            Shape::Line {
                from: p(0, 0),
                to: p(50, 0),
                arrow: false
            }
        );
        assert_eq!(
            drag_grip(&line, Grip::End, 0, 45, true),
            Shape::Line {
                from: p(0, 0),
                to: p(50, 50),
                arrow: false
            }
        );
        assert_eq!(
            drag_grip(&line, Grip::Start, -5, 7, false),
            Shape::Line {
                from: p(-5, 7),
                to: p(50, 0),
                arrow: false
            }
        );
    }

    #[test]
    fn grips_follow_the_selected_shape() {
        let mut a = Annotations::default();
        add_step(&mut a, outline(rect(0, 0, 100, 100)));
        assert_eq!(a.grips().len(), 8);
        assert_eq!(
            a.grip_at(p(103, 98), 6),
            Some(Grip::Handle(Handle::BottomRight))
        );
        assert_eq!(a.grip_at(p(50, 50), 6), None);
        add_step(
            &mut a,
            Shape::Line {
                from: p(0, 0),
                to: p(10, 10),
                arrow: false,
            },
        );
        assert_eq!(a.grips().len(), 2);
        assert_eq!(a.grip_at(p(9, 11), 4), Some(Grip::End));
    }

    #[test]
    fn undo_and_redo_walk_the_steps() {
        let mut a = Annotations::default();
        add_step(&mut a, filled(rect(0, 0, 10, 10)));
        add_step(&mut a, filled(rect(20, 20, 30, 30)));
        assert_eq!(a.items().len(), 2);
        assert!(a.undo());
        assert_eq!(a.items().len(), 1);
        assert!(a.can_redo());
        assert!(a.redo());
        assert_eq!(a.items().len(), 2);
        assert!(!a.redo());
    }

    #[test]
    fn a_new_step_after_undo_clears_redo() {
        let mut a = Annotations::default();
        add_step(&mut a, filled(rect(0, 0, 10, 10)));
        add_step(&mut a, filled(rect(20, 20, 30, 30)));
        assert!(a.undo());
        assert!(a.can_redo());
        add_step(&mut a, filled(rect(40, 40, 50, 50)));
        assert!(!a.can_redo());
        assert_eq!(a.items().len(), 2);
    }

    #[test]
    fn an_unchanged_step_is_not_recorded() {
        let mut a = Annotations::default();
        a.begin();
        a.end();
        assert!(!a.can_undo());
        add_step(&mut a, filled(rect(0, 0, 10, 10)));
        a.begin();
        a.end();
        assert!(a.undo());
        assert!(!a.can_undo());
    }

    #[test]
    fn undo_drops_a_selection_that_no_longer_exists() {
        let mut a = Annotations::default();
        add_step(&mut a, filled(rect(0, 0, 10, 10)));
        let second = add_step(&mut a, filled(rect(20, 20, 30, 30)));
        assert_eq!(a.selected, Some(second));
        assert!(a.undo());
        assert_eq!(a.selected, None);
    }

    #[test]
    fn erasing_two_in_one_step_undoes_together() {
        let mut a = Annotations::default();
        add_step(&mut a, filled(rect(0, 0, 100, 100)));
        add_step(&mut a, filled(rect(50, 50, 150, 150)));
        a.begin();
        assert!(a.erase_at(p(75, 75), 1.0));
        a.end();
        assert!(a.is_empty());
        assert!(!a.erase_at(p(75, 75), 1.0));
        assert!(a.undo());
        assert_eq!(a.items().len(), 2);
    }

    #[test]
    fn next_number_is_max_plus_one() {
        let mut a = Annotations::default();
        assert_eq!(a.next_number(), 1);
        let center = p(0, 0);
        add_step(&mut a, Shape::Number { center, value: 1 });
        let three = add_step(&mut a, Shape::Number { center, value: 3 });
        assert_eq!(a.next_number(), 4);
        a.remove(three);
        assert_eq!(a.next_number(), 2);
    }

    #[test]
    fn update_changes_one_annotation() {
        let mut a = Annotations::default();
        let id = add_step(&mut a, filled(rect(0, 0, 10, 10)));
        a.update(id, |item| item.style.color = Color::Blue);
        assert_eq!(a.get(id).map(|item| item.style.color), Some(Color::Blue));
    }

    #[test]
    fn push_point_skips_duplicates() {
        let mut points = vec![p(0, 0)];
        push_point(&mut points, p(0, 0));
        assert_eq!(points.len(), 1);
        push_point(&mut points, p(1, 0));
        push_point(&mut points, p(1, 0));
        assert_eq!(points, vec![p(0, 0), p(1, 0)]);
    }
}
