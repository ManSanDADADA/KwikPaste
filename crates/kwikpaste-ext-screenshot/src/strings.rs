//! 扩展自己的文案表：随扩展编译进去，语言由主程序的 `Context.locale` 决定。

use gpui::App;

use crate::host;

/// 底部提示条的一项：（按键，说明），按键用正文色。
pub type Hint = (&'static str, &'static str);

pub struct Strings {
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
    /// 没能画出带标注的截图或译图（导出失败，留在覆盖层上）。
    pub export_failed: &'static str,
    /// 状态条。
    pub recognizing: &'static str,
    pub recognized: fn(lines: usize, engine: &str, ms: u128) -> String,
    pub no_text: &'static str,
    pub translating: &'static str,
    pub progress: fn(usize, usize) -> String,
    pub translated: fn(paragraphs: usize, retained: usize, provider: &str, ms: u128) -> String,
    pub retry: &'static str,
    /// 悬停一段时的原文卡片。
    pub original: &'static str,
    pub translation: &'static str,
    pub unchanged: &'static str,
    pub misaligned: &'static str,
    pub overflow: &'static str,
    pub copy_original: &'static str,
    pub copy_paragraph: &'static str,
    /// 截图视图的工具条：标注工具。
    pub tool_select: &'static str,
    pub annotate: &'static str,
    pub more: &'static str,
    pub style: &'static str,
    pub pin_short: &'static str,
    pub select_short: &'static str,
    pub shape_short: &'static str,
    pub line_short: &'static str,
    pub tool_shape: &'static str,
    pub tool_line: &'static str,
    pub tool_pen: &'static str,
    pub tool_highlighter: &'static str,
    pub tool_text: &'static str,
    pub tool_number: &'static str,
    pub tool_filter: &'static str,
    pub tool_eraser: &'static str,
    /// 样式条：变体和三档（粗细、字号、大小、强度共用）。
    pub rect: &'static str,
    pub ellipse: &'static str,
    pub stroke: &'static str,
    pub fill: &'static str,
    pub arrow: &'static str,
    pub line: &'static str,
    pub mosaic: &'static str,
    pub blur: &'static str,
    pub small: &'static str,
    pub medium: &'static str,
    pub large: &'static str,
    /// 截图视图的动作。`back` 是文字、译文视图里「‹ 截图」的文字。
    pub copy: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub long_shot: &'static str,
    pub recognize: &'static str,
    pub translate: &'static str,
    pub back: &'static str,
    /// 截图视图选区定下后的提示条。
    pub shot_hints: &'static [Hint],
    /// 有标注时「长截图」不可用的原因。
    pub long_shot_disabled: &'static str,
    /// 文字工具拿不到键盘时的状态。
    pub cannot_type: &'static str,
    /// 长截图的控制窗口和状态。
    pub auto_scroll: &'static str,
    pub stop: &'static str,
    pub scroll_status: fn(frames: usize) -> String,
    pub scroll_too_fast: &'static str,
    pub scroll_full: &'static str,
    /// 识别引擎（扩展 id）和翻译服务的显示名。
    engines: [(&'static str, &'static str); 4],
    providers: [(&'static str, &'static str); 6],
}

/// 快捷键的显示写法，工具条悬停提示和提示条用。
#[cfg(target_os = "macos")]
mod shortcut {
    pub const SELECT_ALL: &str = "⌘A";
    pub const COPY: &str = "⌘C";
    pub const SAVE: &str = "⌘S";
    pub const PIN: &str = "⌘F";
    pub const RECOGNIZE: &str = "⌘D";
    pub const TRANSLATE: &str = "⌘T";
    pub const UNDO: &str = "⌘Z";
    pub const REDO: &str = "⇧⌘Z";
}
#[cfg(not(target_os = "macos"))]
mod shortcut {
    pub const SELECT_ALL: &str = "Ctrl+A";
    pub const COPY: &str = "Ctrl+C";
    pub const SAVE: &str = "Ctrl+S";
    pub const PIN: &str = "Ctrl+F";
    pub const RECOGNIZE: &str = "Ctrl+D";
    pub const TRANSLATE: &str = "Ctrl+T";
    pub const UNDO: &str = "Ctrl+Z";
    pub const REDO: &str = "Ctrl+Y";
}
pub use shortcut::*;

