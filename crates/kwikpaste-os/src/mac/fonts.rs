//! 本机装的字体，偏好设置里选界面字体用。

use std::ptr;

use objc2_core_foundation::CFString;
use objc2_core_text::CTFont;

/// 这个字体家族带不带简体中文。看“这”：日文、韩文和只有繁体的字体大多没有它。
pub fn has_chinese(family: &str) -> bool {
    // SAFETY: 变换矩阵允许为空。
    let font = unsafe { CTFont::with_name(&CFString::from_str(family), 12.0, ptr::null()) };
    let characters = unsafe { font.character_set() };
    characters.is_long_character_member(u32::from('这'))
}
