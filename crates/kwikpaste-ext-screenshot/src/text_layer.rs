//! 文字模式的文字层：识别行的位置、指针命中与跨行选区，做法同主程序大图预览的文字层。
//!
//! 坐标是选区所在那块屏的截图像素（浮点）。行框四角按阅读方向依次为起点上、终点上、终点下、
//! 起点下；行内字符按界面字体排出的宽度比例摊进行框。选区是整段文字（各行以换行相连）里的
//! 字符序号区间。

use std::ops::Range;

/// 截图像素里的点。
pub type Point = (f32, f32);

/// 一行识别文字。
#[derive(Clone, Debug, PartialEq)]
struct Line {
    /// 行首在整段文字里的字符序号。
    start: usize,
    quad: [Point; 4],
    /// 每个字符边界在行框里的位置（0..=1），共“字符数 + 1”个，单调不减。
    stops: Vec<f32>,
}

impl Line {
    fn chars(&self) -> usize {
        self.stops.len().saturating_sub(1)
    }

    /// 离 `t`（行框里的位置）最近的字符边界。
    fn caret(&self, t: f32) -> usize {
        let after = self.stops.partition_point(|stop| *stop < t);
        let (Some(before), Some(next)) = (
            after.checked_sub(1).and_then(|index| self.stops.get(index)),
            self.stops.get(after),
        ) else {
            return after.min(self.chars());
        };
        if t - before <= next - t {
            after - 1
        } else {
            after
        }
    }

    fn placed(&self) -> Placed {
        Placed::new(&self.quad)
    }
}

/// 一行的走向：起点中点、终点中点和行高。
struct Placed {
    from: Point,
    to: Point,
    thickness: f32,
}

impl Placed {
    fn new(quad: &[Point; 4]) -> Self {
        let [top_start, top_end, bottom_end, bottom_start] = *quad;
        Self {
            from: midpoint(top_start, bottom_start),
            to: midpoint(top_end, bottom_end),
            thickness: (distance(top_start, bottom_start) + distance(top_end, bottom_end)) / 2.,
        }
    }

    /// `point` 投到行的走向上的位置（0 是起点，1 是终点）和离中线的距离。
    fn project(&self, point: Point) -> (f32, f32) {
        let axis = (self.to.0 - self.from.0, self.to.1 - self.from.1);
        let length = (axis.0 * axis.0 + axis.1 * axis.1).sqrt().max(f32::EPSILON);
        let offset = (point.0 - self.from.0, point.1 - self.from.1);
        let along = (offset.0 * axis.0 + offset.1 * axis.1) / length;
        let across = (offset.0 * axis.1 - offset.1 * axis.0) / length;
        (along / length, across.abs())
    }

    fn contains(&self, point: Point) -> bool {
        let (t, across) = self.project(point);
        (0. ..=1.).contains(&t) && across <= self.thickness / 2.
    }

    /// 到行框的距离，框内为 0。
    fn gap(&self, point: Point) -> f32 {
        let (t, across) = self.project(point);
        let length = distance(self.from, self.to);
        let along = if t < 0. {
            -t * length
        } else if t > 1. {
            (t - 1.) * length
        } else {
            0.
        };
        along.hypot((across - self.thickness / 2.).max(0.))
    }
}

/// 一次识别的全部行。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLayer {
    lines: Vec<Line>,
    /// 各行以换行相连的整段文字。
    text: String,
    /// 整段文字的字符数。
    len: usize,
}

impl TextLayer {
    /// `lines` 是各行的文字和四角；`measure` 给出一行文字每个字符边界的横坐标（从 0 开始，
    /// 共“字符数 + 1”个），只用比例。量不出宽度的行按字符数平分。
    pub fn new(
        lines: impl IntoIterator<Item = (String, [Point; 4])>,
        mut measure: impl FnMut(&str) -> Vec<f32>,
    ) -> Self {
        let mut layer = Self::default();
        for (text, quad) in lines {
            let chars = text.chars().count();
            if !layer.lines.is_empty() {
                layer.text.push('\n');
                layer.len += 1;
            }
            let offsets = measure(&text);
            let width = offsets.last().copied().unwrap_or(0.);
            let stops = if offsets.len() == chars + 1 && width > 0. {
                offsets.iter().map(|x| (x / width).clamp(0., 1.)).collect()
            } else {
                (0..=chars)
                    .map(|index| index as f32 / chars.max(1) as f32)
                    .collect()
            };
            layer.lines.push(Line {
                start: layer.len,
                quad,
                stops,
            });
            layer.text.push_str(&text);
            layer.len += chars;
        }
        layer
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// 各行以换行相连的整段文字。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 字符区间里的文字。
    pub fn slice(&self, range: Range<usize>) -> String {
        self.text
            .chars()
            .skip(range.start)
            .take(range.end.saturating_sub(range.start))
            .collect()
    }

    /// 全部文字。
    pub fn all(&self) -> Range<usize> {
        0..self.len
    }

    /// 指针落在哪一行的框里。
    pub fn line_at(&self, point: Point) -> Option<usize> {
        self.lines
            .iter()
            .position(|line| line.chars() > 0 && line.placed().contains(point))
    }

    /// 第 `index` 行的字符区间。
    pub fn line_range(&self, index: usize) -> Range<usize> {
        self.lines
            .get(index)
            .map_or(0..0, |line| line.start..line.start + line.chars())
    }

    /// 指针在文字上时的插入点（整段文字里的字符序号）。
    pub fn caret_at(&self, point: Point) -> Option<usize> {
        let line = self.lines.get(self.line_at(point)?)?;
        Some(caret_on(line, point))
    }

    /// 拖选时的插入点：指针不在任何行上就取离它最近的一行。
    pub fn nearest_caret(&self, point: Point) -> Option<usize> {
        let line = self
            .lines
            .iter()
            .filter(|line| line.chars() > 0)
            .min_by(|a, b| a.placed().gap(point).total_cmp(&b.placed().gap(point)))?;
        Some(caret_on(line, point))
    }

    /// 每一行整个行框，铺淡底用。
    pub fn regions(&self) -> impl Iterator<Item = [Point; 4]> + '_ {
        self.lines
            .iter()
            .filter(|line| line.chars() > 0)
            .map(|line| line.quad)
    }

