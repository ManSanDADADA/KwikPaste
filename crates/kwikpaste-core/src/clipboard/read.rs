//! 剪贴板读取：经 [`ClipboardBackend`] 读取，产出带类型标记的 [`ClipboardPayload`]。
//!
//! 平台读取由后端负责（正式运行是 clipboard-rs 封装的 macOS `NSPasteboard` / Windows 剪贴板），
//! 这里只负责按用户设置的优先级归类，并过滤掉空内容。
//!
//! 图片读取走「PNG 直通优先」：源本身是 PNG 时直取原始字节、从头部解析尺寸（零解码/编码）；
//! 仅当源是 TIFF/DIB 等非 PNG 时才回退到库的解码 + 重编码 PNG。

use std::path::{Path, PathBuf};

use super::backend::{ClipboardBackend, ClipboardFormat, SystemClipboard};
use super::formats::PrivateFormat;
use super::payload::{ClipboardPayload, ImagePayload, TextPayload};
use crate::error::Result;
use crate::presenter::is_image_path;
use crate::settings::{Capture, CaptureKind};

/// 持有一个剪贴板后端的读取器。轻量，可按需创建；监听线程会持有一个长生命周期实例复用。
pub struct ClipboardReader<B = SystemClipboard> {
    backend: B,
}

impl ClipboardReader<SystemClipboard> {
    /// 读取本机系统剪贴板。`!Send`，在读取所在的线程上创建。
    pub fn new() -> Result<Self> {
        Ok(Self::with_backend(SystemClipboard::new()?))
    }
}

