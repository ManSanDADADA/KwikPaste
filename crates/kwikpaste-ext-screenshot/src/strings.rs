//! 扩展自己的文案表：随扩展编译进去，语言由主程序的 `Context.locale` 决定。

use gpui::App;

use crate::host;

/// 底部提示条的一项：（按键，说明），按键用正文色。
pub type Hint = (&'static str, &'static str);

pub struct Strings {
    /// 工具条三段：原图 / 文字 / 译文。
    pub mode_image: &'static str,
    pub mode_text: &'static str,
    pub mode_translate: &'static str,
    pub copy_image: &'static str,
    pub pin: &'static str,
    pub save: &'static str,
    pub close: &'static str,
    pub copy_all_text: &'static str,
    pub copy_translation: &'static str,
    pub copy_translated_image: &'static str,
    /// 底部提示条：框选时、文字模式、译文模式。
    pub hints: &'static [Hint],
    pub text_hints: &'static [Hint],
    pub translate_hints: &'static [Hint],
    /// 放大镜下的按键提示。
    pub copy_color: &'static str,
    pub needs_ocr: &'static str,
    pub needs_translate: &'static str,
    pub offline: &'static str,
    /// 选区没能裁出图片（工具条操作失败，留在覆盖层上）。
    pub capture_failed: &'static str,
    /// 没能画出译图（复制译图、贴到屏幕失败，留在覆盖层上）。
    pub export_failed: &'static str,
    /// 状态条。
    pub recognizing: &'static str,
    pub recognized: fn(lines: usize, engine: &str, ms: u128) -> String,
    pub no_text: &'static str,
    pub translating: &'static str,
    pub translated: fn(paragraphs: usize, provider: &str, ms: u128) -> String,
    pub retry: &'static str,
    /// 悬停一段时的原文卡片。
    pub original: &'static str,
    pub copy_original: &'static str,
    pub copy_paragraph: &'static str,
    /// 识别引擎（扩展 id）和翻译服务的显示名。
    engines: [(&'static str, &'static str); 4],
    providers: [(&'static str, &'static str); 4],
}

#[cfg(target_os = "macos")]
const SELECT_ALL: &str = "⌘A";
#[cfg(target_os = "macos")]
const COPY: &str = "⌘C";
#[cfg(not(target_os = "macos"))]
const SELECT_ALL: &str = "Ctrl+A";
#[cfg(not(target_os = "macos"))]
const COPY: &str = "Ctrl+C";

static ZH_CN: Strings = Strings {
    mode_image: "原图",
    mode_text: "文字",
    mode_translate: "译文",
    copy_image: "复制图片",
    pin: "贴到屏幕",
    save: "保存",
    close: "关闭",
    copy_all_text: "复制全部文字",
    copy_translation: "复制译文",
    copy_translated_image: "复制译图",
    hints: &[
        ("", "拖动框选"),
        ("", "单击选中窗口"),
        ("方向键", "微调"),
        ("右键 / Esc", "退出"),
    ],
    text_hints: &[
        ("", "拖动选择文字"),
        ("", "双击选一行"),
        (SELECT_ALL, "全选"),
        (COPY, "复制所选"),
    ],
    translate_hints: &[
        ("", "悬停一段看原文"),
        ("Shift", "按住看原图"),
        (COPY, "复制译文"),
    ],
    copy_color: "C 复制色值",
    needs_ocr: "需要「图片文字识别」扩展",
    needs_translate: "需要「翻译」扩展，可在偏好设置 → 扩展里安装",
    offline: "离线模式下不能翻译",
    capture_failed: "没能截取选区",
    export_failed: "没能生成译图",
    recognizing: "识别中…",
    recognized: |lines, engine, ms| format!("识别到 {lines} 行 · {engine} · {ms} ms"),
    no_text: "没有识别到文字",
    translating: "翻译中…",
    translated: |paragraphs, provider, ms| format!("已翻译 {paragraphs} 段 · {provider} · {ms} ms"),
    retry: "重试",
    original: "原文",
    copy_original: "复制原文",
    copy_paragraph: "复制本段译文",
    engines: [
        ("ocr", "系统识别"),
        ("ocr-tiny", "PP-OCRv6 轻量"),
        ("ocr-small", "PP-OCRv6 标准"),
        ("ocr-medium", "PP-OCRv6 高精度"),
    ],
    providers: [
        ("google", "谷歌翻译"),
        ("microsoft", "微软翻译"),
        ("transmart", "腾讯交互翻译"),
        ("volc", "火山翻译"),
    ],
};

