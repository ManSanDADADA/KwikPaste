//! 图片记录附带的源应用私有剪贴板格式。
//!
//! WPS 等应用多选几张图复制时，剪贴板上的位图只是整个选区合成的一张图，各张图的数据只在它自己的
//! 私有格式里。收录图片时把这些格式原样存到图片旁的旁挂文件，粘回时与 PNG、位图放在同一次写入里，
//! 源应用就能还原出原来的几张图。只在本机粘回时用：同步和备份都不带。
//!
//! 旁挂文件是 JSON：`{"version":1,"formats":[{"name":"…","data":"<base64>"}]}`，`data` 是格式的原始字节。

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// 旁挂文件的版本号；读到别的版本当作没有附带格式。
const SIDECAR_VERSION: u32 = 1;

/// 不随图保存的注册格式：OLE 的标记（原样放回会让 OLE 以为还有一个数据对象）、
/// 与 PNG 重复的合成图（写回时自己会放 PNG 和位图）、HTML / RTF 这类通用文本格式，
/// 以及 OLE 的嵌入 / 链接对象（整份源文档或指向它的链接，源应用粘回用不上）。
/// RTF 和嵌入对象里的图是整份再存一遍，留着会让大图的旁挂文件超出图片大小上限。
const SKIPPED: [&str; 17] = [
    "DataObject",
    "Ole Private Data",
    "PNG",
    "GIF",
    "JPG",
    "image/bmp",
    "CF_METAFILEPICT",
    "CF_ENHMETAFILE",
    "HTML Format",
    "Rich Text Format",
    "text/rtf",
    "text/richtext",
    "Embed Source",
    "Object Descriptor",
    "OwnerLink",
    "Link Source",
    "Link Source Descriptor",
];

/// macOS 上不保存的类型，按前缀认：系统的标准类型和它们的旧名字（写回时自己会放 PNG）、与原名重复的
/// 动态类型、nspasteboard.org 的标记。
#[cfg(any(target_os = "macos", test))]
const MAC_SKIPPED_PREFIXES: [&str; 8] = [
    "public.",
    "com.apple.",
    "dyn.",
    "org.nspasteboard.",
    "Apple ",
    "NeXT ",
    "NS",
    "CorePasteboardFlavorType ",
];

/// macOS 上不保存的其余类型：通用的图片和 PDF，以及 Office 的 OLE 标记，理由同 [`SKIPPED`]。
#[cfg(any(target_os = "macos", test))]
const MAC_SKIPPED: [&str; 10] = [
    "com.adobe.pdf",
    "com.compuserve.gif",
    "com.microsoft.bmp",
    "com.microsoft.DataObject",
    "com.microsoft.Ole-Private-Data",
    "com.microsoft.Embed-Source",
    "com.microsoft.Object-Descriptor",
    "com.microsoft.OwnerLink",
    "com.microsoft.Link-Source",
    "com.microsoft.Link-Source-Descriptor",
];

/// 源应用放上剪贴板的一种格式：名字与原始字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateFormat {
    pub name: String,
    pub data: Vec<u8>,
}

/// 收录图片时要不要保存这种注册格式。
pub(crate) fn is_kept(name: &str) -> bool {
    !SKIPPED.contains(&name)
}

/// 收录图片时要不要保存这种 macOS 粘贴板类型。
#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_kept_on_mac(name: &str) -> bool {
    !MAC_SKIPPED.contains(&name)
        && !MAC_SKIPPED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// 合计不超过 `budget` 字节时全部收下，超了一个不要（只存图）。迭代器是惰性的：一超就停，后面的不再读。
pub(crate) fn within_budget(
    formats: impl IntoIterator<Item = PrivateFormat>,
    budget: Option<u64>,
) -> Vec<PrivateFormat> {
    let mut kept = Vec::new();
    let mut total = 0u64;
    for format in formats {
        total += format.data.len() as u64;
        if budget.is_some_and(|budget| total > budget) {
            return Vec::new();
        }
        kept.push(format);
    }
    kept
}

#[derive(Serialize, Deserialize)]
struct Sidecar {
    version: u32,
    formats: Vec<StoredFormat>,
}