impl<B: ClipboardBackend> ClipboardReader<B> {
    pub fn with_backend(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// 读取当前剪贴板，按用户配置的内容类型顺序归类为单一载荷。
    ///
    /// 默认顺序下，表格选区附送的位图排在单元格数据之后；手动调整的格式顺序优先。
    /// 源应用声明不要记录的内容（见 [`ClipboardBackend::is_excluded`]）按设置跳过，返回 `None`。
    pub fn read_with_capture(&self, capture: &Capture) -> Result<Option<ClipboardPayload>> {
        if capture.skip_marked && self.backend.is_excluded()? {
            return Ok(None);
        }

        let mut text_payload: Option<Option<TextPayload>> = None;
        // 文件读取失败不能丢掉同一次复制里的图片和文本：先记下，其余类型都没有载荷时再报出，交外层重试。
        let mut files_error = None;

        let order = capture.ordered_kinds();
        for &kind in &order {
            if !capture.is_enabled(kind) {
                continue;
            }

            match kind {
                CaptureKind::Files => match self.read_files() {
                    Ok(Some(files)) => {
                        if let Some(image) = self.app_cache_image(capture, &files) {
                            return Ok(Some(ClipboardPayload::Image(image)));
                        }
                        return Ok(Some(ClipboardPayload::Files(files)));
                    }
                    Ok(None) => {}
                    Err(err) => files_error = Some(err),
                },
                CaptureKind::Image => {
                    if self.backend.has(ClipboardFormat::Image) {
                        if let Some(cells) = self.spreadsheet_cells(capture, &order) {
                            let text = self.embed_temp_images(cells, capture);
                            return Ok(Some(ClipboardPayload::Text(text)));
                        }
                        if let Some(image) = self.read_image()? {
                            return Ok(Some(ClipboardPayload::Image(image)));
                        }
                    } else if self.backend.has(ClipboardFormat::Rtf) {
                        if text_payload.is_none() {
                            text_payload = Some(self.read_text_payload()?);
                        }
                        if let Some(image) = text_payload
                            .as_ref()
                            .and_then(Option::as_ref)
                            .and_then(rtf_picture_only)
                        {
                            return Ok(Some(ClipboardPayload::Image(image)));
                        }
                    }
                }
                CaptureKind::Html | CaptureKind::Rtf | CaptureKind::Text => {
                    if text_payload.is_none() {
                        text_payload = Some(self.read_text_payload()?);
                    }

                    let Some(text) = text_payload.as_ref().and_then(|payload| payload.as_ref())
                    else {
                        continue;
                    };

                    if text_contains_kind(text, kind) {
                        let text = self.embed_temp_images(text.clone(), capture);
                        return Ok(Some(ClipboardPayload::Text(text)));
                    }
                }
            }
        }

        files_error.map_or(Ok(None), Err)
    }

    /// WPS 表格复制单元格时还会附送选区位图。只在默认顺序下识别，取不到可收录的
    /// 单元格时仍按图片处理，避免影响「复制为图片」、空选区或只开启图片收录的用户。
    fn spreadsheet_cells(&self, capture: &Capture, order: &[CaptureKind]) -> Option<TextPayload> {
        if !(capture.html || capture.rtf || capture.text)
            || !self.backend.has(ClipboardFormat::Text)
            || !self.backend.has(ClipboardFormat::Html)
            || order != CaptureKind::default_order()
        {
            return None;
        }

        let text = self.read_text_payload().ok().flatten()?;
        let enabled = order
            .iter()
            .any(|&kind| capture.is_enabled(kind) && text_contains_kind(&text, kind));
        (enabled && is_spreadsheet(&text)).then_some(text)
    }

    /// 收录成图片时随图保存的源应用私有格式（见 [`super::formats`]），与图片合计计入图片大小上限，
    /// 超了就只存图。图片取自文件时不要：那时剪贴板上的是文件的附带格式。读不出来只记日志。
    /// `sequence` 见 [`ClipboardBackend::get_private_formats`]。
    pub fn read_private_formats(
        &self,
        payload: &ClipboardPayload,
        capture: &Capture,
        sequence: Option<u32>,
    ) -> Vec<PrivateFormat> {
        let ClipboardPayload::Image(image) = payload else {
            return Vec::new();
        };
        if self.backend.has(ClipboardFormat::Files) {
            return Vec::new();
        }
        let budget = capture
            .max_image_bytes()
            .map(|limit| limit.saturating_sub(image.bytes.len() as u64));
        self.backend
            .get_private_formats(budget, sequence)
            .unwrap_or_else(|err| {
                log::warn!("read private clipboard formats failed: {err}");
                Vec::new()
            })
    }

    /// WPS、Word 复制带图的内容时，HTML 里的图是系统临时目录里的文件（`<img src="file:///…">`），
    /// 过后会被清理或换成别的图，同步到别的设备也找不到：收录时内嵌成 data URI。
    /// 内嵌后超过文本上限就保留原 HTML。源应用退出时把同一份 HTML 重新放上剪贴板，
    /// 引用的还是同一批文件，内嵌结果相同，照常去重。
    fn embed_temp_images(&self, mut text: TextPayload, capture: &Capture) -> TextPayload {
        let Some(temp) = self.backend.temp_dir() else {
            return text;
        };
        if let Some(html) = text
            .html
            .as_deref()
            .and_then(|html| embed_temp_images(html, &temp, capture.max_text_bytes()))
        {
            text.html = Some(html);
        }
        text
    }

    /// 读取当前剪贴板而不受采集设置影响，供一次性的全局纯文本粘贴使用。
    /// 文件优先于文本；图片即使和文本一起存在也会被忽略。
    pub fn read_current(&self) -> Result<Option<ClipboardPayload>> {
        if let Some(files) = self.read_files()? {
            return Ok(Some(ClipboardPayload::Files(files)));
        }
        Ok(self.read_text_payload()?.map(ClipboardPayload::Text))
    }

    /// 读取剪贴板文件路径列表；空列表视为无可用文件内容。
    fn read_files(&self) -> Result<Option<Vec<String>>> {
        if !self.backend.has(ClipboardFormat::Files) {
            return Ok(None);
        }

        let files: Vec<String> = self
            .backend
            .get_files()?
            .into_iter()
            .filter(|path| !path.is_empty())
            .collect();
        if files.is_empty() {
            return Ok(None);
        }

        Ok(Some(files))
    }

    /// 复制的「文件」其实是别的应用自己缓存的一张图时，取图片载荷。
    ///
    /// macOS：QQ、微信复制聊天图片，会同时放图片数据和指向沙盒容器里缓存文件的 URL。
    /// 这个文件是对方应用的内部存储：读它会被系统的「其他 App 的数据」权限拦下，对方清缓存后也会消失，
    /// 所以只在剪贴板也带着这张图时按图片收录，且绝不读文件本身。
    /// 有的应用（如 Snow Shot）只放一个指向系统临时目录里图片的文件列表、没有位图，Windows 上微信、QQ 放的是
    /// 它们数据目录里的图：剪贴板没带图时直接读这个文件。
    /// 访达/资源管理器复制文件时放的图片是文件图标，所以只认应用私有目录里的文件。
    fn app_cache_image(&self, capture: &Capture, files: &[String]) -> Option<ImagePayload> {
        let [only] = files else {
            return None;
        };
        if !capture.is_enabled(CaptureKind::Image)
            || !is_app_cache_file(only, self.backend.temp_dir().as_deref())
        {
            return None;
        }

        if self.backend.has(ClipboardFormat::Image) {
            self.read_image().ok().flatten()
        } else if cfg!(windows) || is_temp_image(only, self.backend.temp_dir().as_deref()) {
            read_image_file(Path::new(only), capture.max_image_bytes())
        } else {
            None
        }
    }

    /// 读取剪贴板中的文本族表示，包含纯文本、HTML 和 RTF。
    fn read_text_payload(&self) -> Result<Option<TextPayload>> {
        let has_text = self.backend.has(ClipboardFormat::Text);
        let has_html = self.backend.has(ClipboardFormat::Html);
        let has_rtf = self.backend.has(ClipboardFormat::Rtf);
        if !has_text && !has_html && !has_rtf {
            return Ok(None);
        }

        let text = if has_text {
            self.backend.get_text()?
        } else {
            String::new()
        };
        let html = read_optional(has_html, || self.backend.get_html());
        let rtf = read_optional(has_rtf, || self.backend.get_rich_text());

        if text.is_empty() && html.is_none() && rtf.is_none() {
            return Ok(None);
        }

        Ok(Some(TextPayload { text, html, rtf }))
    }

    /// 读取图片为 PNG 载荷。
    ///
    /// 快路径：剪贴板原生就带 PNG（浏览器复制图片等）时，直接取原始 PNG 字节，
    /// 宽高从 PNG 头（IHDR）解析——全程零图像解码/编码。
    ///
    /// 慢路径回退：源是 TIFF（macOS 截图/多数 App）/ DIB（Windows）等非 PNG 时，
    /// 交给后端解码再编码为 PNG（存储格式恒为 PNG，这次转码无法避免）。
    fn read_image(&self) -> Result<Option<ImagePayload>> {
        // 原始 PNG 在时读失败多半是剪贴板正被占用：报错交给外层重试，不退回位图重新编码。
        // 重新编码出的字节不同，写回守卫和去重都认不出这是同一张图。
        if self.backend.has(ClipboardFormat::Png) {
            let bytes = self.backend.get_png()?;
            if let Some((width, height)) = png_dimensions(&bytes) {
                return Ok(Some(ImagePayload {
                    bytes,
                    width,
                    height,
                }));
            }
            // 拿到了 PNG 格式字节但解析不出尺寸（异常/截断）：落到下方回退，由库重新解码。
        }

        let image = self.backend.get_image_as_png()?;
        if image.width == 0 || image.height == 0 {
            return Ok(None);
        }

        if image.png.is_empty() {
            return Ok(None);
        }

        Ok(Some(ImagePayload {
            bytes: image.png,
            width: image.width,
            height: image.height,
        }))
    }
}

/// 从 PNG 字节解析宽高（不解码像素）。
///
/// PNG 布局固定：8 字节签名 + 4 字节 IHDR 长度 + 4 字节 "IHDR" + 宽(大端 u32) + 高(大端 u32)。
/// 宽高位于偏移 16..24。校验签名与 IHDR 标记，任一不符返回 `None`（交回退路径处理）。
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// `path` 是否是放在 `roots` 某个目录下的图片文件（按扩展名判断）。
fn is_app_cache_image(path: &str, roots: &[PathBuf]) -> bool {
    is_image_path(path) && roots.iter().any(|root| Path::new(path).starts_with(root))
}

/// `path` 是否是别的应用缓存的图片：两端都看系统临时目录，macOS 再看私有存储根目录，Windows 再看微信、
/// QQ 的数据目录。
fn is_app_cache_file(path: &str, temp_dir: Option<&Path>) -> bool {
    is_app_cache_image(path, &app_cache_roots())
        || is_temp_image(path, temp_dir)
        || (cfg!(windows) && is_windows_app_image(path))
}

/// `path` 是否在微信的数据目录（4.x `xwechat_files`、3.9 `WeChat Files`）或 QQ 的数据目录
/// （`Tencent Files\<QQ 号>\nt_qq`）里。这些目录常被用户搬到别的盘，所以按目录名匹配而不是固定根。
pub(crate) fn is_chat_file(path: &str) -> bool {
    Path::new(path).components().any(|part| {
        ["xwechat_files", "WeChat Files", "nt_qq"]
            .iter()
            .any(|dir| part.as_os_str().eq_ignore_ascii_case(dir))
    })
}

/// Windows 上的应用缓存图片：在聊天软件的数据目录（[`is_chat_file`]）下。
/// 官方微信输入法把手机传来的图片放在 `WeType\ClipboardTmp`，收到下一张就删掉上一张。
/// 动图（GIF、APNG，如微信表情）照常按文件收录：转成图片记录只剩第一帧。
fn is_windows_app_image(path: &str) -> bool {
    if !is_image_path(path) {
        return false;
    }
    let in_chat_dir = is_chat_file(path);
    let path = Path::new(path);
    if is_animated(path) {
        return false;
    }
    let in_wetype_tmp = path.parent().is_some_and(|dir| {
        dir.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("ClipboardTmp"))
            && dir
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name.eq_ignore_ascii_case("WeType"))
    });
    in_chat_dir || in_wetype_tmp
}

