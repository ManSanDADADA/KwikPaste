//! 工具和每个工具记住的变体、样式。

use super::model::{Annotation, Color, Filter, Level, Shape, Style, push_point, rect_from, snap45};
use crate::geometry::Point;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Shape,
    Line,
    Pen,
    Highlighter,
    Text,
    Number,
    Filter,
    Eraser,
}

impl Tool {
    pub const ALL: [Tool; 9] = [
        Tool::Select,
        Tool::Shape,
        Tool::Line,
        Tool::Pen,
        Tool::Highlighter,
        Tool::Text,
        Tool::Number,
        Tool::Filter,
        Tool::Eraser,
    ];

    /// `Key::Tool(n)`：0 选择，1–8 依次是 Shape、Line、Pen、Highlighter、Text、Number、Filter、Eraser。
    pub fn from_key(n: u8) -> Option<Tool> {
        Tool::ALL.get(usize::from(n)).copied()
    }

    /// 会画出新标注的工具（Select、Eraser 不算）。
    pub fn draws(self) -> bool {
        !matches!(self, Tool::Select | Tool::Eraser)
    }

    /// 画出这种形状的工具。
    pub fn for_shape(shape: &Shape) -> Tool {
        match shape {
            Shape::Rect { .. } => Tool::Shape,
            Shape::Line { .. } => Tool::Line,
            Shape::Pen {
                highlighter: false, ..
            } => Tool::Pen,
            Shape::Pen {
                highlighter: true, ..
            } => Tool::Highlighter,
            Shape::Text { .. } => Tool::Text,
            Shape::Number { .. } => Tool::Number,
            Shape::Filter { .. } => Tool::Filter,
        }
    }

    fn index(self) -> usize {
        Tool::ALL.iter().position(|tool| *tool == self).unwrap_or(0)
    }
}

const DEFAULT_STYLE: Style = Style {
    color: Color::Red,
    level: Level::Medium,
};

/// 每个工具记住的变体和样式，进程内有效（扩展常驻，快贴退出时清掉）。
#[derive(Clone, Debug, PartialEq)]
pub struct Remembered {
    pub ellipse: bool,
    pub filled: bool,
    pub arrow: bool,
    pub filter: Filter,
    /// 每个工具一份，按 `Tool::ALL` 的顺序。
    styles: [Style; 9],
}

impl Default for Remembered {
    fn default() -> Self {
        Self {
            ellipse: false,
            filled: false,
            arrow: true,
            filter: Filter::Mosaic,
            styles: [DEFAULT_STYLE; 9],
        }
    }
}

impl Remembered {
    pub fn style(&self, tool: Tool) -> Style {
        self.styles
            .get(tool.index())
            .copied()
            .unwrap_or(DEFAULT_STYLE)
    }

    pub fn set_style(&mut self, tool: Tool, style: Style) {
        if let Some(slot) = self.styles.get_mut(tool.index()) {
            *slot = style;
        }
    }

    /// 用当前变体把一次拖动变成形状。Select、Eraser 返回 None。
    /// Number 用传进来的 `number`；Text 的文字为空、extent 为 (0, 0)；Pen 是 [from, to] 去重。
    pub fn shape(
        &self,
        tool: Tool,
        from: Point,
        to: Point,
        shift: bool,
        number: u32,
    ) -> Option<Shape> {
        match tool {
            Tool::Select | Tool::Eraser => None,
            Tool::Shape => Some(Shape::Rect {
                rect: rect_from(from, to, shift),
                ellipse: self.ellipse,
                filled: self.filled,
            }),
            Tool::Line => Some(Shape::Line {
                from,
                to: if shift { snap45(from, to) } else { to },
                arrow: self.arrow,
            }),
            Tool::Pen | Tool::Highlighter => {
                let mut points = vec![from];
                push_point(&mut points, to);
                Some(Shape::Pen {
                    points,
                    highlighter: tool == Tool::Highlighter,
                })
            }
            Tool::Text => Some(Shape::Text {
                at: from,
                text: String::new(),
                extent: (0, 0),
            }),
            Tool::Number => Some(Shape::Number {
                center: from,
                value: number,
            }),
            Tool::Filter => Some(Shape::Filter {
                rect: rect_from(from, to, false),
                filter: self.filter,
            }),
        }
    }