#[derive(Serialize, Deserialize)]
struct StoredFormat {
    name: String,
    data: String,
}

pub(crate) fn encode(formats: &[PrivateFormat]) -> Vec<u8> {
    let sidecar = Sidecar {
        version: SIDECAR_VERSION,
        formats: formats
            .iter()
            .map(|format| StoredFormat {
                name: format.name.clone(),
                data: STANDARD.encode(&format.data),
            })
            .collect(),
    };
    serde_json::to_vec(&sidecar).unwrap_or_default()
}

/// 解析旁挂文件；内容损坏或版本不认识时返回 `None`。
pub(crate) fn decode(bytes: &[u8]) -> Option<Vec<PrivateFormat>> {
    let sidecar: Sidecar = serde_json::from_slice(bytes).ok()?;
    if sidecar.version != SIDECAR_VERSION {
        return None;
    }
    sidecar
        .formats
        .into_iter()
        .map(|format| {
            let data = STANDARD.decode(format.data).ok()?;
            (!format.name.is_empty()).then_some(PrivateFormat {
                name: format.name,
                data,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_standard_types_are_not_private_formats() {
        let types = [
            "public.png",
            "Apple PNG pasteboard type",
            "public.tiff",
            "NeXT TIFF v4.0 pasteboard type",
            "NSStringPboardType",
            "dyn.ah62d4rv4gu8y6y4grf0gn5xbrzw1gydcr7u1e3cytf2gn",
            "com.microsoft.DataObject",
            "com.microsoft.Art--GVML-ClipFormat",
            "Kingsoft Image Data",
        ];

        let kept: Vec<_> = types
            .into_iter()
            .filter(|name| is_kept_on_mac(name))
            .collect();

        assert_eq!(
            kept,
            ["com.microsoft.Art--GVML-ClipFormat", "Kingsoft Image Data"]
        );
    }

    /// WPS 文字里同时选中两张浮动图片复制时剪贴板上的注册格式（WPS 12.1 实测）。
    #[test]
    fn keeps_only_the_source_apps_own_formats() {
        let wps = [
            "DataObject",
            "Kingsoft Data Descriptor",
            "Et Embeded Pic Format",
            "Art::GVML ClipFormat",
            "Kingsoft WPS 9.0 Format",
            "Kingsoft Image Data",
            "Kingsoft Shapes Tag",
            "CF_METAFILEPICT",
            "CF_ENHMETAFILE",
            "WPS Drawing Shape Format",
            "image/bmp",
            "GIF",
            "JPG",
            "PNG",
            "Ole Private Data",
        ];

        let kept: Vec<_> = wps.into_iter().filter(|name| is_kept(name)).collect();

        assert_eq!(
            kept,
            [
                "Kingsoft Data Descriptor",
                "Et Embeded Pic Format",
                "Art::GVML ClipFormat",
                "Kingsoft WPS 9.0 Format",
                "Kingsoft Image Data",
                "Kingsoft Shapes Tag",
                "WPS Drawing Shape Format",
            ]
        );
    }

    /// WPS 文字里按文字范围复制两张嵌入图时的注册格式（WPS 12.1 实测）：只留 WPS 自己的四种。
    #[test]
    fn skips_rtf_copies_and_ole_objects() {
        let wps = [
            "DataObject",
            "Kingsoft Data Descriptor",
            "Kingsoft WPS 9.0 Format",
            "Embed Source",
            "OwnerLink",
            "Object Descriptor",
            "Kingsoft Image Data",
            "Rich Text Format",
            "text/rtf",
            "text/richtext",
            "Kingsoft Shapes Tag",
            "CF_METAFILEPICT",
            "CF_ENHMETAFILE",
            "HTML Format",
            "Link Source",
            "Link Source Descriptor",
            "Ole Private Data",
        ];

        let kept: Vec<_> = wps.into_iter().filter(|name| is_kept(name)).collect();

        assert_eq!(
            kept,
            [
                "Kingsoft Data Descriptor",
                "Kingsoft WPS 9.0 Format",
                "Kingsoft Image Data",
                "Kingsoft Shapes Tag",
            ]
        );
    }
}