/// `path` 是系统临时目录（后端给出的规范化路径）里的静态图片。
fn is_temp_image(path: &str, temp_dir: Option<&Path>) -> bool {
    is_image_path(path)
        && !is_animated(Path::new(path))
        && temp_dir.is_some_and(|temp| {
            std::fs::canonicalize(path).is_ok_and(|file| file.starts_with(temp))
        })
}

fn is_animated(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif") || ext.eq_ignore_ascii_case("apng"))
}

/// 读图片文件为 PNG 载荷。超过大小上限、读不到或解不开都返回 `None`，调用方退回按文件收录。
fn read_image_file(path: &Path, max_bytes: Option<u64>) -> Option<ImagePayload> {
    let len = std::fs::metadata(path).ok()?.len();
    if max_bytes.is_some_and(|max| len > max) {
        return None;
    }
    image_payload(std::fs::read(path).ok()?)
}

/// 选区里只有图、没有字时（WPS 文字按文字范围复制嵌入图），剪贴板上既没有位图也没有纯文本，
/// 图只在 RTF 里：取第一张 PNG / JPEG 按图片收录。带字的照常按文本收录。
fn rtf_picture_only(text: &TextPayload) -> Option<ImagePayload> {
    if !text.text.trim().is_empty() {
        return None;
    }
    image_payload(first_rtf_picture(text.rtf.as_deref()?)?)
}

