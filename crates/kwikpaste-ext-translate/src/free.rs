//! 免费翻译：谷歌、微软（必应）、火山、腾讯交互翻译的网页接口，都是非官方接口。
//! 手动选择只用指定的服务。自动翻译依次尝试火山、腾讯、微软，截图还会短暂避开故障服务。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use kwikpaste_ext_protocol::{FreeService, TranslateFailure};
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};

use crate::{Failure, Translated, brief, network};

const TIMEOUT: Duration = Duration::from_secs(10);
/// 截图自动模式的等待上限包含微软的会话初始化，普通翻译和手动指定服务不受影响。
const ROUTES: [(FreeService, Duration); 3] = [
    (FreeService::Volc, Duration::from_millis(850)),
    (FreeService::Transmart, Duration::from_millis(1000)),
    (FreeService::Microsoft, Duration::from_millis(5500)),
];

/// 只保留进程内各服务的重试时刻，避免一张长图的每一批都等相同的超时。
#[derive(Default)]
pub(crate) struct ScreenshotServices {
    retry_after: [Option<(Instant, TranslateFailure)>; ROUTES.len()],
}

impl ScreenshotServices {
    /// 同时最多向一家发送原文。网络恢复后允许重新探测，限流的服务必须等到冷却结束。
    fn automatic(
        &mut self,
        now: Instant,
        mut request: impl FnMut(FreeService, Duration) -> Result<Translated, Failure>,
    ) -> Result<Translated, Failure> {
        let started = Instant::now();
        let mut last = None;
        for (index, (service, timeout)) in ROUTES.into_iter().enumerate() {
            if self.retry_after[index].is_some_and(|(until, _)| until > now) {
                continue;
            }
            // 首选服务偶发连接中断时先在原服务重试一次，避免立即把同一段发给备用服务。
            // 只重试连接中断和临时服务器故障，限流和内容错误直接跳过。
            // 前两家快速返回错误时，把省下的时间留给最后一家的会话初始化。
            let remaining = Duration::from_millis(6600).saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            let mut result = request(service, timeout.min(remaining));
            if service == FreeService::Volc
                && result
                    .as_ref()
                    .is_err_and(|err| err.kind == TranslateFailure::Network)
            {
                result = request(service, Duration::from_millis(1000));
            }
            match result {
                Ok(done) => {
                    self.retry_after[index] = None;
                    return Ok(done);
                }
                Err(err) => {
                    let delay = match err.kind {
                        TranslateFailure::RateLimited => 60,
                        TranslateFailure::Network => 20,
                        // 语言不支持或单次内容错误不影响下一张截图。
                        _ => 0,
                    };
                    self.retry_after[index] = (delay > 0)
                        .then(|| (Instant::now() + Duration::from_secs(delay), err.kind));
                    eprintln!("screenshot {service:?} failed: {:?}", err.kind);
                    last = Some(err);
                }
            }
        }
        if self.retry_after.iter().all(Option::is_some)
            && let Some(slot) = self
                .retry_after
                .iter_mut()
                .find(|slot| matches!(slot, Some((_, TranslateFailure::Network))))
        {
            *slot = None;
        }
        Err(last.unwrap_or_else(|| Failure {
            kind: TranslateFailure::RateLimited,
            message: "HTTP 429".to_owned(),
        }))
    }
}

pub fn translate(
    client: &Client,
    service: Option<FreeService>,
    text: &str,
    target: &str,
    screenshot: Option<&mut ScreenshotServices>,
) -> Result<Translated, Failure> {
    match service {
        Some(FreeService::Google) => google(client, text, target),
        Some(FreeService::Microsoft) => microsoft(client, text, target, TIMEOUT),
        Some(FreeService::Volc) => volc(client, text, target, TIMEOUT),
        Some(FreeService::Transmart) => transmart(client, text, target, TIMEOUT),
        None => match screenshot {
            Some(services) => {
                services.automatic(Instant::now(), |service, timeout| match service {
                    FreeService::Volc => volc(client, text, target, timeout),
                    FreeService::Transmart => transmart(client, text, target, timeout),
                    FreeService::Microsoft => microsoft(client, text, target, timeout),
                    FreeService::Google => google(client, text, target),
                })
            }
            None => volc(client, text, target, TIMEOUT)
                .or_else(|_| transmart(client, text, target, TIMEOUT))
                .or_else(|_| microsoft(client, text, target, TIMEOUT)),
        },
    }
}

