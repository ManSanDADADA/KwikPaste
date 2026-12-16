//! 选区几何的纯函数。选区用截图像素（Windows 即物理像素）里的整数矩形，坐标是像素边：
//! `right` / `bottom` 不含。工具条等界面元素的位置用窗口里的逻辑像素。
//!
//! 夹取一律用 `max` / `min`：`i32::clamp` 在上下限颠倒时会 panic。

use gpui::{Bounds, Pixels, Point as UiPoint, Size, point, px};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }

    /// 相交部分；不相交时为 `None`。
    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let rect = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (!rect.is_empty()).then_some(rect)
    }

    fn clamp_point(&self, p: Point) -> Point {
        Point {
            x: p.x.max(self.left).min(self.right),
            y: p.y.max(self.top).min(self.bottom),
        }
    }
}

/// 按下到松开移动不到这么多像素算单击。
const CLICK_SLOP: i32 = 4;

pub fn is_click(from: Point, to: Point) -> bool {
    (to.x - from.x).abs() < CLICK_SLOP && (to.y - from.y).abs() < CLICK_SLOP
}

/// 两点张成的选区，夹在 `bounds`（起点所在的屏）里：拖出屏幕边缘时贴边。
pub fn span(a: Point, b: Point, bounds: Rect) -> Rect {
    let (a, b) = (bounds.clamp_point(a), bounds.clamp_point(b));
    Rect {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

/// 选区上的 8 个手柄。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::TopLeft,
        Handle::Top,
        Handle::TopRight,
        Handle::Right,
        Handle::BottomRight,
        Handle::Bottom,
        Handle::BottomLeft,
        Handle::Left,
    ];

    /// 跟着拖动的边：左、上、右、下。
    fn edges(self) -> (bool, bool, bool, bool) {
        match self {
            Handle::TopLeft => (true, true, false, false),
            Handle::Top => (false, true, false, false),
            Handle::TopRight => (false, true, true, false),
            Handle::Right => (false, false, true, false),
            Handle::BottomRight => (false, false, true, true),
            Handle::Bottom => (false, false, false, true),
            Handle::BottomLeft => (true, false, false, true),
            Handle::Left => (true, false, false, false),
        }
    }

    /// 手柄在选区上的位置。
    pub fn anchor(self, rect: Rect) -> Point {
        let (left, top, right, bottom) = self.edges();
        let x = match (left, right) {
            (true, _) => rect.left,
            (_, true) => rect.right,
            _ => rect.left + rect.width() / 2,
        };
        let y = match (top, bottom) {
            (true, _) => rect.top,
            (_, true) => rect.bottom,
            _ => rect.top + rect.height() / 2,
        };
        Point { x, y }
    }
}

/// `p` 落在哪个手柄上（横纵都不超过 `radius` 像素），离得最近的优先。
pub fn handle_at(rect: Rect, p: Point, radius: i32) -> Option<Handle> {
    Handle::ALL
        .into_iter()
        .map(|handle| {
            let anchor = handle.anchor(rect);
            ((anchor.x - p.x).abs().max((anchor.y - p.y).abs()), handle)
        })
        .filter(|(distance, _)| *distance <= radius)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, handle)| handle)
}

/// 拖动手柄：被拖的边跟着光标移动，越过对边时翻过去，结果夹在 `bounds` 里。
pub fn drag_handle(start: Rect, handle: Handle, dx: i32, dy: i32, bounds: Rect) -> Rect {
    let (left, top, right, bottom) = handle.edges();
    let moved = |edge: i32, moves: bool, delta: i32| if moves { edge + delta } else { edge };
    span(
        Point {
            x: moved(start.left, left, dx),
            y: moved(start.top, top, dy),
        },
        Point {
            x: moved(start.right, right, dx),
            y: moved(start.bottom, bottom, dy),
        },
        bounds,
    )
}

/// 拖动或方向键微调选区：整体平移，碰到屏幕边缘就停，大小不变。
pub fn nudge(rect: Rect, dx: i32, dy: i32, bounds: Rect) -> Rect {
    let dx = dx
        .max(bounds.left - rect.left)
        .min(bounds.right - rect.right);
    let dy = dy
        .max(bounds.top - rect.top)
        .min(bounds.bottom - rect.bottom);
    Rect {
        left: rect.left + dx,
        top: rect.top + dy,
        right: rect.right + dx,
        bottom: rect.bottom + dy,
    }
}

