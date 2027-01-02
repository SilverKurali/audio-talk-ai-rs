use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

use crate::util::{BackgroundTask, CompletionLatch, ensure_rustls_crypto_provider};
use crate::wav::{
    MAX_BATCH_PCM_BYTES, is_loopback_url, normalize_iso639_lang, pcm16_to_wav, silent_test_wav,
    strip_url_query, truncate_utf8,
};

pub const DEEPGRAM_DEFAULT_URL: &str = "https://api.deepgram.com/v1/listen";
pub const DEEPGRAM_DEFAULT_MODEL: &str = "nova-3";

const PROVIDER_DEEPGRAM: &str = "deepgram";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 3_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const TEST_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_KEYTERMS: usize = 32;
const MAX_ERROR_SNIPPET_CHARS: usize = 240;

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "Deepgram Nova-3".to_string(),
        is_streaming: false,
        verification_badge: "按官方协议实现 · 录完转写".to_string(),
        category: ProviderCategory::GlobalCloud,
        console_url: "https://console.deepgram.com/".to_string(),
        fields: vec![
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                help: "Deepgram API Key（使用 Authorization: Token 认证；本地回环可留空）"
                    .to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "base_url".to_string(),
                label: "接口地址（Base URL）".to_string(),
                help: "默认 https://api.deepgram.com/v1/listen".to_string(),
                field_type: FieldType::Text,
                default: DEEPGRAM_DEFAULT_URL.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "model".to_string(),
                label: "模型名".to_string(),
                help: "默认 nova-3".to_string(),
                field_type: FieldType::Text,
                default: DEEPGRAM_DEFAULT_MODEL.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "auth_header".to_string(),
                label: "自定义认证头（可选）".to_string(),
                help: "留空使用 Authorization".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "auth_prefix".to_string(),
                label: "认证头前缀（可选）".to_string(),
                help: "默认 Authorization 使用 \"Token \"；自定义认证头默认无前缀".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "allow_empty_key".to_string(),
                label: "允许非回环地址留空 API Key".to_string(),
                help: "仅在无鉴权的内网兼容网关下开启".to_string(),
                field_type: FieldType::Select,
                default: "false".to_string(),
                options: vec!["false".to_string(), "true".to_string()],
                labels: vec!["关闭".to_string(), "开启".to_string()],
                secret: false,
            },
        ],
    }
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let resolved = ResolvedConfig::from_cfg(&cfg)?;
    let http = build_http_client(resolved.timeout)?;
    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(DeepgramClient {
        common,
        cfg: resolved,
        http,
        pcm_buf: Mutex::new(Vec::new()),
        overflowed: AtomicBool::new(false),
        started: AtomicBool::new(false),
        last_text: Arc::new(Mutex::new(String::new())),
        last_err: Arc::new(Mutex::new(None)),
        results_tx,
        latch: CompletionLatch::new(),
        cancel: CancellationToken::new(),
        bg_task: BackgroundTask::new(),
    }))
}

/// Sends a 0.5-second 16 kHz silent WAV probe to verify Deepgram endpoint reachability and auth.
pub async fn test_deepgram_connection(cfg: &BTreeMap<String, String>) -> Result<String, AsrError> {
    let resolved = ResolvedConfig::from_cfg(cfg)?;
    let http = build_http_client(TEST_CONNECTION_TIMEOUT)?;
    let wav = silent_test_wav();
    let started = Instant::now();
    let _text = send_listen_request(&http, &resolved, &AsrCommon::default(), wav).await?;
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(format!(
        "连接成功 ({latency_ms} ms，模型：{}，端点：{})",
        resolved.model,
        strip_url_query(&resolved.endpoint)
    ))
}

#[derive(Clone)]
struct ResolvedConfig {
    endpoint: String,
    model: String,
    auth: Option<(HeaderName, HeaderValue)>,
    timeout: Duration,
    fallback_lang: String,
}

impl ResolvedConfig {
    fn from_cfg(cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let raw_url = non_empty_trimmed(cfg, "base_url")
            .or_else(|| non_empty_trimmed(cfg, "endpoint"))
            .unwrap_or(DEEPGRAM_DEFAULT_URL);
        let parsed = Url::parse(raw_url).map_err(|e| {
            AsrError::Config(format!(
                "invalid endpoint URL {:?}: {e}",
                strip_url_query(raw_url)
            ))
        })?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(AsrError::Config(format!(
                "unsupported endpoint URL scheme {:?}: expected http or https",
                parsed.scheme()
            )));
        }
        let endpoint = parsed.to_string();