/// RTF 里第一张 PNG / JPEG 图片（`{\pict … \pngblip … <十六进制数据>}`）的原始字节；
/// WMF、EMF 等别的图片格式跳过。
fn first_rtf_picture(rtf: &str) -> Option<Vec<u8>> {
    let bytes = rtf.as_bytes();
    let mut from = 0;
    while let Some(found) = rtf[from..].find(r"\pict") {
        from += found + r"\pict".len();
        if bytes.get(from).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        if let Some(data) = pict_data(&bytes[from..]) {
            return Some(data);
        }
    }
    None
}

/// `bytes` 开头连续满足 `pred` 的字节数。
fn count_while(bytes: &[u8], pred: impl Fn(u8) -> bool) -> usize {
    bytes.iter().take_while(|&&byte| pred(byte)).count()
}

/// 解析 `\pict` 之后到它所在的组结束：本层的控制字给出图片格式，其余字符是十六进制数据，
/// 嵌套的组（`{\*\blipuid …}` 等）整个跳过。是 PNG / JPEG 时返回解出的字节。
fn pict_data(rest: &[u8]) -> Option<Vec<u8>> {
    let mut supported = false;
    let mut hex = Vec::new();
    let mut depth = 0usize;
    let mut i = 0;
    while i < rest.len() {
        match rest[i] {
            b'{' => depth += 1,
            b'}' if depth == 0 => break,
            b'}' => depth -= 1,
            b'\\' => {
                let name =
                    &rest[i + 1..][..count_while(&rest[i + 1..], |c| c.is_ascii_alphabetic())];
                if name.is_empty() {
                    // 控制符号（`\*`、`\'xx`、`\{` 等）：跳过反斜杠和后面那个字符。
                    i += 2;
                    continue;
                }
                if depth == 0 && matches!(name, b"pngblip" | b"jpegblip") {
                    supported = true;
                }
                i += 1 + name.len();
                i += count_while(&rest[i..], |c| c == b'-' || c.is_ascii_digit());
                continue;
            }
            c if depth == 0 && c.is_ascii_hexdigit() => hex.push(c),
            _ => {}
        }
        i += 1;
    }
    if !supported || hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    hex.chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

/// 把 `html` 里指向 `temp` 下图片的 `src="file:…"` 换成 data URI；一张都没换、或结果超过 `max` 时返回 `None`。
fn embed_temp_images(html: &str, temp: &Path, max: Option<u64>) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut copied = 0;
    for (at, _) in lower.match_indices("src=") {
        if at < copied {
            continue;
        }
        let value = at + "src=".len();
        let Some(quote) = html[value..]
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
        else {
            continue;
        };
        let start = value + 1;
        let Some(len) = html[start..].find(quote) else {
            continue;
        };
        let Some(data_uri) = temp_image_data_uri(&html[start..start + len], temp) else {
            continue;
        };
        out.push_str(&html[copied..start]);
        out.push_str(&data_uri);
        copied = start + len;
    }
    if copied == 0 {
        return None;
    }
    out.push_str(&html[copied..]);
    max.is_none_or(|max| out.len() as u64 <= max).then_some(out)
}