    /// 记下这个标注的变体和样式，当作画它的那种工具的，返回那种工具。
    pub fn learn(&mut self, annotation: &Annotation) -> Tool {
        let tool = Tool::for_shape(&annotation.shape);
        self.set_style(tool, annotation.style);
        match annotation.shape {
            Shape::Rect {
                ellipse, filled, ..
            } => {
                self.ellipse = ellipse;
                self.filled = filled;
            }
            Shape::Line { arrow, .. } => self.arrow = arrow,
            Shape::Filter { filter, .. } => self.filter = filter,
            Shape::Pen { .. } | Shape::Text { .. } | Shape::Number { .. } => {}
        }
        tool
    }

    /// 按画它的那种工具记住的变体和样式改这个标注。
    pub fn apply(&self, annotation: &mut Annotation) {
        annotation.style = self.style(Tool::for_shape(&annotation.shape));
        match &mut annotation.shape {
            Shape::Rect {
                ellipse, filled, ..
            } => {
                *ellipse = self.ellipse;
                *filled = self.filled;
            }
            Shape::Line { arrow, .. } => *arrow = self.arrow,
            Shape::Filter { filter, .. } => *filter = self.filter,
            Shape::Pen { .. } | Shape::Text { .. } | Shape::Number { .. } => {}
        }
    }
}

/// 样式条第一段的变体按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Rect,
    Ellipse,
    Stroke,
    Fill,
    Arrow,
    Line,
    Mosaic,
    Blur,
}