    /// 选区在各行上的高亮块。
    pub fn highlights(&self, range: &Range<usize>) -> Vec<[Point; 4]> {
        self.lines
            .iter()
            .filter_map(|line| {
                let from = range.start.max(line.start) - line.start;
                let to = range
                    .end
                    .min(line.start + line.chars())
                    .checked_sub(line.start)?;
                if from >= to {
                    return None;
                }
                let [top_start, top_end, bottom_end, bottom_start] = line.quad;
                let (t0, t1) = (*line.stops.get(from)?, *line.stops.get(to)?);
                Some([
                    lerp(top_start, top_end, t0),
                    lerp(top_start, top_end, t1),
                    lerp(bottom_start, bottom_end, t1),
                    lerp(bottom_start, bottom_end, t0),
                ])
            })
            .collect()
    }
}

fn caret_on(line: &Line, point: Point) -> usize {
    let (t, _) = line.placed().project(point);
    line.start + line.caret(t)
}

fn midpoint(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2., (a.1 + b.1) / 2.)
}

fn distance(a: Point, b: Point) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> [Point; 4] {
        [
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ]
    }

    /// 两行等宽字符：“ab”在上（10..30 × 10..20）、“cde”在下（10..40 × 40..50）。
    fn layer() -> TextLayer {
        TextLayer::new(
            [
                ("ab".to_owned(), rect(10., 10., 20., 10.)),
                ("cde".to_owned(), rect(10., 40., 30., 10.)),
            ],
            |text| (0..=text.chars().count()).map(|i| i as f32).collect(),
        )
    }

    #[test]
    fn carets_count_through_the_joined_text() {
        let layer = layer();
        assert_eq!(layer.all(), 0..6);
        assert_eq!(layer.text(), "ab\ncde");
        assert_eq!(layer.line_range(1), 3..6);
        assert_eq!(layer.caret_at((12., 15.)), Some(0));
        assert_eq!(layer.caret_at((39., 45.)), Some(6));
        assert_eq!(layer.caret_at((50., 30.)), None);
    }

    #[test]
    fn a_drag_across_lines_selects_in_reading_order() {
        let layer = layer();
        // 从第一行“b”前拖到第二行“d”后，再拖到两行之间、下一行的左边：吸到最近的行上。
        let anchor = layer.caret_at((20., 15.)).expect("on the first line");
        let focus = layer
            .nearest_caret((31., 52.))
            .expect("near the second line");
        assert_eq!((anchor, focus), (1, 5));
        assert_eq!(layer.slice(anchor..focus), "b\ncd");
        assert_eq!(layer.nearest_caret((0., 44.)), Some(3));
        assert_eq!(layer.nearest_caret((60., 12.)), Some(2));
    }

    #[test]
    fn highlights_cover_the_selected_part_of_each_line() {
        let blocks = layer().highlights(&(1..4));
        let expected = [
            [(20., 10.), (30., 10.), (30., 20.), (20., 20.)],
            [(10., 40.), (20., 40.), (20., 50.), (10., 50.)],
        ];
        assert_eq!(blocks.len(), expected.len());
        for (block, expected) in blocks.iter().zip(expected) {
            for (point, expected) in block.iter().zip(expected) {
                assert!(distance(*point, expected) < 1e-3, "{block:?}");
            }
        }
    }

    #[test]
    fn unmeasured_lines_split_evenly() {
        let layer = TextLayer::new([("abcd".to_owned(), rect(0., 0., 40., 10.))], |_| {
            Vec::new()
        });
        assert_eq!(layer.caret_at((19., 5.)), Some(2));
    }
}
