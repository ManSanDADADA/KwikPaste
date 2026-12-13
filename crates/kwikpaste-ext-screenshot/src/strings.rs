//! 扩展自己的文案表：随扩展编译进去，语言由主程序的 `Context.locale` 决定。

use gpui::App;

use crate::host;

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
    /// 底部提示条：每项是（按键，说明），按键用正文色。
    pub hints: [(&'static str, &'static str); 4],
    /// 放大镜下的按键提示。
    pub copy_color: &'static str,
    pub needs_ocr: &'static str,
    pub needs_translate: &'static str,
    pub offline: &'static str,
    /// 选区没能裁出图片（工具条操作失败，留在覆盖层上）。
    pub capture_failed: &'static str,
}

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
    hints: [
        ("", "拖动框选"),
        ("", "单击选中窗口"),
        ("方向键", "微调"),
        ("右键 / Esc", "退出"),
    ],
    copy_color: "C 复制色值",
    needs_ocr: "需要「图片文字识别」扩展",
    needs_translate: "需要「翻译」扩展，可在偏好设置 → 扩展里安装",
    offline: "离线模式下不能翻译",
    capture_failed: "没能截取选区",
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
    hints: [
        ("", "Drag to select"),
        ("", "Click a window"),
        ("Arrow keys", "nudge"),
        ("Right-click / Esc", "exit"),
    ],
    copy_color: "C copies the color",
    needs_ocr: "Requires the Image Text Recognition extension",
    needs_translate: "Requires the Translate extension (Preferences → Extensions)",
    offline: "Translation is unavailable in offline mode",
    capture_failed: "Could not capture the selection",
};

/// 当前语言的文案；`en` 开头用英文，其余用简体中文（主程序的默认语言）。
pub fn strings(cx: &App) -> &'static Strings {
    if host::context(cx).locale.starts_with("en") {
        &EN_US
    } else {
        &ZH_CN
    }
}