/// 只把可重试的服务器错误归为网络故障，尊重服务要求延后重试的响应。
fn failure_kind(status: u16, retry_after: bool) -> TranslateFailure {
    match status {
        429 => TranslateFailure::RateLimited,
        500 | 502 | 503 | 504 if !retry_after => TranslateFailure::Network,
        _ => TranslateFailure::Other,
    }
}

/// 发请求并读取正文，错误类型只根据响应头判断，不从译文中推断。
fn send(request: RequestBuilder, timeout: Duration) -> Result<String, Failure> {
    let response = request.timeout(timeout).send().map_err(network)?;
    let status = response.status();
    let retry_after = response
        .headers()
        .contains_key(reqwest::header::RETRY_AFTER);
    let text = response.text().map_err(network)?;
    if !status.is_success() {
        return Err(Failure {
            kind: failure_kind(status.as_u16(), retry_after),
            message: format!("HTTP {}: {}", status.as_u16(), brief(&text)),
        });
    }
    Ok(text)
}

fn other(body: &str) -> Failure {
    Failure {
        kind: TranslateFailure::Other,
        message: brief(body),
    }
}

fn google(client: &Client, text: &str, target: &str) -> Result<Translated, Failure> {
    let target = match target {
        "zh-Hans" => "zh-CN",
        "zh-Hant" => "zh-TW",
        other => other,
    };
    let request = client
        .post("https://clients5.google.com/translate_a/t")
        .query(&[("client", "dict-chrome-ex"), ("sl", "auto"), ("tl", target)])
        .form(&[("q", text)]);
    parse_google(&send(request, TIMEOUT)?)
}

/// `sl=auto` 时正文是 `[["译文","原文语种"]]`。
fn parse_google(body: &str) -> Result<Translated, Failure> {
    let value: Value = serde_json::from_str(body).map_err(|_| other(body))?;
    let text = value[0][0].as_str().unwrap_or_default();
    if text.is_empty() {
        return Err(other(body));
    }
    Ok(Translated {
        text: text.to_owned(),
        source: value[0][1].as_str().map(str::to_owned),
        provider: "google".to_owned(),
    })
}

/// 必应翻译网页的会话参数，页面里给出有效期（一小时）。
struct BingSession {
    /// 跳转后的站点：国内是 `cn.bing.com`。
    origin: String,
    ig: String,
    iid: String,
    key: String,
    token: String,
    expires: Instant,
}

static BING: Mutex<Option<BingSession>> = Mutex::new(None);

fn microsoft(
    client: &Client,
    text: &str,
    target: &str,
    timeout: Duration,
) -> Result<Translated, Failure> {
    let start = Instant::now();
    let mut cached = BING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let session = match cached.take() {
        Some(session) if session.expires > Instant::now() => session,
        _ => bing_session(client, timeout)?,
    };
    let url = format!(
        "{}/ttranslatev3?isVertical=1&IG={}&IID={}.1",
        session.origin, session.ig, session.iid
    );
    let request = client.post(url).form(&[
        ("fromLang", "auto-detect"),
        ("to", target),
        ("text", text),
        ("token", session.token.as_str()),
        ("key", session.key.as_str()),
    ]);
    let remaining = if timeout == TIMEOUT {
        TIMEOUT
    } else {
        timeout.saturating_sub(start.elapsed())
    };
    let result = send(request, remaining).and_then(|body| parse_bing(&body));
    *cached = Some(session);
    result
}

/// 打开翻译页，取出 `IG`、`data-iid` 和 `params_AbusePreventionHelper = [key,"token",有效毫秒]`。
fn bing_session(client: &Client, timeout: Duration) -> Result<BingSession, Failure> {
    let response = client
        .get("https://www.bing.com/translator")
        .timeout(timeout)
        .send()
        .map_err(network)?;
    let url = response.url();
    let origin = format!(
        "{}://{}",
        url.scheme(),
        url.host_str().unwrap_or("www.bing.com")
    );
    let page = response.text().map_err(network)?;
    let parsed = parse_bing_page(&page, origin);
    parsed.ok_or_else(|| Failure {
        kind: TranslateFailure::Other,
        message: "Bing Translator page changed".to_owned(),
    })
}