        let model = non_empty_trimmed(cfg, "model")
            .unwrap_or(DEEPGRAM_DEFAULT_MODEL)
            .to_string();

        let api_key = cfg
            .get("api_key")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let allow_empty_key = cfg
            .get("allow_empty_key")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

        if api_key.is_empty() && !is_loopback_url(&endpoint) && !allow_empty_key {
            return Err(AsrError::Config(format!(
                "{PROVIDER_DEEPGRAM}: 请填写 API Key（本地回环地址 localhost/127.0.0.1 可留空）"
            )));
        }

        let auth = if api_key.is_empty() {
            None
        } else {
            let header_name_raw = non_empty_trimmed(cfg, "auth_header").unwrap_or("Authorization");
            let header_name = HeaderName::from_bytes(header_name_raw.as_bytes()).map_err(|e| {
                AsrError::Config(format!(
                    "{PROVIDER_DEEPGRAM}: invalid auth_header {header_name_raw:?}: {e}"
                ))
            })?;
            let prefix = match cfg.get("auth_prefix") {
                Some(explicit) => explicit.as_str(),
                None if header_name_raw.eq_ignore_ascii_case("authorization") => "Token ",
                None => "",
            };
            let header_value_str = format!("{prefix}{api_key}");
            let header_value = HeaderValue::from_str(&header_value_str).map_err(|e| {
                AsrError::Config(format!(
                    "{PROVIDER_DEEPGRAM}: invalid auth header value for {header_name_raw:?}: {e}"
                ))
            })?;
            Some((header_name, header_value))
        };

        let timeout_ms = cfg
            .get("timeout_ms")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(|ms| ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS))
            .unwrap_or(DEFAULT_TIMEOUT_MS);

        let fallback_lang = non_empty_trimmed(cfg, "lang")
            .or_else(|| non_empty_trimmed(cfg, "language"))
            .unwrap_or_default()
            .to_string();

        Ok(Self {
            endpoint,
            model,
            auth,
            timeout: Duration::from_millis(timeout_ms),
            fallback_lang,
        })
    }
}

fn non_empty_trimmed<'a>(cfg: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    cfg.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn build_request_url(cfg: &ResolvedConfig, common: &AsrCommon) -> Result<String, AsrError> {
    let mut url = Url::parse(&cfg.endpoint).map_err(|e| {
        AsrError::Config(format!(
            "invalid endpoint URL {:?}: {e}",
            strip_url_query(&cfg.endpoint)
        ))
    })?;
    let existing_keys: HashSet<String> = url
        .query_pairs()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();

    let raw_lang = if !common.language.trim().is_empty() {
        common.language.as_str()
    } else {
        cfg.fallback_lang.as_str()
    };
    let lang = normalize_iso639_lang(raw_lang);

    let mut seen_terms = HashSet::new();
    let mut keyterms = Vec::new();
    for raw in &common.hotwords {
        let term = raw.trim();
        if term.is_empty() || !seen_terms.insert(term.to_string()) {
            continue;
        }
        keyterms.push(term.to_string());
        if keyterms.len() >= MAX_KEYTERMS {
            break;
        }
    }

    {
        let mut qp = url.query_pairs_mut();
        if !existing_keys.contains("model") {
            qp.append_pair("model", &cfg.model);
        }
        if !existing_keys.contains("smart_format") {
            qp.append_pair("smart_format", "true");
        }
        if !existing_keys.contains("language") && !lang.is_empty() && lang != "auto" {
            qp.append_pair("language", &lang);
        }
        for term in &keyterms {
            qp.append_pair("keyterm", term);
        }
    }

    Ok(url.to_string())
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, AsrError> {
    ensure_rustls_crypto_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| AsrError::Network(format!("build HTTP client: {e}")))
}

