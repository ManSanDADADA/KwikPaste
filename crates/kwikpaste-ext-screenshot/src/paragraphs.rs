//! 识别行先按空间分栏，再在各栏内区分段落、标题、独立控件和表格单元。
//! 保留每行的原始位置，回填背景时不能把整段外接矩形里的图标一起抹掉。

use crate::text_layer::Point;

/// 截图像素里的轴对齐矩形（浮点，右、下不含）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// 多行段落的英文下伸部可能正好落在识别框下边缘，缩放采样还需要一个像素。
pub fn padding(height: f32, multiline: bool) -> f32 {
    let extra = if multiline { 1. } else { 0. };
    ((height * 0.1).max(2.) + extra).min(4.)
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

    fn union(self, other: Area) -> Area {
        Area {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Heading,
    Body,
    Label,
    Cell,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub text: String,
    pub area: Area,
    pub lines: Vec<Area>,
    pub line_height: f32,
    pub kind: Kind,
}

struct Line<'a> {
    text: &'a str,
    area: Area,
}

/// 输入可能是从上到下交错的多个栏，不能直接把识别引擎给的相邻行当作上下文。
pub fn merge(lines: &[(String, [Point; 4])], clip: Area) -> Vec<Paragraph> {
    let mut rows: Vec<_> = lines
        .iter()
        .filter_map(|(text, quad)| {
            let text = text.trim();
            let area = Area::around(quad);
            (!text.is_empty() && area.width() > 0. && area.height() > 0.)
                .then_some(Line { text, area })
        })
        .collect();
    let mut result = Vec::new();
    let h = median_height(rows.iter().map(|line| line.area));
    partition(&mut rows, h, 0, &mut result);
    for paragraph in &mut result {
        let area = paragraph.area;
        let pad = padding(paragraph.line_height, paragraph.lines.len() > 1);
        paragraph.area = Area {
            left: (area.left - pad).max(clip.left),
            top: (area.top - pad).max(clip.top),
            right: (area.right + pad).min(clip.right),
            bottom: (area.bottom + pad).min(clip.bottom),
        };
    }
    result
}

/// 找贯穿整块的空白栏间距；没有纵向通道时沿整行空白分区，可绕过跨栏标题。
fn partition(rows: &mut [Line<'_>], h: f32, depth: usize, out: &mut Vec<Paragraph>) {
    if rows.is_empty() {
        return;
    }
    rows.sort_by(|a, b| {
        a.area
            .top
            .total_cmp(&b.area.top)
            .then(a.area.left.total_cmp(&b.area.left))
    });
    if depth < 12 && rows.len() >= 3 {
        let mut bottom = f32::NEG_INFINITY;
        let mut row_gap = (0, 0.);
        for (i, row) in rows.iter().enumerate() {
            let gap = row.area.top - bottom;
            if i > 0 && gap > row_gap.1 {
                row_gap = (i, gap);
            }
            bottom = bottom.max(row.area.bottom);
        }
        let mut order: Vec<_> = rows.iter().map(|l| l.area).collect();
        order.sort_by(|a, b| a.left.total_cmp(&b.left));
        let mut right = f32::NEG_INFINITY;
        let mut gutter = (0, 0.);
        for (i, area) in order.iter().enumerate() {
            let gap = area.left - right;
            if i > 0 && gap > gutter.1 {
                gutter = (i, gap);
            }
            right = right.max(area.right);
        }
        if gutter.1 >= h * 0.85 && is_table(rows, h) {
            emit_rows(rows, h, true, out);
            return;
        }
        if gutter.1 >= h * 0.85 && gutter.0 >= 2 && rows.len() - gutter.0 >= 2 {
            rows.sort_by(|a, b| a.area.left.total_cmp(&b.area.left));
            let (left, right) = rows.split_at_mut(gutter.0);
            partition(left, h, depth + 1, out);
            partition(right, h, depth + 1, out);
            return;
        }
        if row_gap.1 > h * 0.8 && row_gap.0 > 0 {
            let (above, below) = rows.split_at_mut(row_gap.0);
            partition(above, h, depth + 1, out);
            partition(below, h, depth + 1, out);
            return;
        }
    }
    emit_rows(rows, h, false, out);
}

/// 多条基线重复出现对齐的短字段时按行读表格。长正文的平行双栏仍按列读。
fn is_table(rows: &[Line<'_>], h: f32) -> bool {
    let mut columns: Vec<f32> = Vec::new();
    let mut matched = 0;
    let mut remaining = rows;
    while let Some(first) = remaining.first() {
        let count = remaining
            .iter()
            .take_while(|l| l.area.top - first.area.top < h * 0.45)
            .count();
        let (band, rest) = remaining.split_at(count.max(1));
        remaining = rest;
        if band.len() < 2 || band.iter().any(|l| l.area.width() > h * 16.) {
            continue;
        }
        if columns.is_empty() {
            columns = band.iter().map(|l| l.area.left).collect();
            continue;
        }
        if band
            .iter()
            .filter(|l| columns.iter().any(|x| (*x - l.area.left).abs() < h))
            .take(2)
            .count()
            == 2
        {
            matched += band.len();
        }
    }
    matched > 0 && matched + columns.len() >= rows.len() * 2 / 3
}

fn median_height(areas: impl Iterator<Item = Area>) -> f32 {
    let mut heights: Vec<_> = areas.map(|a| a.height()).collect();
    heights.sort_by(f32::total_cmp);
    let Some(&upper) = heights.get(heights.len() / 2) else {
        return 1.;
    };
    let lower = heights[(heights.len() - 1) / 2];
    ((lower + upper) / 2.).max(1.)
}

/// 同一基线上的控件按横坐标排序。段内合并始终局限在本次分区中。
fn emit_rows(rows: &mut [Line<'_>], h: f32, table: bool, out: &mut Vec<Paragraph>) {
    let start = out.len();
    let mut i = 0;
    while let Some(first) = rows.get(i) {
        let top = first.area.top;
        let limit = first.area.height() * 0.45;
        let count = rows[i..]
            .iter()
            .take_while(|r| r.area.top - top < limit)
            .count()
            .max(1);
        let band = &mut rows[i..i + count];
        band.sort_by(|a, b| a.area.left.total_cmp(&b.area.left));
        for line in band {
            let area = line.area;
            let kind = if count > 1 {
                Kind::Cell
            } else if area.height() > h * 1.35 {
                Kind::Heading
            } else if area.width() < area.height() * 12. {
                Kind::Label
            } else {
                Kind::Body
            };
            if let Some(prev) = out.get_mut(start..).and_then(|v| v.last_mut())
                && !table
                && !matches!(kind, Kind::Cell | Kind::Heading)
                && !matches!(prev.kind, Kind::Cell | Kind::Heading)
                && let Some(&last) = prev.lines.last()
                && continues(last, area, &prev.text, line.text)
            {
                join(&mut prev.text, line.text);
                prev.area = prev.area.union(area);
                prev.lines.push(area);
                prev.kind = Kind::Body;
                continue;
            }
            out.push(Paragraph {
                text: line.text.to_owned(),
                area,
                lines: vec![area],
                line_height: area.height(),
                kind,
            });
        }
        i += count;
    }
    for p in &mut out[start..] {
        p.line_height = median_height(p.lines.iter().copied());
    }
}

/// 相邻同级、水平重叠的行才可能续段。项目符号和短菜单行各自保留。
fn continues(last: Area, next: Area, previous: &str, text: &str) -> bool {
    let h = last.height().max(next.height());
    let gap = next.top - last.bottom;
    let overlap = last.right.min(next.right) - last.left.max(next.left);
    if (last.height() - next.height()).abs() > 0.25 * h
        || gap > 0.8 * h
        || gap < -0.25 * h
        || (overlap < 0.5 * last.width().min(next.width()) && (last.left - next.left).abs() > h)
        || text.starts_with(['•', '●', '▪', '‣', '–', '★', '☐', '✓'])
        || text.starts_with("- ")
        || [". ", ") ", "、"].iter().any(|s| {
            text.trim_start_matches(|c: char| c.is_ascii_digit())
                .starts_with(s)
        })
    {
        return false;
    }
    if previous.ends_with(['.', '!', '?', '。', '！', '？', ':', '：'])
        && (gap > h * 0.38 || last.width() < next.width() * 0.78)
    {
        return false;
    }
    let short = last.width().max(next.width()) < h * 11.;
    !(short
        && ((gap > h * 0.35 && !previous.ends_with('-'))
            || (text.starts_with(char::is_uppercase)
                && !previous.ends_with([',', '-'])
                && !previous.contains(' '))))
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
    fn interleaved_sidebar_does_not_interrupt_the_article() {
        let lines = [
            line("Settings", 24., 40., 90., 20.),
            line("To get started open", 290., 42., 550., 20.),
            line("Shortcuts", 24., 70., 100., 20.),
            line("the preferences panel.", 290., 68., 450., 20.),
        ];
        assert_eq!(
            texts(&lines),
            [
                "Settings",
                "Shortcuts",
                "To get started open the preferences panel."
            ]
        );
    }

    #[test]
    fn table_is_row_major_and_bullets_are_independent() {
        let cells = [
            line("Time", 210., 100., 50., 18.),
            line("Meeting", 10., 102., 80., 18.),
            line("Review", 10., 126., 90., 18.),
            line("09:30", 210., 125., 60., 18.),
        ];
        assert_eq!(texts(&cells), ["Meeting", "Time", "Review", "09:30"]);
        assert!(merge(&cells, CLIP).iter().all(|p| p.kind == Kind::Cell));
        let bullets = [
            line("• First item of the list", 20., 10., 340., 20.),
            line("• Second item of the list", 20., 35., 370., 20.),
        ];
        assert_eq!(texts(&bullets).len(), 2);
    }

    #[test]
    fn table_title_retains_its_own_typography() {
        let rows = [
            line("Account settings", 10., 5., 175., 34.),
            line("Name", 10., 50., 70., 20.),
            line("Status", 210., 50., 70., 20.),
            line("Jane", 10., 80., 60., 20.),
            line("Pending", 210., 80., 75., 20.),
        ];
        let paragraphs = merge(&rows, CLIP);
        assert_eq!(paragraphs[0].kind, Kind::Heading);
        assert!(paragraphs[1..].iter().all(|p| p.kind == Kind::Cell));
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
                left: 97.,
                top: 97.,
                right: 503.,
                bottom: 149.,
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