fn parse_bing_page(page: &str, origin: String) -> Option<BingSession> {
    let between = |start: &str, end: &str| -> Option<&str> {
        let rest = &page[page.find(start)? + start.len()..];
        Some(&rest[..rest.find(end)?])
    };
    let ig = between("IG:\"", "\"")?.to_owned();
    let iid = format!("translator{}", between("data-iid=\"translator", "\"")?);
    let helper = between("params_AbusePreventionHelper = [", "]")?;
    let mut parts = helper.splitn(3, ',');
    let key = parts.next()?.trim().to_owned();
    let token = parts.next()?.trim().trim_matches('"').to_owned();
    let ttl: u64 = parts.next()?.trim().parse().ok()?;
    Some(BingSession {
        origin,
        ig,
        iid,
        key,
        token,
        // 留一分钟余量，免得翻到一半过期。
        expires: Instant::now()
            + Duration::from_millis(ttl).saturating_sub(Duration::from_secs(60)),
    })
}

/// 成功是 `[{"detectedLanguage":{"language":"en"},"translations":[{"text":…}]}]`，
/// 失败是 `{"statusCode":400,"errorMessage":…}` 之类的对象。
fn parse_bing(body: &str) -> Result<Translated, Failure> {
    let value: Value = serde_json::from_str(body).map_err(|_| other(body))?;
    let text = value[0]["translations"][0]["text"]
        .as_str()
        .unwrap_or_default();
    if text.is_empty() {
        return Err(other(body));
    }
    Ok(Translated {
        text: text.to_owned(),
        source: value[0]["detectedLanguage"]["language"]
            .as_str()
            .map(str::to_owned),
        provider: "microsoft".to_owned(),
    })
}

fn volc(
    client: &Client,
    text: &str,
    target: &str,
    timeout: Duration,
) -> Result<Translated, Failure> {
    // 火山的简体中文是 `zh`，其余 10 种与 BCP 47 相同。
    let target = if target == "zh-Hans" { "zh" } else { target };
    let body = json!({"source_language": "", "target_language": target, "text": text});
    let response = send(
        client
            .post("https://translate.volcengine.com/crx/translate/v1/")
            .json(&body),
        timeout,
    )?;
    parse_volc(&response)
}

fn parse_volc(body: &str) -> Result<Translated, Failure> {
    let value: Value = serde_json::from_str(body).map_err(|_| other(body))?;
    let text = value["translation"].as_str().unwrap_or_default();
    if text.is_empty() {
        return Err(other(body));
    }
    Ok(Translated {
        text: text.to_owned(),
        source: value["detected_language"]
            .as_str()
            .filter(|code| *code != "not_lang")
            .map(str::to_owned),
        provider: "volc".to_owned(),
    })
}

fn transmart(
    client: &Client,
    text: &str,
    target: &str,
    timeout: Duration,
) -> Result<Translated, Failure> {
    let target = match target {
        "zh-Hans" => "zh",
        "zh-Hant" => "zh-TW",
        other => other,
    };
    let body = json!({
        "header": {
            "fn": "auto_translation",
            "client_key": "browser-chrome-130.0.0-Windows_10-kwikpaste",
        },
        "type": "plain",
        "model_category": "normal",
        "source": {"lang": "auto", "text_list": [text]},
        "target": {"lang": target},
    });
    let response = send(
        client.post("https://transmart.qq.com/api/imt").json(&body),
        timeout,
    )?;
    parse_transmart(&response, target)
}