static ZH_CN: Strings = Strings {
    pin: "贴到屏幕",
    save: "保存",
    close: "取消",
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
    needs_ocr: if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "请在「扩展 → 截图」中选择 PP-OCR 模型"
    } else {
        "需要「图片文字识别」扩展，可在偏好设置 → 扩展里安装"
    },
    needs_translate: "需要「翻译」扩展，可在偏好设置 → 扩展里安装",
    offline: "离线模式下不能翻译",
    capture_failed: "没能截取选区",
    export_failed: "没能生成图片",
    recognizing: "识别中…",
    recognized: |lines, engine, ms| format!("识别到 {lines} 行 · {engine} · {ms} ms"),
    no_text: "没有识别到文字",
    translating: "翻译中…",
    progress: |completed, total| format!("翻译中 · {completed}/{total} 段"),
    translated: |paragraphs, retained, provider, ms| {
        let original = if retained == 0 {
            String::new()
        } else {
            format!("，保留原文 {retained} 段")
        };
        format!("已翻译 {paragraphs} 段{original} · {provider} · {ms} ms")
    },
    retry: "重试",
    original: "原文",
    translation: "译文",
    unchanged: "已保留原图",
    misaligned: "译文与原文段数不符，请重试",
    overflow: "部分译文空间不足，悬停查看全文",
    copy_original: "复制原文",
    copy_paragraph: "复制本段译文",
    tool_select: "选择 / 移动选区",
    annotate: "标注",
    more: "更多",
    style: "标注样式",
    pin_short: "贴图",
    select_short: "选择",
    shape_short: "形状",
    line_short: "箭头",
    tool_shape: "矩形 / 椭圆",
    tool_line: "箭头 / 直线",
    tool_pen: "画笔",
    tool_highlighter: "荧光笔",
    tool_text: "文字",
    tool_number: "序号",
    tool_filter: "马赛克 / 模糊",
    tool_eraser: "橡皮擦",
    rect: "矩形",
    ellipse: "椭圆",
    stroke: "描边",
    fill: "填充",
    arrow: "箭头",
    line: "直线",
    mosaic: "马赛克",
    blur: "模糊",
    small: "小",
    medium: "中",
    large: "大",
    copy: "复制",
    undo: "撤销",
    redo: "重做",
    long_shot: "长截图",
    recognize: "识字",
    translate: "翻译",
    back: "截图",
    shot_hints: &[
        ("Enter / 双击选区", "复制并关闭"),
        (SAVE, "保存"),
        ("1–8", "标注工具"),
        ("Esc", "退出"),
    ],
    long_shot_disabled: "长截图不带标注",
    cannot_type: "现在不能输入文字",
    auto_scroll: "自动滚动",
    stop: "停止",
    scroll_status: |frames| format!("长截图 · 已拼接 {frames} 帧"),
    scroll_too_fast: "滚动太快，往回滚一点",
    scroll_full: "已到长度上限",
    engines: [
        ("ocr-tiny", "PP-OCRv6 轻量"),
        ("ocr-small", "PP-OCRv6 标准"),
        ("ocr-medium", "PP-OCRv6 高精度"),
        ("ocr", "系统识别"),
    ],
    providers: [
        ("google", "谷歌翻译"),
        ("microsoft", "微软翻译"),
        ("transmart", "腾讯交互翻译"),
        ("volc", "火山翻译"),
        (kwikpaste_ext_protocol::MIXED_PROVIDERS, "多个翻译服务"),
        (kwikpaste_ext_protocol::LOCAL_TERMS, "本地术语与缓存"),
    ],
};