/// `file:` 地址指向 `temp` 下一张能认出格式的图片时，返回它的 data URI。
fn temp_image_data_uri(url: &str, temp: &Path) -> Option<String> {
    use base64::Engine as _;

    url.get(..5)?.eq_ignore_ascii_case("file:").then_some(())?;
    // Windows 的盘符路径会整个替换掉前面的 `/`。
    let path = Path::new("/").join(url[5..].trim_start_matches('/'));
    if !path.is_absolute() {
        return None;
    }
    let path = std::fs::canonicalize(path).ok()?;
    if !path.starts_with(temp) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let mime = image::guess_format(&bytes).ok()?.to_mime_type();
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{data}"))
}

/// 图片字节转 PNG 载荷：PNG 原样直通，其他格式按 [`crate::imaging`] 的上限解码后重编码。
fn image_payload(bytes: Vec<u8>) -> Option<ImagePayload> {
    if let Some((width, height)) = png_dimensions(&bytes) {
        return Some(ImagePayload {
            bytes,
            width,
            height,
        });
    }

    let image = crate::imaging::from_bytes(&bytes).ok()?.decode().ok()?;
    Some(ImagePayload {
        bytes: crate::imaging::encode_png(&image).ok()?,
        width: image.width(),
        height: image.height(),
    })
}

/// 应用私有存储的根目录：沙盒容器、应用组容器、缓存和每用户临时目录。
/// iCloud 云盘（`Mobile Documents`）、`CloudStorage` 下的网盘同样在 `~/Library` 里，但那是用户自己的文件，不算。
#[cfg(target_os = "macos")]
fn app_cache_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/private/var/folders"),
        PathBuf::from("/var/folders"),
    ];
    if let Some(home) = dirs::home_dir() {
        let library = home.join("Library");
        roots.extend(["Containers", "Group Containers", "Caches"].map(|dir| library.join(dir)));
    }
    roots
}

/// 只有 macOS 用目录根判断；Windows 的规则见 [`is_windows_app_image`]。
#[cfg(not(target_os = "macos"))]
fn app_cache_roots() -> Vec<PathBuf> {
    Vec::new()
}

/// 仅当 `available` 时读取，读取失败或空串都归并为 `None`，
/// 让「格式存在但内容为空」与「格式不存在」对下游表现一致。
fn read_optional(available: bool, read: impl FnOnce() -> Result<String>) -> Option<String> {
    if !available {
        return None;
    }
    read().ok().filter(|value| !value.is_empty())
}

/// WPS 的单个单元格也带 Excel 命名空间。多列选区即使只保留了 HTML 片段，
/// 也能用单元格标签和纯文本列分隔符相互印证，避免把普通图文或仅带图片的网页当成表格。
fn is_spreadsheet(text: &TextPayload) -> bool {
    let Some(html) = text.html.as_deref() else {
        return false;
    };
    (html.contains("urn:schemas-microsoft-com:office:excel") || text.text.contains('\t'))
        && html.split('<').skip(1).any(|tag| {
            tag.split_once([' ', '>', '\t', '\r', '\n'])
                .is_some_and(|(name, _)| name.eq_ignore_ascii_case("td"))
        })
}

