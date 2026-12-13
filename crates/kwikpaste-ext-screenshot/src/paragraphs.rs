//! 段落合并：识别行（阅读顺序）按位置并成段落，整组段落一次翻译，免得一句话被拆开翻错。
//!
//! 相邻两行（`h` 取两行行高中较大者）同时满足以下条件时并进同一段：行高相差不超过 `0.25h`；
//! 上下间距不超过 `0.8h`；水平方向至少有较短一行一半的重叠，或左边缘相差不超过 `h`。
//! 行高、位置都按行框的外接矩形算（旋转的文字也一样）。

use crate::text_layer::Point;

/// 截图像素里的轴对齐矩形（浮点，右、下不含）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    /// 四边形的外接矩形。
    pub fn around(quad: &[Point; 4]) -> Self {
        quad.iter().fold(
            Area {
                left: f32::INFINITY,
                top: f32::INFINITY,
                right: f32::NEG_INFINITY,
                bottom: f32::NEG_INFINITY,
            },
            |area, &(x, y)| Area {
                left: area.left.min(x),
                top: area.top.min(y),
                right: area.right.max(x),
                bottom: area.bottom.max(y),
            },
        )
    }

    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    pub fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub fn contains(&self, (x, y): Point) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    fn union(self, other: Area) -> Area {
        Area {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

/// 段落框四周各扩出的像素。
const PADDING: f32 = 2.;

#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub text: String,
    /// 各行外接矩形之并，四周各扩 2 像素，不出 `clip`。
    pub area: Area,
    /// 各行行高的中位数。
    pub line_height: f32,
}

/// 把阅读顺序的识别行并成段落；空行跳过。`clip` 是截图（选区）的范围。
pub fn merge(lines: &[(String, [Point; 4])], clip: Area) -> Vec<Paragraph> {
    let mut groups: Vec<(String, Area, Vec<f32>)> = Vec::new();
    let mut previous: Option<Area> = None;
    for (text, quad) in lines {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let line = Area::around(quad);
        match groups.last_mut() {
            Some((joined, area, heights)) if previous.is_some_and(|last| continues(last, line)) => {
                join(joined, text);
                *area = area.union(line);
                heights.push(line.height());
            }
            _ => groups.push((text.to_owned(), line, vec![line.height()])),
        }
        previous = Some(line);
    }

    groups
        .into_iter()
        .map(|(text, area, mut heights)| {
            heights.sort_by(f32::total_cmp);
            Paragraph {
                text,
                area: Area {
                    left: (area.left - PADDING).max(clip.left),
                    top: (area.top - PADDING).max(clip.top),
                    right: (area.right + PADDING).min(clip.right),
                    bottom: (area.bottom + PADDING).min(clip.bottom),
                },
                line_height: heights.get(heights.len() / 2).copied().unwrap_or(0.),
            }
        })
        .collect()
}

/// `next` 是不是 `last` 所在段落的下一行。
fn continues(last: Area, next: Area) -> bool {
    let h = last.height().max(next.height());
    let similar = (last.height() - next.height()).abs() <= 0.25 * h;
    let close = next.top - last.bottom <= 0.8 * h;
    let overlap = last.right.min(next.right) - last.left.max(next.left);
    let aligned =
        overlap >= 0.5 * last.width().min(next.width()) || (last.left - next.left).abs() <= h;
    similar && close && aligned
}

/// 接上下一行：两侧都是中日文字时直接相连；上一行以 `-` 结尾、下一行以小写字母开头时去掉连字符
/// 相连；其余加一个空格。
fn join(text: &mut String, next: &str) {
    match (text.chars().next_back(), next.chars().next()) {
        (Some(last), Some(first)) if joins_directly(last) && joins_directly(first) => {}
        (Some('-'), Some(first)) if first.is_lowercase() => {
            text.pop();
        }
        _ => text.push(' '),
    }
    text.push_str(next);
}

/// 不用空格分词的文字：汉字、假名和全角标点。韩文按词加空格，折行处是空格，不算在内。
fn joins_directly(c: char) -> bool {
    matches!(
        u32::from(c),
        0x2E80..=0x312F // 部首、CJK 符号与标点、假名、注音
            | 0x31A0..=0x9FFF // 注音扩展到 CJK 统一汉字
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF // 全角形式
            | 0x20000..=0x3FFFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: Area = Area {
        left: 0.,
        top: 0.,
        right: 1000.,
        bottom: 1000.,
    };

    fn line(text: &str, left: f32, top: f32, width: f32, height: f32) -> (String, [Point; 4]) {
        (
            text.to_owned(),
            [
                (left, top),
                (left + width, top),
                (left + width, top + height),
                (left, top + height),
            ],
        )
    }

    fn texts(lines: &[(String, [Point; 4])]) -> Vec<String> {
        merge(lines, CLIP).into_iter().map(|p| p.text).collect()
    }

    #[test]
    fn neighbouring_lines_of_a_paragraph_merge() {
        let paragraphs = merge(
            &[
                line("Open Settings, choose", 100., 100., 400., 20.),
                line("Account.", 100., 126., 120., 20.),
            ],
            CLIP,
        );
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(paragraphs[0].text, "Open Settings, choose Account.");
        assert_eq!(
            paragraphs[0].area,
            Area {
                left: 98.,
                top: 98.,
                right: 502.,
                bottom: 148.,
            }
        );
        assert_eq!(paragraphs[0].line_height, 20.);
    }

    #[test]
    fn a_heading_over_body_text_is_its_own_paragraph() {
        // 行高差 12 > 0.25 × 32。
        let lines = [
            line("Sync your notes", 100., 100., 400., 32.),
            line("Northwind keeps", 100., 136., 400., 20.),
        ];
        assert_eq!(texts(&lines).len(), 2);
    }

    #[test]
    fn a_wide_gap_starts_a_new_paragraph() {
        // 间距 18 > 0.8 × 20。
        let lines = [
            line("First block", 100., 100., 400., 20.),
            line("Second block", 100., 138., 400., 20.),
        ];
        assert_eq!(texts(&lines).len(), 2);
        // 间距 16 刚好不超过。
        let lines = [
            line("First block", 100., 100., 400., 20.),
            line("continues", 100., 136., 400., 20.),
        ];
        assert_eq!(texts(&lines).len(), 1);
    }

    #[test]
    fn lines_must_overlap_or_share_the_left_edge() {
        // 下一行在右边一栏：没有重叠，左边缘差 300。
        let lines = [
            line("Left column", 100., 100., 200., 20.),
            line("Right column", 400., 124., 200., 20.),
        ];
        assert_eq!(texts(&lines).len(), 2);
        // 居中的短行：左边缘差得远，但和长行重叠超过一半。
        let lines = [
            line("A centered title line", 100., 100., 400., 20.),
            line("short", 260., 124., 80., 20.),
        ];
        assert_eq!(texts(&lines).len(), 1);
        // 不重叠但左边缘只差 15（不超过行高）：缩进的下一行。
        let lines = [
            line("Item", 100., 100., 40., 20.),
            line("text", 115., 124., 40., 20.),
        ];
        assert_eq!(texts(&lines).len(), 1);
    }

    #[test]
    fn chinese_lines_join_without_a_space() {
        let lines = [
            line("你可以随时在同一页面", 100., 100., 400., 20.),
            line("暂停同步。", 100., 124., 200., 20.),
        ];
        assert_eq!(texts(&lines), ["你可以随时在同一页面暂停同步。"]);
        // 一侧不是中文：加空格。
        let lines = [
            line("同步 Wi-Fi", 100., 100., 400., 20.),
            line("上传", 100., 124., 200., 20.),
        ];
        assert_eq!(texts(&lines), ["同步 Wi-Fi 上传"]);
    }

    #[test]
    fn a_hyphen_before_a_lowercase_word_is_dropped() {
        let lines = [
            line("Notes with attach-", 100., 100., 400., 20.),
            line("ments stay here", 100., 124., 400., 20.),
        ];
        assert_eq!(texts(&lines), ["Notes with attachments stay here"]);
        let lines = [
            line("Built for Wi-", 100., 100., 400., 20.),
            line("Fi networks", 100., 124., 400., 20.),
        ];
        assert_eq!(texts(&lines), ["Built for Wi- Fi networks"]);
    }

    #[test]
    fn padding_stays_inside_the_screenshot() {
        let paragraphs = merge(
            &[line("Edge", 0., 1., 50., 20.)],
            Area {
                right: 50.,
                bottom: 22.,
                ..CLIP
            },
        );
        assert_eq!(
            paragraphs[0].area,
            Area {
                left: 0.,
                top: 0.,
                right: 50.,
                bottom: 22.,
            }
        );
    }
}