/// `target` 是请求里发出的腾讯语种代码。
fn parse_transmart(body: &str, target: &str) -> Result<Translated, Failure> {
    let value: Value = serde_json::from_str(body).map_err(|_| other(body))?;
    if value["header"]["ret_code"].as_str() != Some("succ") {
        let message = value["message"].as_str().unwrap_or(body);
        let kind = if message.contains("language") {
            TranslateFailure::Unsupported
        } else {
            TranslateFailure::Other
        };
        return Err(Failure {
            kind,
            message: brief(message),
        });
    }
    let text = value["auto_translation"][0].as_str().unwrap_or_default();
    if text.is_empty() {
        return Err(other(body));
    }
    Ok(Translated {
        text: text.to_owned(),
        // 原文已是目标语种时，腾讯不返回 `src_lang`（也不返回 `tgt_lang`）。
        source: Some(value["src_lang"].as_str().unwrap_or(target).to_owned()),
        provider: "transmart".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 以下正文都是 2026-11-17 实测录下来的。
    const VOLC_OK: &str = r#"{"translation":"第一行。\n第二行。","detected_language":"en","probability":1,"base_resp":{"status_code":0,"status_message":""}}"#;
    const VOLC_EMPTY: &str = r#"{"translation":"","detected_language":"not_lang","probability":1,"base_resp":{"status_code":0,"status_message":""}}"#;
    const TRANSMART_OK: &str = r#"{"header":{"type":"auto_translation","ret_code":"succ","time_cost":230.0,"request_id":"c177a354e28711f1ba770f149b5e1739"},"auto_translation":["剪贴板管理器保存您复制的所有内容。"],"src_lang":"en","tgt_lang":"zh"}"#;
    const TRANSMART_ERROR: &str = r#"{"header":{"type":"auto_translation","ret_code":"error","time_cost":0.0,"request_id":"c3378b6fe28711f1824d20d2eac3cd5a"},"message":"Unrecognized target language: xx"}"#;
    // 2026-11-18 实测：原文已是目标语种（en → en）时没有 `src_lang`。
    const TRANSMART_SAME: &str = r#"{"header":{"type":"auto_translation","ret_code":"succ","time_cost":5.0,"request_id":"c19a910ee32111f19b52d198e8604208"},"auto_translation":["Hello world"]}"#;

    // 2026-11-24 实测。
    const GOOGLE_OK: &str = r#"[["第一行。它有<b>标签</b>和&符号。\n第二行在这里。","en"]]"#;
    const BING_OK: &str = r#"[{"translations":[{"text":"你好，世界。你好吗？","to":"zh-Hans","transliteration":{"text":"Nǐ hǎo, shìjiè. Nǐ hǎo ma?","script":"Latn"}}],"usedLLM":true,"detectedLanguage":{"language":"en"}}]"#;
    const BING_PAGE: &str = r#"<div id="rich_tta" data-iid="translator.5023"></div><script>_G={IG:"32F82020998242DE9BF6FC21A8534309",EF:{}};var params_AbusePreventionHelper = [1795491146726,"w56pFS3ZY_MJS-RProo6lwPg-KL-2IRN",3600000];</script>"#;

    fn failed(kind: TranslateFailure) -> Failure {
        Failure {
            kind,
            message: "test".into(),
        }
    }

    #[test]
    fn server_failures_are_distinct_from_client_errors_and_throttling() {
        assert_eq!(failure_kind(429, false), TranslateFailure::RateLimited);
        assert_eq!(failure_kind(400, false), TranslateFailure::Other);
        assert_eq!(failure_kind(503, true), TranslateFailure::Other);
        for code in [500, 502, 503, 504] {
            assert_eq!(failure_kind(code, false), TranslateFailure::Network);
        }
    }

    #[test]
    fn transient_network_failure_recovers_without_contacting_other_services() {
        let mut services = ScreenshotServices::default();
        let mut attempts = vec![];
        services
            .automatic(Instant::now(), |provider, timeout| {
                assert_eq!(provider, FreeService::Volc);
                attempts.push(timeout.as_millis());
                if attempts.len() == 1 {
                    return Err(failed(failure_kind(500, false)));
                }
                parse_volc(VOLC_OK)
            })
            .unwrap();
        assert_eq!(attempts, [850, 1000]);
    }

    #[test]
    fn screenshots_skip_failed_routes_then_retry_in_order() {
        use FreeService::*;
        let mut services = ScreenshotServices::default();
        let start = Instant::now();
        let mut calls = Vec::new();
        for seconds in [0, 2, 25, 65] {
            let mut timed = Duration::ZERO;
            services
                .automatic(start + Duration::from_secs(seconds), |provider, timeout| {
                    if provider != Microsoft {
                        timed += timeout;
                    } else {
                        assert!(timeout <= Duration::from_millis(5500));
                    }
                    calls.push(provider);
                    match provider {
                        Volc if seconds == 0 => Err(failed(TranslateFailure::Network)),
                        Transmart => Err(failed(TranslateFailure::RateLimited)),
                        _ => parse_volc(VOLC_OK),
                    }
                })
                .unwrap();
            assert!(timed <= Duration::from_millis(2850));
        }
        assert_eq!(
            calls,
            [Volc, Volc, Transmart, Microsoft, Microsoft, Volc, Volc]
        );
    }

    #[test]
    fn throttled_services_are_not_probed_during_a_network_outage() {
        let mut services = ScreenshotServices::default();
        let start = Instant::now();
        let _ = services.automatic(start, |provider, _| {
            Err(failed(if provider == FreeService::Microsoft {
                TranslateFailure::Network
            } else {
                TranslateFailure::RateLimited
            }))
        });
        let mut tried = vec![];
        let _ = services.automatic(start, |provider, _| {
            tried.push(provider);
            Err(failed(TranslateFailure::RateLimited))
        });
        assert_eq!(tried, [FreeService::Microsoft]);
        let result = services.automatic(start, |_, _| panic!("still rate limited"));
        assert_eq!(result.unwrap_err().kind, TranslateFailure::RateLimited);
    }

    #[test]
    fn parses_google_and_bing_responses() {
        let done = parse_google(GOOGLE_OK).unwrap();
        assert_eq!(
            done.text,
            "第一行。它有<b>标签</b>和&符号。\n第二行在这里。"
        );
        assert_eq!(done.source.as_deref(), Some("en"));
        assert_eq!(done.provider, "google");
        // 被限流时谷歌回一个 HTML 页面。
        assert!(parse_google("<html><title>Sorry...</title></html>").is_err());

        let done = parse_bing(BING_OK).unwrap();
        assert_eq!(done.text, "你好，世界。你好吗？");
        assert_eq!(done.source.as_deref(), Some("en"));
        assert_eq!(done.provider, "microsoft");
        assert!(parse_bing(r#"{"statusCode":205}"#).is_err());

        let session = parse_bing_page(BING_PAGE, "https://cn.bing.com".into()).unwrap();
        assert_eq!(session.ig, "32F82020998242DE9BF6FC21A8534309");
        assert_eq!(session.iid, "translator.5023");
        assert_eq!(session.key, "1795491146726");
        assert_eq!(session.token, "w56pFS3ZY_MJS-RProo6lwPg-KL-2IRN");
        assert!(parse_bing_page("<html></html>", String::new()).is_none());
    }

    #[test]
    fn parses_volc_responses() {
        let done = parse_volc(VOLC_OK).unwrap();
        assert_eq!(done.text, "第一行。\n第二行。");
        assert_eq!(done.source.as_deref(), Some("en"));
        assert_eq!(done.provider, "volc");
        // 空译文算失败，好让下一家接手；纯文本的 400 正文也是。
        assert_eq!(
            parse_volc(VOLC_EMPTY).unwrap_err().kind,
            TranslateFailure::Other
        );
        assert_eq!(
            parse_volc("Bad Request").unwrap_err().kind,
            TranslateFailure::Other
        );
    }

    #[test]
    fn parses_transmart_responses() {
        let done = parse_transmart(TRANSMART_OK, "zh").unwrap();
        assert_eq!(done.text, "剪贴板管理器保存您复制的所有内容。");
        assert_eq!(done.source.as_deref(), Some("en"));
        assert_eq!(done.provider, "transmart");
        let same = parse_transmart(TRANSMART_SAME, "en").unwrap();
        assert_eq!(same.source.as_deref(), Some("en"));
        let failure = parse_transmart(TRANSMART_ERROR, "xx").unwrap_err();
        assert_eq!(failure.kind, TranslateFailure::Unsupported);
        assert_eq!(failure.message, "Unrecognized target language: xx");
    }

    /// 发布前探测：`cargo test -p kwikpaste-ext-translate -- --ignored`。
    #[test]
    #[ignore = "calls the real translation service"]
    fn live_transmart() {
        let done = transmart(
            &Client::new(),
            "The clipboard manager keeps everything you copy.",
            "zh-Hans",
            TIMEOUT,
        )
        .unwrap();
        assert_eq!(done.source.as_deref(), Some("en"));
        assert!(!done.text.is_empty());
    }

    /// 两次调用：第二次用缓存的会话。
    #[test]
    #[ignore = "calls the real translation service"]
    fn live_microsoft() {
        let client = Client::new();
        for text in [
            "The clipboard manager keeps everything you copy.",
            "Second line.
Third line.",
        ] {
            let done = microsoft(&client, text, "zh-Hans", TIMEOUT).unwrap();
            assert_eq!(done.source.as_deref(), Some("en"));
            assert!(!done.text.is_empty());
        }
    }

    /// 国内直连连不上，要走代理。
    #[test]
    #[ignore = "calls the real translation service"]
    fn live_google() {
        let done = google(
            &Client::new(),
            "The clipboard manager keeps everything you copy.",
            "zh-Hans",
        )
        .unwrap();
        assert_eq!(done.source.as_deref(), Some("en"));
        assert!(!done.text.is_empty());
    }
}
