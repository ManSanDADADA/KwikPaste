//! 编辑窗里作用于整段文本的快捷操作。

use super::merge_lines::merge_wrapped_lines;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTool {
    /// 去掉首尾空白和空行。
    Trim,
    /// 删掉所有空白行。
    RemoveBlankLines,
    /// 合并段落内的换行，空行分隔的段落保留。
    MergeLines,
}

impl TextTool {
    pub fn apply(self, text: &str) -> String {
        match self {
            Self::Trim => text.trim().to_owned(),
            Self::RemoveBlankLines => text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            Self::MergeLines => merge_wrapped_lines(text),
        }
    }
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
            "  first\nline\nsecond"
        );
        assert_eq!(
            TextTool::MergeLines.apply("first\nline\n\nsecond"),
            "first line\n\nsecond"
        );
    }
}
