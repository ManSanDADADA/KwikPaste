//! 编辑窗里作用于整段文本的快捷操作。

use super::merge_lines::merge_wrapped_lines;

/// 制表符对齐的列宽。
const TAB_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTool {
    /// 去掉全文首尾空白和空行。
    Trim,
    /// 每行去掉行首空白。
    TrimLeading,
    /// 每行去掉行尾空白。
    TrimTrailing,
    /// 每行去掉行首和行尾空白。
    TrimBoth,
    /// 制表符换成空格，补到下一个 4 列的整数倍。
    TabsToSpaces,
    /// 全部转大写。
    Uppercase,
    /// 全部转小写。
    Lowercase,
    /// 每个单词首字母大写，其余小写。
    TitleCase,
    /// 换行符统一为 `\r\n`。
    ToCrlf,
    /// 换行符统一为 `\n`。
    ToLf,
    /// 换行符统一为 `\r`。
    ToCr,
    /// 删掉完全为空的行。
    RemoveEmptyLines,
    /// 删掉空行和只有空白的行。
    RemoveBlankLines,
    /// 合并段落内的换行，空行分隔的段落保留。
    MergeLines,
    /// 行顺序倒过来。
    ReverseLines,
    /// 按字符顺序升序排列各行。
    SortAscending,
    /// 升序排列各行，不区分大小写。
    SortAscendingIgnoreCase,
    /// 按字符顺序降序排列各行。
    SortDescending,
    /// 降序排列各行，不区分大小写。
    SortDescendingIgnoreCase,
}

impl TextTool {
    pub fn apply(self, text: &str) -> String {
        match self {
            Self::Trim => text.trim().to_owned(),
            Self::TrimLeading => map_lines(text, |lines| {
                lines
                    .into_iter()
                    .map(|line| line.trim_start().to_owned())
                    .collect()
            }),
            Self::TrimTrailing => map_lines(text, |lines| {
                lines
                    .into_iter()
                    .map(|line| line.trim_end().to_owned())
                    .collect()
            }),
            Self::TrimBoth => map_lines(text, |lines| {
                lines
                    .into_iter()
                    .map(|line| line.trim().to_owned())
                    .collect()
            }),
            Self::TabsToSpaces => tabs_to_spaces(text),
            Self::Uppercase => text.to_uppercase(),
            Self::Lowercase => text.to_lowercase(),
            Self::TitleCase => title_case(text),
            Self::ToCrlf => normalize_eol(text).replace('\n', "\r\n"),
            Self::ToLf => normalize_eol(text),
            Self::ToCr => normalize_eol(text).replace('\n', "\r"),
            Self::RemoveEmptyLines => map_lines(text, |lines| {
                lines
                    .into_iter()
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect()
            }),
            Self::RemoveBlankLines => map_lines(text, |lines| {
                lines
                    .into_iter()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            }),
            Self::MergeLines => merge_wrapped_lines(text),
            Self::ReverseLines => map_lines(text, |lines| {
                lines.into_iter().rev().map(str::to_owned).collect()
            }),
            Self::SortAscending => sort_lines(text, false, false),
            Self::SortAscendingIgnoreCase => sort_lines(text, false, true),
            Self::SortDescending => sort_lines(text, true, false),
            Self::SortDescendingIgnoreCase => sort_lines(text, true, true),
        }
    }
}

/// 把各行交给 `edit` 改写再接回去；换行符沿用原文（含 `\r\n` 时用 `\r\n`），原文末尾有换行则保留。
fn map_lines(text: &str, edit: impl FnOnce(Vec<&str>) -> Vec<String>) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines = edit(text.lines().collect());
    if lines.is_empty() {
        return String::new();
    }

    let mut result = lines.join(eol);
    if text.ends_with('\n') {
        result.push_str(eol);
    }
    result
}