/// 判断文本载荷中是否实际带有指定文本族表示。
fn text_contains_kind(text: &TextPayload, kind: CaptureKind) -> bool {
    let has_plain = !text.text.trim().is_empty();

    match kind {
        CaptureKind::Text => has_plain,
        CaptureKind::Html => {
            has_plain
                && text
                    .html
                    .as_ref()
                    .is_some_and(|html| !html.trim().is_empty())
        }
        CaptureKind::Rtf => {
            has_plain && text.rtf.as_ref().is_some_and(|rtf| !rtf.trim().is_empty())
        }
        CaptureKind::Files | CaptureKind::Image => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::backend::{MemoryClipboard, MemoryState};

    /// 用 image crate 生成一张纯色 PNG，取其真实头部字节验证解析。
    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        use std::io::Cursor;
        let buf = image::RgbaImage::from_pixel(w, h, image::Rgba([1, 2, 3, 255]));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buf)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn png_dimensions_reads_real_png_header() {
        assert_eq!(png_dimensions(&sample_png(123, 45)), Some((123, 45)));
    }

    #[test]
    fn png_dimensions_rejects_non_png_and_truncated() {
        // 非 PNG 签名。
        assert_eq!(png_dimensions(b"not a png at all really"), None);
        // 截断到 24 字节以下。
        assert_eq!(png_dimensions(&sample_png(8, 8)[..20]), None);
        // 空。
        assert_eq!(png_dimensions(&[]), None);
    }

    #[test]
    fn rich_text_without_plain_is_not_captureable_text() {
        let text = TextPayload {
            text: String::new(),
            html: Some("<b>only html</b>".to_owned()),
            rtf: Some(r"{\rtf1 only rtf}".to_owned()),
        };

        assert!(!text_contains_kind(&text, CaptureKind::Html));
        assert!(!text_contains_kind(&text, CaptureKind::Rtf));
        assert!(!text_contains_kind(&text, CaptureKind::Text));
    }

    fn read(state: MemoryState, capture: &Capture) -> Option<ClipboardPayload> {
        ClipboardReader::with_backend(MemoryClipboard::with_state(state))
            .read_with_capture(capture)
            .unwrap()
    }

    #[test]
    fn reads_text_with_rich_representations() {
        let payload = read(
            MemoryState {
                text: Some("hello kwikpaste".to_owned()),
                html: Some("<b>hello</b> kwikpaste".to_owned()),
                rtf: Some(String::new()),
                ..MemoryState::default()
            },
            &Capture::default(),
        )
        .expect("clipboard should contain text");

        assert_eq!(
            payload,
            ClipboardPayload::Text(TextPayload {
                text: "hello kwikpaste".to_owned(),
                html: Some("<b>hello</b> kwikpaste".to_owned()),
                // 存在但为空的表示与不存在等同。
                rtf: None,
            })
        );
    }

    #[test]
    fn spreadsheet_cells_require_table_markup_and_respect_capture_preferences() {
        let sheet = MemoryState {
            text: Some("一格\r\n".into()),
            html: Some(r#"<html xmlns:x="urn:schemas-microsoft-com:office:excel"><table><tr><td x:str>一格</td></tr></table></html>"#.into()),
            png: Some(sample_png(7, 5)),
            ..MemoryState::default()
        };
        let defaults = Capture::default();
        assert!(matches!(
            read(sheet.clone(), &defaults),
            Some(ClipboardPayload::Text(_))
        ));
        let fragment = MemoryState {
            text: Some("甲\t乙\r\n".into()),
            html: Some("<TABLE><TR><TD>甲</TD><TD>乙</TD></TR></TABLE>".into()),
            ..sheet.clone()
        };
        assert!(matches!(
            read(fragment, &defaults),
            Some(ClipboardPayload::Text(_))
        ));

        for capture in [
            Capture {
                order: vec![CaptureKind::Image],
                ..Capture::default()
            },
            Capture {
                html: false,
                text: false,
                ..Capture::default()
            },
        ] {
            assert!(matches!(
                read(sheet.clone(), &capture),
                Some(ClipboardPayload::Image(_))
            ));
        }
        for state in [
            MemoryState {
                text: Some("\t\r\n".into()),
                ..sheet.clone()
            },
            MemoryState {
                text: Some("标题\t说明".into()),
                html: Some("<img src='a.png'>".into()),
                ..sheet.clone()
            },
            MemoryState {
                html: Some("<table><tr><td>图注</td></tr></table>".into()),
                ..sheet.clone()
            },
            MemoryState {
                html: None,
                text: None,
                ..sheet
            },
        ] {
            assert!(matches!(
                read(state, &defaults),
                Some(ClipboardPayload::Image(_))
            ));
        }
    }

    #[test]
    fn files_win_over_text_in_default_order_and_follow_custom_order() {
        let state = MemoryState {
            text: Some("C:/a.txt".to_owned()),
            files: Some(vec!["C:/a.txt".to_owned(), String::new()]),
            ..MemoryState::default()
        };

        assert_eq!(
            read(state.clone(), &Capture::default()),
            Some(ClipboardPayload::Files(vec!["C:/a.txt".to_owned()]))
        );

        let text_first = Capture {
            order: vec![CaptureKind::Text, CaptureKind::Files],
            ..Capture::default()
        };
        assert!(matches!(
            read(state, &text_first),
            Some(ClipboardPayload::Text(_))
        ));
    }

    #[test]
    fn app_cache_image_matches_images_under_the_roots_only() {
        let roots = [PathBuf::from("/Users/me/Library/Containers")];
        let cached = "/Users/me/Library/Containers/com.tencent.qq/Data/Pic/ed8b.png";

        assert!(is_app_cache_image(cached, &roots));
        assert!(!is_app_cache_image(
            "/Users/me/Library/Containers/com.tencent.qq/Data/a.docx",
            &roots
        ));
        assert!(!is_app_cache_image("/Users/me/Desktop/ed8b.png", &roots));
        assert!(!is_app_cache_image(
            "/Users/me/Library/ContainersBackup/ed8b.png",
            &roots
        ));
        assert!(!is_app_cache_image(cached, &[]));
    }

    // QQ 复制聊天图片：沙盒容器里的缓存文件 + 图片数据，按图片收录；关掉图片收录时退回文件。
    #[cfg(target_os = "macos")]
    #[test]
    fn app_cache_file_with_image_data_is_read_as_image() {
        let cached = dirs::home_dir()
            .unwrap()
            .join("Library/Containers/com.tencent.qq/Data/Pic/ed8b.png")
            .to_string_lossy()
            .into_owned();
        let png = sample_png(6, 4);
        let state = MemoryState {
            files: Some(vec![cached.clone()]),
            png: Some(png.clone()),
            ..MemoryState::default()
        };

        assert_eq!(
            read(state.clone(), &Capture::default()),
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );

        let no_images = Capture {
            image: false,
            ..Capture::default()
        };
        assert_eq!(
            read(state, &no_images),
            Some(ClipboardPayload::Files(vec![cached]))
        );
    }

    // 访达复制文件也会带一张图（文件图标），用户目录里的文件照常按文件收录。
    #[test]
    fn user_file_with_image_data_stays_files() {
        let photo = dirs::home_dir()
            .unwrap()
            .join("Desktop/photo.png")
            .to_string_lossy()
            .into_owned();
        let state = MemoryState {
            files: Some(vec![photo.clone()]),
            png: Some(sample_png(6, 4)),
            ..MemoryState::default()
        };

        assert_eq!(
            read(state, &Capture::default()),
            Some(ClipboardPayload::Files(vec![photo]))
        );
    }

    // 微信 4.x 的图片在它自己的数据目录里，剪贴板同时带着位图时按图片收录，与目录在哪个盘无关。
    #[cfg(target_os = "windows")]
    #[test]
    fn wechat_data_dir_file_with_image_data_is_read_as_image() {
        let cached = "D:/Data/xwechat_files/wxid_x/msg/attach/ab/Img/1.png".to_owned();
        let png = sample_png(6, 4);
        let state = MemoryState {
            files: Some(vec![cached]),
            png: Some(png.clone()),
            ..MemoryState::default()
        };

        assert_eq!(
            read(state, &Capture::default()),
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );
    }

    // QQ 的聊天图片在它的数据目录里：静态图算应用缓存图片，动图和目录外的文件照常按文件收录。
    #[cfg(target_os = "windows")]
    #[test]
    fn qq_data_dir_images_are_app_images() {
        let pic = r"D:\Tencent Files\10000\nt_qq\nt_data\Pic\2026-12\Ori";

        assert!(is_windows_app_image(&format!(r"{pic}\ab.png")));
        assert!(is_windows_app_image(&format!(r"{pic}\ab.jpg")));
        assert!(!is_windows_app_image(&format!(r"{pic}\ab.gif")));
        assert!(!is_windows_app_image(
            r"D:\Tencent Files\10000\FileRecv\ab.png"
        ));
    }

    // Snow Shot「复制图片文件」只放一个指向临时目录的文件列表，没有位图。
    #[test]
    fn temp_dir_image_file_without_image_data_is_read_as_image() {
        let dir = std::env::temp_dir().join(format!("kwikpaste-read-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SnowShot_1.png");
        let png = sample_png(6, 4);
        std::fs::write(&file, &png).unwrap();
        let state = MemoryState {
            files: Some(vec![file.to_string_lossy().into_owned()]),
            temp_dir: Some(std::fs::canonicalize(&dir).unwrap()),
            ..MemoryState::default()
        };

        let payload = read(state, &Capture::default());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            payload,
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );
    }

    // 官方微信输入法收到手机图片只放一个指向 WeType\ClipboardTmp 的文件列表，文件很快会被它删掉。
    #[cfg(target_os = "windows")]
    #[test]
    fn wetype_clipboard_tmp_file_is_read_as_image() {
        let root =
            std::env::temp_dir().join(format!("kwikpaste-read-wetype-{}", std::process::id()));
        let dir = root.join("Tencent").join("WeType").join("ClipboardTmp");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("1795519120561_d.png");
        let png = sample_png(6, 4);
        std::fs::write(&file, &png).unwrap();
        let state = MemoryState {
            files: Some(vec![file.to_string_lossy().into_owned()]),
            ..MemoryState::default()
        };

        let payload = read(state, &Capture::default());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            payload,
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );
    }

    // WPS 文字按文字范围只复制嵌入图：没有位图、纯文本为空，原图只在 RTF 的 \shppict 里
    // （\nonshppict 里是 WMF 备份）。选区带字时照常按文本收录。
    #[test]
    fn picture_only_rtf_is_read_as_image() {
        let png = sample_png(6, 4);
        let hex: String = png.iter().map(|byte| format!("{byte:02x}")).collect();
        let rtf = [
            r"{\rtf1 {\*\shppict{\pict{\*\picprop{\sp{\sn wzName}{\sv \'cd\'bc}}}\picw360\pich240 \pngblip {\*\blipuid 7637}",
            &hex,
            r"}}{\nonshppict{\pict\picw360 \wmetafile8 {\*\blipuid 7637}0100}}\par}",
        ]
        .concat();
        let state = MemoryState {
            text: Some(String::new()),
            html: Some(r#"<img src="file:///C:\Temp\ksohtml1\wps1.jpg">"#.to_owned()),
            rtf: Some(rtf),
            ..MemoryState::default()
        };

        assert_eq!(
            read(state.clone(), &Capture::default()),
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );

        let with_text = MemoryState {
            text: Some("caption".to_owned()),
            ..state
        };
        assert!(matches!(
            read(with_text, &Capture::default()),
            Some(ClipboardPayload::Text(_))
        ));
    }

    // WPS 选区带字和图：HTML 里的图指向系统临时目录，收录时内嵌成 data URI；临时目录以外的文件不读。
    #[test]
    fn html_temp_images_are_embedded() {
        use base64::Engine as _;

        let root = std::env::temp_dir().join(format!("kwikpaste-read-html-{}", std::process::id()));
        let temp = root.join("temp");
        std::fs::create_dir_all(&temp).unwrap();
        let png = sample_png(6, 4);
        let inside = temp.join("wps1.png");
        let outside = root.join("other.png");
        std::fs::write(&inside, &png).unwrap();
        std::fs::write(&outside, &png).unwrap();
        let html = format!(
            r#"<p>caption<img src="file:///{}"><img src='file:///{}'></p>"#,
            inside.display(),
            outside.display()
        );
        let state = MemoryState {
            text: Some("caption".to_owned()),
            html: Some(html),
            temp_dir: Some(std::fs::canonicalize(&temp).unwrap()),
            ..MemoryState::default()
        };

        let payload = read(state, &Capture::default());
        std::fs::remove_dir_all(&root).unwrap();
        let Some(ClipboardPayload::Text(text)) = payload else {
            panic!("expected text, got {payload:?}");
        };
        let html = text.html.unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        assert!(html.contains(&format!(r#"src="data:image/png;base64,{data}""#)));
        assert!(html.contains(&format!("src='file:///{}'", outside.display())));
    }

    #[test]
    fn unreadable_files_do_not_drop_the_rest_of_the_capture() {
        let png = sample_png(6, 4);
        let with_image = MemoryState {
            files_unreadable: true,
            png: Some(png.clone()),
            ..MemoryState::default()
        };
        assert_eq!(
            read(with_image, &Capture::default()),
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 6,
                height: 4,
            }))
        );

        let only_files = MemoryState {
            files_unreadable: true,
            ..MemoryState::default()
        };
        assert!(
            ClipboardReader::with_backend(MemoryClipboard::with_state(only_files))
                .read_with_capture(&Capture::default())
                .is_err()
        );
    }

    #[test]
    fn png_is_passed_through_without_reencoding() {
        let png = sample_png(7, 5);
        let payload = read(
            MemoryState {
                png: Some(png.clone()),
                ..MemoryState::default()
            },
            &Capture::default(),
        );

        assert_eq!(
            payload,
            Some(ClipboardPayload::Image(ImagePayload {
                bytes: png,
                width: 7,
                height: 5,
            }))
        );
    }

    #[test]
    fn disabled_kinds_and_blank_text_are_not_read() {
        let state = MemoryState {
            text: Some("  ".to_owned()),
            png: Some(sample_png(2, 2)),
            ..MemoryState::default()
        };
        let no_images = Capture {
            image: false,
            ..Capture::default()
        };

        assert_eq!(read(state, &no_images), None);
        assert_eq!(read(MemoryState::default(), &Capture::default()), None);
    }
}