static EN_US: Strings = Strings {
    pin: "Pin to screen",
    save: "Save",
    close: "Cancel",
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
    needs_ocr: if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "Choose a PP-OCR model in Extensions → Screenshot"
    } else {
        "Requires the Text recognition extension (Preferences → Extensions)"
    },
    needs_translate: "Requires the Translate extension (Preferences → Extensions)",
    offline: "Translation is unavailable in offline mode",
    capture_failed: "Could not capture the selection",
    export_failed: "Could not render the image",
    recognizing: "Recognizing…",
    recognized: |lines, engine, ms| {
        let noun = if lines == 1 { "line" } else { "lines" };
        format!("{lines} {noun} recognized · {engine} · {ms} ms")
    },
    no_text: "No text was recognized",
    translating: "Translating…",
    progress: |completed, total| format!("Translating · {completed}/{total} paragraphs"),
    translated: |paragraphs, retained, provider, ms| {
        let noun = if paragraphs == 1 {
            "paragraph"
        } else {
            "paragraphs"
        };
        let original = if retained == 0 {
            String::new()
        } else {
            format!(", {retained} unchanged")
        };
        format!("{paragraphs} {noun} translated{original} · {provider} · {ms} ms")
    },
    retry: "Retry",
    original: "Original",
    translation: "Translation",
    unchanged: "Original text retained",
    misaligned: "Paragraphs did not match. Try again.",
    overflow: "Some translations did not fit. Hover to read them.",
    copy_original: "Copy original",
    copy_paragraph: "Copy translation",
    tool_select: "Select / move capture area",
    annotate: "Annotate",
    more: "More",
    style: "Annotation style",
    pin_short: "Pin",
    select_short: "Select",
    shape_short: "Shape",
    line_short: "Arrow",
    tool_shape: "Rectangle / ellipse",
    tool_line: "Arrow / line",
    tool_pen: "Pen",
    tool_highlighter: "Highlighter",
    tool_text: "Text",
    tool_number: "Number",
    tool_filter: "Mosaic / blur",
    tool_eraser: "Eraser",
    rect: "Rectangle",
    ellipse: "Ellipse",
    stroke: "Outline",
    fill: "Fill",
    arrow: "Arrow",
    line: "Line",
    mosaic: "Mosaic",
    blur: "Blur",
    small: "Small",
    medium: "Medium",
    large: "Large",
    copy: "Copy",
    undo: "Undo",
    redo: "Redo",
    long_shot: "Scrolling capture",
    recognize: "Recognize text",
    translate: "Translate",
    back: "Screenshot",
    shot_hints: &[
        ("Enter / double-click", "copy and close"),
        (SAVE, "save"),
        ("1–8", "annotation tools"),
        ("Esc", "exit"),
    ],
    long_shot_disabled: "Scrolling capture can't keep annotations",
    cannot_type: "Can't type text right now",
    auto_scroll: "Auto-scroll",
    stop: "Stop",
    scroll_status: |frames| {
        let noun = if frames == 1 { "frame" } else { "frames" };
        format!("Scrolling capture · {frames} {noun} stitched")
    },
    scroll_too_fast: "Scrolled too fast, scroll back a little",
    scroll_full: "Reached the length limit",
    engines: [
        ("ocr-tiny", "PP-OCRv6 Tiny"),
        ("ocr-small", "PP-OCRv6 Small"),
        ("ocr-medium", "PP-OCRv6 Medium"),
        ("ocr", "System"),
    ],
    providers: [
        ("google", "Google Translate"),
        ("microsoft", "Microsoft Translator"),
        ("transmart", "Tencent TranSmart"),
        ("volc", "Volcano Translate"),
        (kwikpaste_ext_protocol::MIXED_PROVIDERS, "Multiple services"),
        (kwikpaste_ext_protocol::LOCAL_TERMS, "Local terms and cache"),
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
