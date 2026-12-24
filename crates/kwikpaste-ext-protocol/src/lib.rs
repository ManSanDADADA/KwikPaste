//! OCR helper 的有界二进制帧；正文只含路径或文本，绝不携带图片字节。
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const OCR_PROTOCOL: u32 = 2;
pub const WETYPE_PROTOCOL: u32 = 1;
pub const TRANSLATE_PROTOCOL: u32 = 1;
pub const SCREENSHOT_PROTOCOL: u32 = 2;
/// 截图调用 OCR 和翻译扩展时使用的固定标识；普通历史任务使用记录 ID。
pub const SCREENSHOT_JOB: &str = "screenshot";
/// 仅新宿主用这个标识请求中间帧。旧扩展仍然只回一帧 Translate。
pub const STREAM_SCREENSHOT_JOB: &str = "screenshot-stream";
pub const TOKENHUB_WARM_ARG: &str = "--warm-tokenhub";
pub const HY_REPLAY_ARG: &str = "--selftest-hy-replay";
pub const HY_REPLAY_ENV: &str = "KWIKPASTE_TEST_HY_REPLAY";
pub const TOKENHUB_URL: &str = "https://tokenhub.tencentmaas.com/v1";
pub const HY_MT_MODELS: [&str; 3] = ["hy-mt3-lite", "hy-mt3-plus", "hy-mt3-pro"];
/// 前台截图专用的 PP-OCR 进程。旧版模型会忽略这个参数。
pub const SCREENSHOT_OCR_ARG: &str = "--screenshot";
/// 分批翻译中有多个服务实际贡献了译文。
pub const MIXED_PROVIDERS: &str = "mixed-providers";
/// 截图译文完全来自本地界面术语或上一张图里的同名控件。
pub const LOCAL_TERMS: &str = "local-terms";
/// v1 截图扩展通过任务标识前缀声明能接收增量命令。旧版只发数字，始终只回最终帧。
pub const PROGRESS_JOB_PREFIX: &str = "progress-";
pub const WETYPE_MAX_TEXT_BYTES: usize = 1024 * 1024;
pub const WETYPE_MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WeTypeDevice {
    pub uin: u64,
    pub name: String,
    /// 官方协议的平台值：1 Android、2 iOS、5 macOS、6 Windows；1.1.0 及更早的扩展不上报，为 0。
    #[serde(default)]
    pub platform: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum WeTypeCommand {
    Pair {
        code: String,
        device_name: String,
    },
    Unpair,
    SendText {
        text: String,
    },
    SendImage {
        path: String,
    },
    /// 单条待确认接收；宿主提交或明确跳过后才允许 SDK 推进水位线。
    Acknowledge,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum WeTypeContent {
    Text { text: String },
    Image { path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum WeTypeEvent {
    State {
        paired: bool,
        self_name: String,
        devices: Vec<WeTypeDevice>,
        error: Option<String>,
    },
    PairResult {
        ok: bool,
        error: Option<String>,
    },
    Received {
        from_uin: u64,
        from_name: String,
        content: WeTypeContent,
    },
    SendResult {
        ok: bool,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum OcrSupport {
    Available { languages: Vec<String> },
    MissingLanguage,
    Unsupported,
    NotInstalled,
    Disabled,
}

// JSON 的控制字符最多膨胀六倍，另留出路径、设备名和事件元数据空间。
pub const WETYPE_MAX_FRAME_BYTES: usize = WETYPE_MAX_TEXT_BYTES * 6 + 64 * 1024;
pub const MAX_TEXT_CHARS: usize = 64 * 1024;
// 最坏每行只有一个字：连同换行最多约 32K 行，八个 f32 坐标也必须放得下。
pub const MAX_FRAME_BYTES: usize = MAX_TEXT_CHARS * 96 + 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum Request {
    Probe,
    Recognize { job_id: String, path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum Response {
    Probe { support: OcrSupport },
    Recognize { job_id: String, outcome: Outcome },
}

/// 原图像素网格中的归一化行框；依次为阅读起点上、终点上、终点下、起点下。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TextLine {
    pub text: String,
    pub quad: [[f32; 2]; 4],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum Outcome {
    Done {
        lines: Vec<TextLine>,
        language: String,
    },
    Skipped {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

/// 翻译扩展的请求。语言用 BCP 47 写法（`zh-Hans`、`en`…）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum TranslateRequest {
    Translate {
        job_id: String,
        text: String,
        /// 首选语言：原文不是它时译成它。
        first: String,
        /// 第二语言：原文是首选语言时译成它。手动模式下两个语言相同表示固定目标。
        second: String,
        /// 自动模式：原文是首选语言或语种拿不准时返回 `Skipped`，不联网。
        auto: bool,
        engine: TranslateEngine,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum TranslateEngine {
    /// 免密钥的网页接口。没有 `service` 时由扩展决定依次尝试哪几家，帧和协议 1 最初的 `Free` 一样。
    Free {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service: Option<FreeService>,
    },
    /// OpenAI Chat Completions 格式；`prompt` 为空时用扩展内置的提示词。
    OpenAi {
        base_url: String,
        api_key: String,
        model: String,
        prompt: Option<String>,
    },
}

impl TranslateEngine {
    /// 仅为官方翻译模型启用专用协议。自定义网关和自定义提示保持原有请求格式。
    pub fn tokenhub_translation(&self) -> bool {
        matches!(self, Self::OpenAi { base_url, model, prompt: None, .. }
            if base_url.trim_end_matches('/') == TOKENHUB_URL
                && (HY_MT_MODELS.contains(&model.as_str())
                    || matches!(model.as_str(), "hy-mt2-lite" | "hy-mt2-plus" | "hy-mt2-pro")))
    }
}

/// 用户指定的免费翻译服务；序列化值和 `TranslateOutcome::Done::provider` 相同。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FreeService {
    Google,
    Microsoft,
    Volc,
    Transmart,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum TranslateResponse {
    /// 仅 STREAM_SCREENSHOT_JOB 可收到。序号从当前批次的 0 开始，最终帧仍含全部行。
    Progress {
        job_id: String,
        index: usize,
        text: String,
        target: String,
    },
    Translate {
        job_id: String,
        outcome: TranslateOutcome,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum TranslateOutcome {
    Done {
        text: String,
        /// 服务报告的原文语种；AI 接口没有。
        source: Option<String>,
        target: String,
        /// 稳定的短 id：`google`、`microsoft`、`volc`、`transmart`；AI 接口是模型名。
        provider: String,
    },
    /// 只在 `auto` 为真时返回。
    Skipped,
    Failed {
        kind: TranslateFailure,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TranslateFailure {
    Network,
    Auth,
    RateLimited,
    Unsupported,
    Other,
}

/// 截图扩展：主程序 → 扩展。帧上限用 [`MAX_FRAME_BYTES`]，正文只有路径和文字。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum ScreenshotCommand {
    /// 快捷键按下；覆盖层已打开时扩展忽略。
    Start { mode: ScreenshotMode },
    /// 启动后立刻发一次，之后任何一项变化都重发整份。
    Context(ScreenshotContext),
    /// 只向声明支持增量的任务发送。offset 是原段落索引，最终 Reply 仍包含完整译文。
    /// 首帧可以与原文等长，空项表示仍待翻译。后续连续批次从零开始。
    TranslationProgress {
        job_id: String,
        offset: usize,
        texts: Vec<String>,
    },
    /// 对扩展请求的回复，`job_id` 原样带回。
    Reply {
        job_id: String,
        result: ScreenshotReply,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotContext {
    /// 外观设置值：`auto`（跟随系统，由扩展读窗口外观）/ `light` / `dark`。
    pub theme: String,
    /// 外观里的文字大小倍数。
    pub text_scale: f32,
    /// `zh-CN` / `en-US`。
    pub locale: String,
    /// 截图选中的 PP-OCR 模型可用，与剪贴板历史的识别开关独立。
    pub ocr: bool,
    pub translate: TranslateAvailability,
    /// 翻译设置里的首选语言和第二语言（BCP 47）。
    pub first_language: String,
    pub second_language: String,
    /// 截图存入剪贴板历史。
    pub store_history: bool,
    /// 协议 1 严格拒绝未知字段，宿主给旧扩展发上下文时须省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolbar_layout: Option<ScreenshotToolbarLayout>,
}

/// 同时用于宿主的持久化设置与截图扩展的上下文。
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ScreenshotToolbarLayout {
    #[default]
    Capsule,
    Grouped,
    Stacked,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ScreenshotMode {
    /// 框选后停在截图视图（标注、复制、保存、贴图、长截图）。
    Capture,
    /// 框选后直接识字。
    Ocr,
    /// 框选后直接翻译。
    Translate,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TranslateAvailability {
    Ready,
    NotInstalled,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum ScreenshotReply {
    /// `engine` 是选中的 PP-OCR 扩展 id，显示名由截图扩展提供。
    Recognized {
        lines: Vec<TextLine>,
        engine: String,
    },
    /// `texts` 与请求里的段落一一对应。
    Translated {
        texts: Vec<String>,
        source: Option<String>,
        target: String,
        provider: String,
    },
    Done,
    Failed {
        message: String,
    },
}

/// 截图扩展 → 主程序。除 `CaptureFailed` 外都会收到一个 `Reply`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum ScreenshotEvent {
    Recognize {
        job_id: String,
        path: String,
    },
    /// `target` 为空时按翻译设置的方向规则。
    Translate {
        job_id: String,
        paragraphs: Vec<String>,
        target: Option<String>,
    },
    Copy {
        job_id: String,
        content: ScreenshotContent,
    },
    /// 贴到屏幕；`original` 是译图对应的原图。
    Pin {
        job_id: String,
        path: String,
        original: Option<String>,
    },
    /// 只在 `store_history` 开着时发；`lines` 是关闭时已识别的行，坐标相对这张图。
    Store {
        job_id: String,
        path: String,
        lines: Vec<TextLine>,
    },
    /// 所有屏都没截到，覆盖层不会打开。
    CaptureFailed {
        reason: CaptureFailure,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum ScreenshotContent {
    Text { text: String },
    Image { path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tag", deny_unknown_fields)]
pub enum CaptureFailure {
    /// macOS 没有屏幕录制权限。
    Permission,
    Other {
        message: String,
    },
}

/// 复用调用方缓冲区；仅帧边界上的 EOF 正常，半帧或未知 tag 必须拒绝。
pub fn read_frame<T: DeserializeOwned>(
    reader: &mut impl Read,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<T>> {
    read_frame_with_limit(reader, buffer, MAX_FRAME_BYTES)
}

/// 同一帧格式按扩展使用不同正文上限，不改变 OCR 已有边界。
pub fn read_frame_with_limit<T: DeserializeOwned>(
    reader: &mut impl Read,
    buffer: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    match reader.read_exact(&mut length[..1]) {
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    reader.read_exact(&mut length[1..])?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid extension frame length",
        ));
    }
    buffer.resize(length, 0);
    reader.read_exact(buffer)?;
    serde_json::from_slice(buffer)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// 在同一个有界缓冲区编码并发送长度前缀帧。
pub fn write_frame<T: Serialize>(
    writer: &mut impl Write,
    value: &T,
    buffer: &mut Vec<u8>,
) -> io::Result<()> {
    write_frame_with_limit(writer, value, buffer, MAX_FRAME_BYTES)
}

/// 共用编码器按指定上限编码，包含 JSON 转义后的长度。
pub fn write_frame_with_limit<T: Serialize>(
    writer: &mut impl Write,
    value: &T,
    buffer: &mut Vec<u8>,
    limit: usize,
) -> io::Result<()> {
    buffer.clear();
    struct Limited<'a>(&'a mut Vec<u8>, usize);
    impl Write for Limited<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > self.1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "extension frame too large",
                ));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Limited(buffer, limit), value)?;
    if buffer.len() > limit || buffer.len() > u32::MAX as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "extension frame too large",
        ));
    }
    writer.write_all(&(buffer.len() as u32).to_le_bytes())?;
    writer.write_all(buffer)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn wetype_roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
        value: T,
    ) -> io::Result<()> {
        let mut wire = Vec::new();
        let mut buffer = Vec::new();
        write_frame_with_limit(&mut wire, &value, &mut buffer, WETYPE_MAX_FRAME_BYTES)?;
        assert_eq!(
            read_frame_with_limit::<T>(
                &mut Cursor::new(wire),
                &mut buffer,
                WETYPE_MAX_FRAME_BYTES
            )?,
            Some(value)
        );
        Ok(())
    }

    #[test]
    fn wetype_commands_and_events_roundtrip() -> io::Result<()> {
        for command in [
            WeTypeCommand::Pair {
                code: "123456".into(),
                device_name: "KwikPaste · 电脑".into(),
            },
            WeTypeCommand::Unpair,
            WeTypeCommand::SendText {
                text: "中文\ntext".into(),
            },
            WeTypeCommand::SendImage {
                path: "C:\\图片.png".into(),
            },
            WeTypeCommand::Acknowledge,
        ] {
            wetype_roundtrip(command)?;
        }
        for event in [
            WeTypeEvent::State {
                paired: true,
                self_name: "KwikPaste".into(),
                devices: vec![WeTypeDevice {
                    uin: u64::MAX,
                    name: "Phone".into(),
                    platform: 1,
                }],
                error: None,
            },
            WeTypeEvent::PairResult {
                ok: false,
                error: Some("invalid code".into()),
            },
            WeTypeEvent::Received {
                from_uin: 1,
                from_name: "Phone".into(),
                content: WeTypeContent::Text {
                    text: "text".into(),
                },
            },
            WeTypeEvent::Received {
                from_uin: 1,
                from_name: "Phone".into(),
                content: WeTypeContent::Image {
                    path: "/state/inbox/image".into(),
                },
            },
            WeTypeEvent::SendResult {
                ok: true,
                error: None,
            },
        ] {
            wetype_roundtrip(event)?;
        }
        Ok(())
    }

    #[test]
    fn wetype_full_megabyte_including_json_escapes_and_ocr_limit() -> io::Result<()> {
        wetype_roundtrip(WeTypeCommand::SendText {
            text: "x".repeat(WETYPE_MAX_TEXT_BYTES),
        })?;
        wetype_roundtrip(WeTypeCommand::SendText {
            text: "\0".repeat(WETYPE_MAX_TEXT_BYTES),
        })?;
        let command = WeTypeCommand::SendText {
            text: "x".repeat(MAX_FRAME_BYTES),
        };
        assert!(write_frame(&mut Vec::new(), &command, &mut Vec::new()).is_err());
        assert!(
            read_frame_with_limit::<WeTypeCommand>(
                &mut Cursor::new((WETYPE_MAX_FRAME_BYTES as u32 + 1).to_le_bytes()),
                &mut Vec::new(),
                WETYPE_MAX_FRAME_BYTES
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn translate_frames_roundtrip() -> io::Result<()> {
        let request = TranslateRequest::Translate {
            job_id: "id".into(),
            text: "第一行\nsecond line".into(),
            first: "zh-Hans".into(),
            second: "en".into(),
            auto: false,
            engine: TranslateEngine::OpenAi {
                base_url: "http://localhost:11434/v1".into(),
                api_key: String::new(),
                model: "translategemma".into(),
                prompt: None,
            },
        };
        let response = TranslateResponse::Translate {
            job_id: "id".into(),
            outcome: TranslateOutcome::Done {
                text: "first line\n第二行".into(),
                source: Some("zh".into()),
                target: "en".into(),
                provider: "volc".into(),
            },
        };
        let mut wire = Vec::new();
        let mut buffer = Vec::new();
        write_frame(&mut wire, &request, &mut buffer)?;
        write_frame(&mut wire, &response, &mut buffer)?;
        let mut reader = Cursor::new(wire);
        assert_eq!(
            read_frame::<TranslateRequest>(&mut reader, &mut buffer)?,
            Some(request)
        );
        assert_eq!(
            read_frame::<TranslateResponse>(&mut reader, &mut buffer)?,
            Some(response)
        );
        Ok(())
    }

    #[test]
    fn legacy_screenshot_context_keeps_its_wire_shape() -> serde_json::Result<()> {
        let frame = serde_json::json!({
            "tag": "Context", "theme": "dark", "text_scale": 1.0, "locale": "zh-CN",
            "ocr": false, "translate": "Offline", "first_language": "zh-Hans",
            "second_language": "en", "store_history": true
        });
        let command: ScreenshotCommand = serde_json::from_value(frame.clone())?;
        assert_eq!(serde_json::to_value(command)?, frame);
        Ok(())
    }

    #[test]
    fn screenshot_frames_roundtrip() -> io::Result<()> {
        let line = TextLine {
            text: "Hello".into(),
            quad: [[0.1, 0.2], [0.8, 0.2], [0.8, 0.3], [0.1, 0.3]],
        };
        let commands = [
            ScreenshotCommand::Start {
                mode: ScreenshotMode::Capture,
            },
            ScreenshotCommand::Start {
                mode: ScreenshotMode::Translate,
            },
            ScreenshotCommand::Context(ScreenshotContext {
                theme: "auto".into(),
                text_scale: 1.1,
                locale: "zh-CN".into(),
                ocr: true,
                translate: TranslateAvailability::Offline,
                first_language: "zh-Hans".into(),
                second_language: "en".into(),
                store_history: false,
                toolbar_layout: Some(ScreenshotToolbarLayout::Stacked),
            }),
            ScreenshotCommand::Reply {
                job_id: "1".into(),
                result: ScreenshotReply::Recognized {
                    lines: vec![line.clone()],
                    engine: "ocr-small".into(),
                },
            },
            ScreenshotCommand::Reply {
                job_id: "2".into(),
                result: ScreenshotReply::Translated {
                    texts: vec!["你好".into()],
                    source: Some("en".into()),
                    target: "zh-Hans".into(),
                    provider: "volc".into(),
                },
            },
            ScreenshotCommand::TranslationProgress {
                job_id: format!("{PROGRESS_JOB_PREFIX}2"),
                offset: 12,
                texts: vec!["第十三段".into()],
            },
            ScreenshotCommand::Reply {
                job_id: "3".into(),
                result: ScreenshotReply::Failed {
                    message: "offline".into(),
                },
            },
        ];
        let events = [
            ScreenshotEvent::Recognize {
                job_id: "1".into(),
                path: "C:\\临时\\a.png".into(),
            },
            ScreenshotEvent::Translate {
                job_id: "2".into(),
                paragraphs: vec!["Hello world".into()],
                target: None,
            },
            ScreenshotEvent::Copy {
                job_id: "3".into(),
                content: ScreenshotContent::Text {
                    text: "#5B8CF7".into(),
                },
            },
            ScreenshotEvent::Pin {
                job_id: "4".into(),
                path: "/tmp/b.png".into(),
                original: Some("/tmp/a.png".into()),
            },
            ScreenshotEvent::Store {
                job_id: "5".into(),
                path: "/tmp/a.png".into(),
                lines: vec![line],
            },
            ScreenshotEvent::CaptureFailed {
                reason: CaptureFailure::Permission,
            },
        ];
        let mut wire = Vec::new();
        let mut buffer = Vec::new();
        for command in &commands {
            write_frame(&mut wire, command, &mut buffer)?;
        }
        for event in &events {
            write_frame(&mut wire, event, &mut buffer)?;
        }
        let mut reader = Cursor::new(wire);
        for command in commands {
            assert_eq!(
                read_frame::<ScreenshotCommand>(&mut reader, &mut buffer)?,
                Some(command)
            );
        }
        for event in events {
            assert_eq!(
                read_frame::<ScreenshotEvent>(&mut reader, &mut buffer)?,
                Some(event)
            );
        }
        Ok(())
    }

    /// 不指定服务时帧和 1.0 的宿主、扩展一致，新旧版本混用也能翻。
    #[test]
    fn free_engine_without_service_keeps_the_original_frame() -> serde_json::Result<()> {
        let auto = TranslateEngine::Free { service: None };
        assert_eq!(serde_json::to_string(&auto)?, r#"{"tag":"Free"}"#);
        assert_eq!(
            serde_json::from_str::<TranslateEngine>(r#"{"tag":"Free"}"#)?,
            auto
        );
        let google = TranslateEngine::Free {
            service: Some(FreeService::Google),
        };
        assert_eq!(
            serde_json::to_string(&google)?,
            r#"{"tag":"Free","service":"google"}"#
        );
        Ok(())
    }

    #[test]
    fn roundtrip_and_eof() {
        let value = Request::Recognize {
            job_id: "id".into(),
            path: "C:\\图片.png".into(),
        };
        let mut wire = Vec::new();
        let mut buffer = Vec::new();
        write_frame(&mut wire, &value, &mut buffer).unwrap();
        let mut reader = Cursor::new(wire);
        assert_eq!(
            read_frame::<Request>(&mut reader, &mut buffer).unwrap(),
            Some(value)
        );
        assert!(
            read_frame::<Request>(&mut reader, &mut buffer)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn full_cjk_text_with_short_lines_fits_frame() {
        let value = Response::Recognize {
            job_id: "full".into(),
            outcome: Outcome::Done {
                lines: vec![
                    TextLine {
                        text: "字".into(),
                        quad: [[0.0000012345679, 0.0000012345679]; 4],
                    };
                    MAX_TEXT_CHARS / 2
                ],
                language: "zh-Hans".into(),
            },
        };
        let mut wire = Vec::new();
        let mut buffer = Vec::new();
        write_frame(&mut wire, &value, &mut buffer).unwrap();
        assert_eq!(
            read_frame::<Response>(&mut Cursor::new(wire), &mut buffer).unwrap(),
            Some(value)
        );
    }

    #[test]
    fn rejects_truncated_oversized_and_unknown_frames() {
        let mut buffer = Vec::new();
        for wire in [
            vec![1],
            vec![8, 0, 0, 0, b'{'],
            (MAX_FRAME_BYTES as u32 + 1).to_le_bytes().to_vec(),
            vec![0, 0, 0, 0],
        ] {
            assert!(read_frame::<Request>(&mut Cursor::new(wire), &mut buffer).is_err());
        }
        let json = br#"{"tag":"Unknown"}"#;
        let mut wire = (json.len() as u32).to_le_bytes().to_vec();
        wire.extend_from_slice(json);
        assert!(read_frame::<Request>(&mut Cursor::new(wire), &mut buffer).is_err());
    }
    #[test]
    fn response_variants_roundtrip_and_writer_is_bounded() {
        let mut buffer = Vec::new();
        for value in [
            Response::Probe {
                support: OcrSupport::Available {
                    languages: vec!["zh-Hans-CN".into()],
                },
            },
            Response::Recognize {
                job_id: "a".into(),
                outcome: Outcome::Done {
                    lines: vec![TextLine {
                        text: "中文\nEnglish".into(),
                        quad: [[0.1, 0.2], [0.8, 0.2], [0.8, 0.3], [0.1, 0.3]],
                    }],
                    language: "zh-Hans-CN".into(),
                },
            },
            Response::Recognize {
                job_id: "a".into(),
                outcome: Outcome::Skipped {
                    reason: "40 MP".into(),
                },
            },
            Response::Recognize {
                job_id: "a".into(),
                outcome: Outcome::Failed {
                    reason: "timeout".into(),
                },
            },
        ] {
            let mut wire = Vec::new();
            write_frame(&mut wire, &value, &mut buffer).unwrap();
            assert_eq!(
                read_frame::<Response>(&mut Cursor::new(wire), &mut buffer).unwrap(),
                Some(value)
            );
        }
        let oversized = Request::Recognize {
            job_id: "a".into(),
            path: "a".repeat(MAX_FRAME_BYTES + 1),
        };
        assert!(write_frame(&mut Vec::new(), &oversized, &mut buffer).is_err());
        assert!(buffer.len() <= MAX_FRAME_BYTES);
    }
}