async fn send_listen_request(
    http: &reqwest::Client,
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    wav_bytes: Vec<u8>,
) -> Result<String, AsrError> {
    let url = build_request_url(cfg, common)?;
    let mut req = http
        .post(&url)
        .header(CONTENT_TYPE, "audio/wav")
        .body(wav_bytes);
    if let Some((ref name, ref value)) = cfg.auth {
        req = req.header(name.clone(), value.clone());
    }

    let resp = req.send().await.map_err(|e| {
        let safe_err = e.without_url();
        if safe_err.is_timeout() {
            AsrError::Timeout(format!("{PROVIDER_DEEPGRAM}: request timed out: {safe_err}"))
        } else {
            AsrError::Network(format!("{PROVIDER_DEEPGRAM}: request failed: {safe_err}"))
        }
    })?;

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = read_body_capped(resp, MAX_RESPONSE_BYTES, status).await?;

    if !status.is_success() {
        let code = status.as_u16();
        let flat = String::from_utf8_lossy(&body)
            .replace(['\r', '\n'], " ")
            .trim()
            .to_string();
        let snippet = truncate_utf8(&flat, MAX_ERROR_SNIPPET_CHARS);
        let msg = format!("{PROVIDER_DEEPGRAM}: HTTP {code}: {snippet}");
        return if code == 401 || code == 403 {
            Err(AsrError::Auth(msg))
        } else if code == 404 {
            Err(AsrError::Network(format!(
                "{PROVIDER_DEEPGRAM}: HTTP 404（请检查接口地址或模型名）：{snippet}"
            )))
        } else {
            Err(AsrError::Network(msg))
        };
    }

    parse_listen_response(&body, &content_type)
}