impl Variant {
    /// 这个工具的变体，两个一组，一组里只有一个开着。
    pub fn of(tool: Tool) -> &'static [[Variant; 2]] {
        match tool {
            Tool::Shape => &[
                [Variant::Rect, Variant::Ellipse],
                [Variant::Stroke, Variant::Fill],
            ],
            Tool::Line => &[[Variant::Arrow, Variant::Line]],
            Tool::Filter => &[[Variant::Mosaic, Variant::Blur]],
            _ => &[],
        }
    }

    pub fn is_on(self, tools: &Remembered) -> bool {
        match self {
            Variant::Rect => !tools.ellipse,
            Variant::Ellipse => tools.ellipse,
            Variant::Stroke => !tools.filled,
            Variant::Fill => tools.filled,
            Variant::Arrow => tools.arrow,
            Variant::Line => !tools.arrow,
            Variant::Mosaic => tools.filter == Filter::Mosaic,
            Variant::Blur => tools.filter == Filter::Blur,
        }
    }

    pub fn apply(self, tools: &mut Remembered) {
        match self {
            Variant::Rect | Variant::Ellipse => tools.ellipse = self == Variant::Ellipse,
            Variant::Stroke | Variant::Fill => tools.filled = self == Variant::Fill,
            Variant::Arrow | Variant::Line => tools.arrow = self == Variant::Arrow,
            Variant::Mosaic => tools.filter = Filter::Mosaic,
            Variant::Blur => tools.filter = Filter::Blur,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn number_keys_pick_tools() {
        assert_eq!(Tool::from_key(0), Some(Tool::Select));
        assert_eq!(Tool::from_key(1), Some(Tool::Shape));
        assert_eq!(Tool::from_key(2), Some(Tool::Line));
        assert_eq!(Tool::from_key(3), Some(Tool::Pen));
        assert_eq!(Tool::from_key(4), Some(Tool::Highlighter));
        assert_eq!(Tool::from_key(5), Some(Tool::Text));
        assert_eq!(Tool::from_key(6), Some(Tool::Number));
        assert_eq!(Tool::from_key(7), Some(Tool::Filter));
        assert_eq!(Tool::from_key(8), Some(Tool::Eraser));
        assert_eq!(Tool::from_key(9), None);
    }

    #[test]
    fn only_drawing_tools_draw() {
        assert!(!Tool::Select.draws());
        assert!(!Tool::Eraser.draws());
        assert!(Tool::Pen.draws());
        assert!(Tool::Filter.draws());
    }

    #[test]
    fn shape_tool_makes_squares_with_shift() {
        let tools = Remembered::default();
        assert_eq!(
            tools.shape(Tool::Shape, p(10, 10), p(30, 20), true, 1),
            Some(Shape::Rect {
                rect: Rect {
                    left: 10,
                    top: 10,
                    right: 30,
                    bottom: 30
                },
                ellipse: false,
                filled: false
            })
        );
    }

    #[test]
    fn line_tool_follows_the_arrow_flag_and_snaps() {
        let mut tools = Remembered::default();
        assert_eq!(
            tools.shape(Tool::Line, p(0, 0), p(10, 1), true, 1),
            Some(Shape::Line {
                from: p(0, 0),
                to: p(10, 0),
                arrow: true
            })
        );
        tools.arrow = false;
        assert_eq!(
            tools.shape(Tool::Line, p(0, 0), p(10, 1), false, 1),
            Some(Shape::Line {
                from: p(0, 0),
                to: p(10, 1),
                arrow: false
            })
        );
    }

    #[test]
    fn other_tools_make_their_initial_shapes() {
        let tools = Remembered::default();
        assert_eq!(tools.shape(Tool::Select, p(0, 0), p(5, 5), false, 1), None);
        assert_eq!(tools.shape(Tool::Eraser, p(0, 0), p(5, 5), false, 1), None);
        assert_eq!(
            tools.shape(Tool::Pen, p(1, 1), p(1, 1), false, 1),
            Some(Shape::Pen {
                points: vec![p(1, 1)],
                highlighter: false
            })
        );
        assert_eq!(
            tools.shape(Tool::Highlighter, p(1, 1), p(2, 2), false, 1),
            Some(Shape::Pen {
                points: vec![p(1, 1), p(2, 2)],
                highlighter: true
            })
        );
        assert_eq!(
            tools.shape(Tool::Number, p(4, 4), p(9, 9), false, 7),
            Some(Shape::Number {
                center: p(4, 4),
                value: 7
            })
        );
        assert_eq!(
            tools.shape(Tool::Text, p(4, 4), p(9, 9), false, 1),
            Some(Shape::Text {
                at: p(4, 4),
                text: String::new(),
                extent: (0, 0)
            })
        );
        assert_eq!(
            tools.shape(Tool::Filter, p(0, 0), p(5, 5), false, 1),
            Some(Shape::Filter {
                rect: Rect {
                    left: 0,
                    top: 0,
                    right: 5,
                    bottom: 5
                },
                filter: Filter::Mosaic
            })
        );
    }

    #[test]
    fn set_style_only_changes_that_tool() {
        let mut tools = Remembered::default();
        let green = Style {
            color: Color::Green,
            level: Level::Large,
        };
        tools.set_style(Tool::Pen, green);
        assert_eq!(tools.style(Tool::Pen), green);
        for tool in Tool::ALL {
            if tool != Tool::Pen {
                assert_eq!(tools.style(tool), Remembered::default().style(tool));
            }
        }
    }

    #[test]
    fn a_selected_annotation_is_restyled_through_its_tool_memory() {
        let green = Style {
            color: Color::Green,
            level: Level::Small,
        };
        let mut annotation = Annotation {
            id: 0,
            shape: Shape::Rect {
                rect: Rect::default(),
                ellipse: true,
                filled: false,
            },
            style: green,
        };
        let mut tools = Remembered::default();
        assert_eq!(tools.learn(&annotation), Tool::Shape);
        assert_eq!(tools.style(Tool::Shape), green);
        assert!(Variant::Ellipse.is_on(&tools) && Variant::Stroke.is_on(&tools));

        Variant::Fill.apply(&mut tools);
        Variant::Rect.apply(&mut tools);
        tools.apply(&mut annotation);
        assert_eq!(
            annotation.shape,
            Shape::Rect {
                rect: Rect::default(),
                ellipse: false,
                filled: true,
            }
        );
        assert_eq!(annotation.style, green);
    }

    #[test]
    fn each_variant_pair_has_exactly_one_on() {
        let mut tools = Remembered::default();
        for tool in Tool::ALL {
            for pair in Variant::of(tool) {
                for variant in pair {
                    variant.apply(&mut tools);
                    assert_eq!(
                        pair.map(|other| other.is_on(&tools)),
                        pair.map(|other| other == *variant)
                    );
                }
            }
        }
    }
}