static EN_US: Strings = Strings {
    mode_image: "Image",
    mode_text: "Text",
    mode_translate: "Translation",
    copy_image: "Copy image",
    pin: "Pin to screen",
    save: "Save",
    close: "Close",
    copy_all_text: "Copy all text",
    copy_translation: "Copy translation",
    copy_translated_image: "Copy translated image",
    hints: &[
        ("", "Drag to select"),
        ("", "Click a window"),
        ("Arrow keys", "nudge"),
        ("Right-click / Esc", "exit"),
    ],
    text_hints: &[
        ("", "Drag to select text"),
        ("", "Double-click a line"),
        (SELECT_ALL, "select all"),
        (COPY, "copy selection"),
    ],
    translate_hints: &[
        ("", "Hover a paragraph for the original"),
        ("Hold Shift", "to see the image"),
        (COPY, "copy translation"),
    ],
    copy_color: "C copies the color",
    needs_ocr: "Requires the Image Text Recognition extension",
    needs_translate: "Requires the Translate extension (Preferences → Extensions)",
    offline: "Translation is unavailable in offline mode",
    capture_failed: "Could not capture the selection",
    export_failed: "Could not render the translated image",
    recognizing: "Recognizing…",
    recognized: |lines, engine, ms| {
        let noun = if lines == 1 { "line" } else { "lines" };
        format!("{lines} {noun} recognized · {engine} · {ms} ms")
    },
    no_text: "No text was recognized",
    translating: "Translating…",
    translated: |paragraphs, provider, ms| {
        let noun = if paragraphs == 1 {
            "paragraph"
        } else {
            "paragraphs"
        };
        format!("{paragraphs} {noun} translated · {provider} · {ms} ms")
    },
    retry: "Retry",
    original: "Original",
    copy_original: "Copy original",
    copy_paragraph: "Copy translation",
    engines: [
        ("ocr", "System OCR"),
        ("ocr-tiny", "PP-OCRv6 Tiny"),
        ("ocr-small", "PP-OCRv6 Small"),
        ("ocr-medium", "PP-OCRv6 Medium"),
    ],
    providers: [
        ("google", "Google Translate"),
        ("microsoft", "Microsoft Translator"),
        ("transmart", "Tencent TranSmart"),
        ("volc", "Volcano Translate"),
    ],
};

impl Strings {
    /// 识别引擎的显示名；不认识的 id 原样显示。
    pub fn engine<'a>(&self, id: &'a str) -> &'a str {
        lookup(&self.engines, id)
    }

    /// 翻译服务的显示名；AI 接口的 `provider` 是模型名，原样显示。
    pub fn provider<'a>(&self, id: &'a str) -> &'a str {
        lookup(&self.providers, id)
    }
}

fn lookup<'a>(table: &[(&'static str, &'static str)], id: &'a str) -> &'a str {
    table
        .iter()
        .find(|(key, _)| *key == id)
        .map_or(id, |(_, name)| name)
}

/// 翻译扩展的 11 种目标语言（BCP 47）和名称，名称在两种界面语言下相同。
pub const LANGUAGES: [(&str, &str); 11] = [
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁體中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("ru", "Русский"),
    ("pt", "Português"),
    ("it", "Italiano"),
];

/// 语言名称；不在列表里的代码原样显示。
pub fn language_name(code: &str) -> &str {
    lookup(&LANGUAGES, code)
}

/// 当前语言的文案；`en` 开头用英文，其余用简体中文（主程序的默认语言）。
pub fn strings(cx: &App) -> &'static Strings {
    if host::context(cx).locale.starts_with("en") {
        &EN_US
    } else {
        &ZH_CN
    }
}
