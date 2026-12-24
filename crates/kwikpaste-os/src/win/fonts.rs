//! 本机装的字体，偏好设置里选界面字体用。

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWriteCreateFactory, IDWriteFactory3, IDWriteFontFamily1,
    IDWriteLocalizedStrings,
};
use windows::core::{BOOL, Error, HSTRING, Result};

/// 一个字体家族。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFamily {
    /// 英文名，不随语言变，存进设置。
    pub name: String,
    /// 指定语言下的名字（中文是“楷体”），显示用。
    pub label: String,
    /// 带简体中文。看“这”：日文、韩文和只有繁体的字体大多没有它。
    pub chinese: bool,
}

/// 能拿来显示文字的字体家族，跳过符号字体（Wingdings 等）；`locale` 是显示名用的语言（`zh-CN`）。
/// 每次都重新读系统列表，刚装的字体也在内。
pub fn families(locale: &str) -> Result<Vec<FontFamily>> {
    let locale = HSTRING::from(locale);
    let mut collection = None;
    let collection = unsafe {
        let factory: IDWriteFactory3 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        factory.GetSystemFontCollection(false, &mut collection, true)?;
        collection.ok_or_else(Error::empty)?
    };

    let count = unsafe { collection.GetFontFamilyCount() };
    Ok((0..count)
        .filter_map(|index| {
            // 个别坏掉的字体文件读不出来，跳过它，不影响其余的。
            let family = unsafe { collection.GetFontFamily(index) }.ok()?;
            describe(&family, &locale).ok().flatten()
        })
        .collect())
}

fn describe(family: &IDWriteFontFamily1, locale: &HSTRING) -> Result<Option<FontFamily>> {
    unsafe {
        let font = family.GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        )?;
        if font.IsSymbolFont().as_bool() || !font.HasCharacter(u32::from('a'))?.as_bool() {
            return Ok(None);
        }

        let names = family.GetFamilyNames()?;
        let name = match localized(&names, &HSTRING::from("en-us"))? {
            Some(name) => name,
            None => string_at(&names, 0)?,
        };
        let label = localized(&names, locale)?.unwrap_or_else(|| name.clone());
        let chinese = font.HasCharacter(u32::from('这'))?.as_bool();
        Ok(Some(FontFamily {
            name,
            label,
            chinese,
        }))
    }
}

fn localized(names: &IDWriteLocalizedStrings, locale: &HSTRING) -> Result<Option<String>> {
    let mut index = 0;
    let mut exists = BOOL::default();
    unsafe { names.FindLocaleName(locale, &mut index, &mut exists)? };
    if !exists.as_bool() {
        return Ok(None);
    }

    string_at(names, index).map(Some)
}

fn string_at(names: &IDWriteLocalizedStrings, index: u32) -> Result<String> {
    let length = unsafe { names.GetStringLength(index)? } as usize;
    // 结尾的 NUL 也要留位置。
    let mut buffer = vec![0; length + 1];
    unsafe { names.GetString(index, &mut buffer)? };
    buffer.truncate(length);
    Ok(String::from_utf16_lossy(&buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_text_fonts_and_skips_symbol_fonts() {
        let families = families("zh-CN").unwrap();
        let has = |name: &str| families.iter().any(|family| family.name == name);
        assert!(has("Segoe UI"));
        assert!(!has("Wingdings"));
        assert!(!has("Marlett"));
    }

    #[test]
    fn marks_the_fonts_that_have_chinese() {
        let families = families("zh-CN").unwrap();
        let chinese = |name: &str| {
            let family = families.iter().find(|family| family.name == name);
            family.map(|family| family.chinese)
        };
        assert_eq!(chinese("Microsoft YaHei"), Some(true));
        assert_eq!(chinese("Segoe UI"), Some(false));
    }

    #[test]
    fn labels_follow_the_requested_language() {
        let label = |locale: &str| {
            families(locale)
                .unwrap()
                .into_iter()
                .find(|family| family.name == "Microsoft YaHei")
                .map(|family| family.label)
        };
        assert_eq!(label("zh-CN").as_deref(), Some("微软雅黑"));
        assert_eq!(label("en-US").as_deref(), Some("Microsoft YaHei"));
    }
}