async fn read_body_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
    status: reqwest::StatusCode,
) -> Result<Vec<u8>, AsrError> {
    let status_suffix = if status.is_success() {
        String::new()
    } else {
        format!(" (HTTP {})", status.as_u16())
    };
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(AsrError::Protocol(format!(
            "HTTP response body too large ({len} > {max_bytes} bytes){status_suffix}"
        )));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AsrError::Network(format!("read HTTP response body: {}", e.without_url())))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AsrError::Protocol(format!(
                "HTTP response body exceeded {max_bytes} bytes{status_suffix}"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn parse_listen_response(body: &[u8], content_type: &str) -> Result<String, AsrError> {
    let raw = String::from_utf8_lossy(body);
    let trimmed = raw.trim();
    if content_type
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("text/html")
    {
        let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        return Err(AsrError::Protocol(format!(
            "{PROVIDER_DEEPGRAM}: unexpected HTML response instead of JSON: {snippet}"
        )));
    }

    let value: Value = serde_json::from_str(trimmed).map_err(|e| {
        let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        AsrError::Protocol(format!(
            "{PROVIDER_DEEPGRAM}: invalid JSON response ({e}): {snippet}"
        ))
    })?;

    match value.pointer("/results/channels/0/alternatives/0/transcript") {
        Some(Value::String(s)) => Ok(s.trim().to_string()),
        Some(Value::Null) => Ok(String::new()),
        _ => {
            let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
            Err(AsrError::Protocol(format!(
                "{PROVIDER_DEEPGRAM}: missing results.channels[0].alternatives[0].transcript: {snippet}"
            )))
        }
    }
}

struct LatchGuard(CompletionLatch);

impl Drop for LatchGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

struct DeepgramClient {
    common: AsrCommon,
    cfg: ResolvedConfig,
    http: reqwest::Client,
    pcm_buf: Mutex<Vec<u8>>,
    overflowed: AtomicBool,
    started: AtomicBool,
    last_text: Arc<Mutex<String>>,
    last_err: Arc<Mutex<Option<AsrError>>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    cancel: CancellationToken,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for DeepgramClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        info!(
            provider = PROVIDER_DEEPGRAM,
            endpoint = %strip_url_query(&self.cfg.endpoint),
            model = %self.cfg.model,
            "deepgram ASR client ready"
        );
        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }

        let overflow_err = {
            let mut buf = self.pcm_buf.lock().unwrap();
            if self.overflowed.load(Ordering::SeqCst)
                || buf.len().saturating_add(pcm.len()) > MAX_BATCH_PCM_BYTES
            {
                self.overflowed.store(true, Ordering::SeqCst);
                buf.clear();
                Some(AsrError::Protocol(format!(
                    "{PROVIDER_DEEPGRAM}: audio payload exceeds max batch size ({MAX_BATCH_PCM_BYTES} bytes)"
                )))
            } else {
                buf.extend_from_slice(pcm);
                None
            }
        };

        if !is_last {
            return match overflow_err {
                Some(err) => Err(err),
                None => Ok(()),
            };
        }

        if self.started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let pcm_all = std::mem::take(&mut *self.pcm_buf.lock().unwrap());
        if let Some(err) = overflow_err {
            *self.last_err.lock().unwrap() = Some(err.clone());
            let _ = self.results_tx.send(AsrResult {
                text: String::new(),
                is_final: true,
                error: Some(err.to_string()),
            });
            self.latch.mark_done();
            return Err(err);
        }

        if pcm_all.is_empty() {
            self.latch.mark_done();
            return Ok(());
        }

        let http = self.http.clone();
        let cfg = self.cfg.clone();
        let common = self.common.clone();
        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch);
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    debug!(provider = PROVIDER_DEEPGRAM, "deepgram upload canceled");
                    None
                }
                res = async {
                    let wav = {
                        let w = pcm16_to_wav(&pcm_all, 16_000, 1)?;
                        drop(pcm_all);
                        w
                    };
                    send_listen_request(&http, &cfg, &common, wav).await
                } => Some(res),
            };

            match outcome {
                Some(Ok(text)) if !cancel.is_cancelled() => {
                    if !text.is_empty() {
                        *last_text.lock().unwrap() = text.clone();
                        let _ = results_tx.send(AsrResult {
                            text,
                            is_final: true,
                            error: None,
                        });
                    }
                }
                Some(Err(err)) if !cancel.is_cancelled() => {
                    *last_err.lock().unwrap() = Some(err.clone());
                    let _ = results_tx.send(AsrResult {
                        text: String::new(),
                        is_final: true,
                        error: Some(err.to_string()),
                    });
                }
                None | Some(Ok(_)) | Some(Err(_)) => {}
            }
        });
        self.bg_task.set(handle);
        Ok(())
    }

    fn results(&self) -> broadcast::Receiver<AsrResult> {
        self.results_tx.subscribe()
    }

    async fn wait_final(&self) -> Result<(), AsrError> {
        self.latch.wait().await;
        if let Some(err) = self.last_err.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }

    fn last_text(&self) -> String {
        self.last_text.lock().unwrap().clone()
    }

    async fn close(&self) -> Result<(), AsrError> {
        self.cancel.cancel();
        self.bg_task.abort();
        self.pcm_buf.lock().unwrap().clear();
        self.latch.mark_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    struct CapturedRequest {
        method_path: String,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    }

    async fn spawn_mock_http_server(
        status_line: &str,
        content_type: &str,
        resp_body: &[u8],
    ) -> (String, tokio::task::JoinHandle<CapturedRequest>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let status_line = status_line.to_string();
        let content_type = content_type.to_string();
        let resp_body = resp_body.to_vec();

        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "unexpected EOF reading HTTP headers");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let mut lines = header_text.lines();
            let method_path = lines.next().unwrap_or_default().trim().to_string();
            let mut headers = BTreeMap::new();
            let mut content_length = 0usize;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_string();
                    if key == "content-length" {
                        content_length = val.parse().unwrap_or(0);
                    }
                    headers.insert(key, val);
                }
            }
            while buf.len() < header_end + content_length {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "unexpected EOF reading HTTP body");
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = buf[header_end..header_end + content_length].to_vec();

            let resp_head = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp_body.len()
            );
            let _ = sock.write_all(resp_head.as_bytes()).await;
            let _ = sock.write_all(&resp_body).await;
            CapturedRequest {
                method_path,
                headers,
                body,
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn deepgram_posts_wav_with_token_auth_query_params_and_parses_transcript() {
        let resp = serde_json::json!({
            "results": {
                "channels": [{
                    "alternatives": [{
                        "transcript": "  Hello Deepgram Nova-3!  "
                    }]
                }]
            }
        })
        .to_string()
        .into_bytes();
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", &resp).await;

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "dg-secret-key".to_string());
        cfg.insert("base_url".to_string(), format!("{base}/v1/listen"));
        let common = AsrCommon {
            language: "en-US".to_string(),
            hotwords: vec!["Koe".to_string(), "Wayland".to_string(), "Koe".to_string()],
            ..Default::default()
        };

        let client = create(common, cfg).expect("create deepgram");
        let mut rx = client.results();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 320], false).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), client.send_audio(&[1u8; 320], true))
            .await
            .expect("send_audio(is_last=true) must return promptly")
            .unwrap();
        client.wait_final().await.unwrap();

        let req = server.await.unwrap();
        assert!(req.method_path.starts_with("POST /v1/listen?"), "{}", req.method_path);
        let parsed = Url::parse(&format!(
            "http://localhost{}",
            req.method_path
                .split_whitespace()
                .nth(1)
                .unwrap()
        ))
        .unwrap();
        let qp: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
        assert!(qp.contains(&("model".to_string(), "nova-3".to_string())));
        assert!(qp.contains(&("smart_format".to_string(), "true".to_string())));
        assert!(qp.contains(&("language".to_string(), "en".to_string())));
        assert!(qp.contains(&("keyterm".to_string(), "Koe".to_string())));
        assert!(qp.contains(&("keyterm".to_string(), "Wayland".to_string())));
        assert_eq!(qp.iter().filter(|(k, _)| k == "keyterm").count(), 2);

        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Token dg-secret-key")
        );
        assert_eq!(
            req.headers.get("content-type").map(String::as_str),
            Some("audio/wav")
        );
        assert_eq!(&req.body[0..4], b"RIFF");
        assert_eq!(&req.body[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(req.body[40..44].try_into().unwrap()), 640);

        assert_eq!(client.last_text(), "Hello Deepgram Nova-3!");
        let evt = rx.try_recv().unwrap();
        assert!(evt.is_final);
        assert_eq!(evt.text, "Hello Deepgram Nova-3!");
        client.close().await.unwrap();
    }

    #[tokio::test]
    async fn deepgram_test_connection_handles_200_and_401_and_keyterm_cap() {
        // Auto language omitted and keyterms capped at 32.
        let cfg_cap = ResolvedConfig::from_cfg(&BTreeMap::from([(
            "base_url".to_string(),
            "http://127.0.0.1:9000/v1/listen".to_string(),
        )]))
        .unwrap();
        let common_cap = AsrCommon {
            language: "auto".to_string(),
            hotwords: (0..40).map(|i| format!("term{i}")).collect(),
            ..Default::default()
        };
        let url_cap = Url::parse(&build_request_url(&cfg_cap, &common_cap).unwrap()).unwrap();
        assert!(!url_cap.query_pairs().any(|(k, _)| k == "language"));
        assert_eq!(
            url_cap.query_pairs().filter(|(k, _)| k == "keyterm").count(),
            MAX_KEYTERMS
        );

        let ok_body = br#"{"results":{"channels":[{"alternatives":[{"transcript":""}]}]}}"#;
        let (base_ok, server_ok) = spawn_mock_http_server("200 OK", "application/json", ok_body).await;
        let ok_cfg = BTreeMap::from([
            (
                "base_url".to_string(),
                format!("{base_ok}/v1/listen?token=secret-query-value"),
            ),
            ("api_key".to_string(), "dg-ok".to_string()),
        ]);
        let msg = test_deepgram_connection(&ok_cfg).await.expect("200 ok");
        assert!(msg.contains("连接成功"), "unexpected msg: {msg}");
        assert!(
            !msg.contains("secret-query-value"),
            "probe message must strip query string: {msg}"
        );
        let req_ok = server_ok.await.unwrap();
        assert_eq!(u32::from_le_bytes(req_ok.body[40..44].try_into().unwrap()), 16_000);

        // Leading whitespace before text/html content-type is still rejected.
        let html_err = parse_listen_response(b"<html>bad</html>", "  text/html; charset=utf-8")
            .expect_err("HTML response must fail");
        assert!(matches!(html_err, AsrError::Protocol(_)));

        let err_body = br#"{"err_msg":"INVALID_AUTH"}"#;
        let (base_err, server_err) =
            spawn_mock_http_server("401 Unauthorized", "application/json", err_body).await;
        let err_cfg = BTreeMap::from([
            ("base_url".to_string(), format!("{base_err}/v1/listen")),
            ("api_key".to_string(), "dg-bad".to_string()),
        ]);
        let err = test_deepgram_connection(&err_cfg)
            .await
            .expect_err("401 must fail");
        let _ = server_err.await.unwrap();
        assert!(matches!(err, AsrError::Auth(ref m) if m.contains("401")));
    }
}