/// 工具条左上角：选区下方右对齐；下面放不下翻到选区上方；再放不下放在选区内的右下角。
/// 横向不出窗口。
pub fn toolbar_origin(
    selection: Bounds<Pixels>,
    toolbar: Size<Pixels>,
    viewport: Size<Pixels>,
    gap: Pixels,
) -> UiPoint<Pixels> {
    let x = (selection.right() - toolbar.width)
        .min(viewport.width - toolbar.width)
        .max(px(0.));
    let below = selection.bottom() + gap;
    if below + toolbar.height <= viewport.height {
        return point(x, below);
    }
    let above = selection.top() - gap - toolbar.height;
    if above >= px(0.) {
        return point(x, above);
    }
    point(
        (selection.right() - gap - toolbar.width).max(px(0.)),
        (selection.bottom() - gap - toolbar.height).max(px(0.)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    const SCREEN: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn drag_selection_is_normalized_and_clamped_to_the_start_monitor() {
        let a = Point { x: 500, y: 400 };
        assert_eq!(
            span(a, Point { x: 100, y: 100 }, SCREEN),
            rect(100, 100, 500, 400)
        );
        // 拖到右边的另一块屏上：贴着这块屏的边。
        assert_eq!(
            span(a, Point { x: 2500, y: -40 }, SCREEN),
            rect(500, 0, 1920, 400)
        );
        let second = rect(1920, 0, 3840, 1080);
        assert_eq!(
            span(Point { x: 2000, y: 10 }, Point { x: 1000, y: 20 }, second),
            rect(1920, 10, 2000, 20)
        );
    }

    #[test]
    fn under_four_pixels_of_movement_is_a_click() {
        let from = Point { x: 10, y: 10 };
        assert!(is_click(from, Point { x: 13, y: 7 }));
        assert!(!is_click(from, Point { x: 14, y: 10 }));
        assert!(!is_click(from, Point { x: 10, y: 6 }));
    }

    #[test]
    fn handles_resize_their_edges_and_flip_past_the_opposite_one() {
        let start = rect(100, 100, 300, 200);
        assert_eq!(
            drag_handle(start, Handle::BottomRight, 50, 20, SCREEN),
            rect(100, 100, 350, 220)
        );
        assert_eq!(
            drag_handle(start, Handle::Top, 30, -40, SCREEN),
            rect(100, 60, 300, 200)
        );
        // 左边拖过右边：翻过去。
        assert_eq!(
            drag_handle(start, Handle::Left, 260, 0, SCREEN),
            rect(300, 100, 360, 200)
        );
        // 拖出屏幕：贴边。
        assert_eq!(
            drag_handle(start, Handle::TopLeft, -500, -500, SCREEN),
            rect(0, 0, 300, 200)
        );
    }

    #[test]
    fn handle_hit_test_picks_the_nearest_handle_within_the_radius() {
        let selection = rect(100, 100, 300, 200);
        assert_eq!(
            handle_at(selection, Point { x: 103, y: 96 }, 6),
            Some(Handle::TopLeft)
        );
        assert_eq!(
            handle_at(selection, Point { x: 200, y: 204 }, 6),
            Some(Handle::Bottom)
        );
        assert_eq!(handle_at(selection, Point { x: 150, y: 150 }, 6), None);
    }

    #[test]
    fn arrow_nudges_move_without_resizing_and_stop_at_the_edge() {
        let selection = rect(100, 100, 300, 200);
        assert_eq!(nudge(selection, 1, 0, SCREEN), rect(101, 100, 301, 200));
        assert_eq!(nudge(selection, 0, -10, SCREEN), rect(100, 90, 300, 190));
        assert_eq!(
            nudge(rect(5, 1075, 50, 1080), -10, 10, SCREEN),
            rect(0, 1075, 45, 1080)
        );
    }

    #[test]
    fn dragging_past_the_screen_keeps_the_selection_size() {
        let selection = rect(100, 100, 300, 200);
        assert_eq!(
            nudge(selection, -800, 1600, SCREEN),
            rect(0, 980, 200, 1080)
        );
        assert_eq!(
            nudge(selection, 2000, -500, SCREEN),
            rect(1720, 0, 1920, 100)
        );
        assert_eq!(nudge(SCREEN, 500, -300, SCREEN), SCREEN);
    }

    fn ui_rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn toolbar_goes_below_then_above_then_inside() {
        let viewport = size(px(1000.), px(600.));
        let toolbar = size(px(300.), px(40.));
        let gap = px(8.);
        // 下方右对齐。
        assert_eq!(
            toolbar_origin(ui_rect(400., 100., 400., 200.), toolbar, viewport, gap),
            point(px(500.), px(308.))
        );
        // 下方放不下：上方。
        assert_eq!(
            toolbar_origin(ui_rect(400., 300., 400., 280.), toolbar, viewport, gap),
            point(px(500.), px(252.))
        );
        // 上下都放不下：选区内右下角。
        assert_eq!(
            toolbar_origin(ui_rect(0., 10., 1000., 570.), toolbar, viewport, gap),
            point(px(692.), px(532.))
        );
        // 选区贴左边又很窄：不出左边缘。
        assert_eq!(
            toolbar_origin(ui_rect(0., 100., 50., 50.), toolbar, viewport, gap).x,
            px(0.)
        );
    }
}