/// 按行排序；`ignore_case` 时用小写比较，大小写不同的相同行保持原来的先后。
fn sort_lines(text: &str, descending: bool, ignore_case: bool) -> String {
    map_lines(text, |mut lines| {
        if ignore_case {
            lines.sort_by_cached_key(|line| line.to_lowercase());
        } else {
            lines.sort();
        }
        if descending {
            lines.reverse();
        }
        lines.into_iter().map(str::to_owned).collect()
    })
}

/// 把 `\r\n` 和单独的 `\r` 都换成 `\n`。
fn normalize_eol(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn tabs_to_spaces(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut column = 0;
    for ch in text.chars() {
        match ch {
            '\t' => {
                let width = TAB_WIDTH - column % TAB_WIDTH;
                result.extend(std::iter::repeat_n(' ', width));
                column += width;
            }
            '\n' | '\r' => {
                result.push(ch);
                column = 0;
            }
            _ => {
                result.push(ch);
                column += 1;
            }
        }
    }
    result
}

/// 字母数字和撇号连成一个单词（`don't` 是一个词）。
fn title_case(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_word = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '\'' {
            if in_word {
                result.extend(ch.to_lowercase());
            } else {
                result.extend(ch.to_uppercase());
            }
            in_word = true;
        } else {
            result.push(ch);
            in_word = false;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_rewrite_whole_text() {
        let text = "\n\n  first\nline\n \t\nsecond\n\n";
        assert_eq!(TextTool::Trim.apply(text), "first\nline\n \t\nsecond");
        assert_eq!(
            TextTool::RemoveBlankLines.apply(text),
            "  first\nline\nsecond\n"
        );
        assert_eq!(
            TextTool::RemoveEmptyLines.apply(text),
            "  first\nline\n \t\nsecond\n"
        );
        assert_eq!(
            TextTool::MergeLines.apply("first\nline\n\nsecond"),
            "first line\n\nsecond"
        );
    }

    #[test]
    fn trims_each_line() {
        let text = "  a \n\tb\t\n c";
        assert_eq!(TextTool::TrimLeading.apply(text), "a \nb\t\nc");
        assert_eq!(TextTool::TrimTrailing.apply(text), "  a\n\tb\n c");
        assert_eq!(TextTool::TrimBoth.apply(text), "a\nb\nc");
    }

    #[test]
    fn tabs_align_to_the_next_stop() {
        assert_eq!(TextTool::TabsToSpaces.apply("\ta\n ab\tc"), "    a\n ab c");
    }

    #[test]
    fn converts_case() {
        assert_eq!(TextTool::Uppercase.apply("aB c"), "AB C");
        assert_eq!(TextTool::Lowercase.apply("aB C"), "ab c");
        assert_eq!(
            TextTool::TitleCase.apply("hELLO wORLD, don't x1y"),
            "Hello World, Don't X1y"
        );
    }

    #[test]
    fn converts_line_endings() {
        let mixed = "a\r\nb\nc\rd";
        assert_eq!(TextTool::ToLf.apply(mixed), "a\nb\nc\nd");
        assert_eq!(TextTool::ToCrlf.apply(mixed), "a\r\nb\r\nc\r\nd");
        assert_eq!(TextTool::ToCr.apply(mixed), "a\rb\rc\rd");
    }

    #[test]
    fn line_edits_keep_the_original_line_ending() {
        assert_eq!(TextTool::ReverseLines.apply("a\r\nb\r\nc"), "c\r\nb\r\na");
        assert_eq!(TextTool::SortAscending.apply("b\na\nc\n"), "a\nb\nc\n");
        assert_eq!(TextTool::RemoveEmptyLines.apply("a\r\n\r\nb"), "a\r\nb");
    }

    #[test]
    fn sorts_lines() {
        let text = "b\nA\na\nB";
        assert_eq!(TextTool::SortAscending.apply(text), "A\nB\na\nb");
        assert_eq!(TextTool::SortAscendingIgnoreCase.apply(text), "A\na\nb\nB");
        assert_eq!(TextTool::SortDescending.apply(text), "b\na\nB\nA");
        assert_eq!(TextTool::SortDescendingIgnoreCase.apply(text), "B\nb\na\nA");
    }
}
