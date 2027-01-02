use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::util::{
    BackgroundTask, CompletionLatch, WS_HANDSHAKE_TIMEOUT, WsStream, ensure_rustls_crypto_provider,
};
use crate::wav::{is_loopback_url, normalize_iso639_lang, resample_pcm16_16k_to_24k, truncate_utf8};

pub const OPENAI_REALTIME_DEFAULT_URL: &str = "wss://api.openai.com/v1/realtime?intent=transcription";
pub const OPENAI_REALTIME_DEFAULT_MODEL: &str = "gpt-4o-mini-transcribe";

const OPENAI_BETA_VALUE: &str = "realtime=v1";
const PROBE_EVENT_TIMEOUT: Duration = Duration::from_millis(600);
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_PROMPT_HOTWORDS: usize = 64;
const MAX_PROMPT_CHARS: usize = 240;
const MAX_ERROR_SNIPPET_CHARS: usize = 240;

fn strip_url_query(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        parsed.set_query(None);
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    raw.split(['?', '#']).next().unwrap_or(raw).to_string()
}

async fn send_ws_text_bounded(
    sink: &mut SplitSink<WsStream, Message>,
    context: &str,
    payload: String,
) -> Result<(), AsrError> {
    tokio::time::timeout(WS_WRITE_TIMEOUT, sink.send(Message::Text(payload.into())))
        .await
        .map_err(|_| {
            AsrError::Timeout(format!(
                "{context} timed out after {WS_WRITE_TIMEOUT:?}"
            ))
        })?
        .map_err(|e| AsrError::Network(format!("{context}: {e}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionInitMode {
    TranscriptionSessionUpdate,
    SessionUpdate,
}

impl SessionInitMode {
    fn event_type(self) -> &'static str {
        match self {
            Self::TranscriptionSessionUpdate => "transcription_session.update",
            Self::SessionUpdate => "session.update",
        }
    }
}

/// Validates a WebSocket URL (`ws://` or `wss://`), appends `?intent=transcription` when no query
/// string is supplied, and selects `session.update` when an explicit `model=` query parameter is
/// present while preserving user query strings verbatim.
pub fn normalize_realtime_url(raw: &str) -> Result<(String, SessionInitMode), AsrError> {
    let mut url = Url::parse(raw.trim())
        .map_err(|e| AsrError::Config(format!("invalid websocket URL {raw:?}: {e}")))?;
    if url.scheme() != "ws" && url.scheme() != "wss" {
        return Err(AsrError::Config(format!(
            "unsupported websocket URL scheme {:?}: expected ws or wss",
            url.scheme()
        )));
    }
    if url.query().is_none_or(|q| q.trim().is_empty()) {
        url.set_query(Some("intent=transcription"));
        return Ok((url.to_string(), SessionInitMode::TranscriptionSessionUpdate));
    }
    let has_model_param = url.query_pairs().any(|(k, _)| k == "model");
    let mode = if has_model_param {
        SessionInitMode::SessionUpdate
    } else {
        SessionInitMode::TranscriptionSessionUpdate
    };
    Ok((url.to_string(), mode))
}

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "OpenAI Realtime".to_string(),
        is_streaming: true,
        verification_badge: "通用流式协议".to_string(),
        category: ProviderCategory::Streaming,
        console_url: "https://platform.openai.com/api-keys".to_string(),
        fields: vec![
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                help: "OpenAI 或兼容实时语音服务 API Key（localhost / 127.0.0.1 可留空）"
                    .to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "base_url".to_string(),
                label: "WebSocket 地址（Base URL）".to_string(),
                help: "默认 wss://api.openai.com/v1/realtime?intent=transcription；裸地址会自动补全该参数，含 model= 参数时原样保留".to_string(),
                field_type: FieldType::Text,
                default: OPENAI_REALTIME_DEFAULT_URL.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "model".to_string(),
                label: "模型名".to_string(),
                help: "默认 gpt-4o-mini-transcribe".to_string(),
                field_type: FieldType::Text,
                default: OPENAI_REALTIME_DEFAULT_MODEL.to_string(),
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
                help: "默认 Authorization 使用 \"Bearer \"；自定义认证头默认无前缀".to_string(),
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
    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(OpenAiRealtimeClient {
        common,
        cfg: resolved,
        sink: AsyncMutex::new(None),
        last_text: Arc::new(Mutex::new(String::new())),
        last_err: Arc::new(Mutex::new(None)),
        results_tx,
        latch: CompletionLatch::new(),
        cancel: CancellationToken::new(),
        bg_task: BackgroundTask::new(),
    }))
}

/// Dials the configured WebSocket endpoint, sends the session update frame, and waits briefly
/// (~600 ms) for a session created/updated acknowledgement or an immediate error frame.
pub async fn test_openai_realtime_connection(
    cfg: &BTreeMap<String, String>,
) -> Result<String, AsrError> {
    let resolved = ResolvedConfig::from_cfg(cfg)?;
    let started = Instant::now();
    let ws = connect_realtime_ws(&resolved, WS_HANDSHAKE_TIMEOUT).await?;
    let latency_ms = started.elapsed().as_millis() as u64;

    let (mut sink, mut stream) = ws.split();
    let init_payload = build_session_update_json(
        resolved.session_init_mode,
        &resolved.model,
        &AsrCommon::default(),
        &resolved.fallback_lang,
    );
    if let Err(err) =
        send_ws_text_bounded(&mut sink, "openai-realtime send session init", init_payload).await
    {
        close_ws_sink(&mut sink).await;
        return Err(err);
    }

    let probe_res = tokio::time::timeout(PROBE_EVENT_TIMEOUT, async {
        while let Some(msg_res) = stream.next().await {
            let msg = match msg_res {
                Ok(m) => m,
                Err(err) => {
                    return Err(AsrError::Network(format!(
                        "openai-realtime probe read: {err}"
                    )));
                }
            };
            match msg {
                Message::Text(txt) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&txt) {
                        match value.get("type").and_then(Value::as_str) {
                            Some("error") => {
                                return Err(AsrError::Protocol(format!(
                                    "openai-realtime: {}",
                                    extract_error_message(&value)
                                )));
                            }
                            Some(
                                "transcription_session.created"
                                | "transcription_session.updated"
                                | "session.created"
                                | "session.updated",
                            ) => return Ok(()),
                            _ => {}
                        }
                    }
                }
                Message::Close(frame) => {
                    if let Some(cf) = frame
                        && cf.code != CloseCode::Normal
                    {
                        let reason = cf.reason.trim();
                        let detail = if reason.is_empty() {
                            format!("code={}", u16::from(cf.code))
                        } else {
                            format!("code={} ({reason})", u16::from(cf.code))
                        };
                        return Err(AsrError::Protocol(format!(
                            "openai-realtime closed during probe: {detail}"
                        )));
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    })
    .await;

    close_ws_sink(&mut sink).await;

    match probe_res {
        Ok(Ok(())) | Err(_) => Ok(format!(
            "连接成功 ({latency_ms} ms，模型：{}，端点：{})",
            resolved.model,
            strip_url_query(&resolved.url)
        )),
        Ok(Err(err)) => Err(err),
    }
}

#[derive(Clone)]
struct ResolvedConfig {
    url: String,
    session_init_mode: SessionInitMode,
    model: String,
    auth: Option<(HeaderName, HeaderValue)>,
    fallback_lang: String,
}

impl ResolvedConfig {
    fn from_cfg(cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let raw_url = non_empty_trimmed(cfg, "base_url")
            .or_else(|| non_empty_trimmed(cfg, "endpoint"))
            .unwrap_or(OPENAI_REALTIME_DEFAULT_URL);
        let (url, session_init_mode) = normalize_realtime_url(raw_url)?;

        let model = non_empty_trimmed(cfg, "model")
            .unwrap_or(OPENAI_REALTIME_DEFAULT_MODEL)
            .to_string();

        let api_key = cfg
            .get("api_key")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let allow_empty_key = cfg
            .get("allow_empty_key")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

        if api_key.is_empty() && !is_loopback_url(&url) && !allow_empty_key {
            return Err(AsrError::Config(
                "openai-realtime: 请填写 API Key（本地回环地址 localhost/127.0.0.1 可留空）"
                    .to_string(),
            ));
        }

        let auth = if api_key.is_empty() {
            None
        } else {
            let header_name_raw = non_empty_trimmed(cfg, "auth_header").unwrap_or("Authorization");
            let header_name = HeaderName::from_bytes(header_name_raw.as_bytes()).map_err(|e| {
                AsrError::Config(format!(
                    "openai-realtime: invalid auth_header {header_name_raw:?}: {e}"
                ))
            })?;
            // Preserve explicit `Some("")` prefix so raw tokens work verbatim even on Authorization.
            let prefix = match cfg.get("auth_prefix") {
                Some(explicit) => explicit.as_str(),
                None if header_name_raw.eq_ignore_ascii_case("authorization") => "Bearer ",
                None => "",
            };
            let header_value_str = format!("{prefix}{api_key}");
            let header_value = HeaderValue::from_str(&header_value_str).map_err(|e| {
                AsrError::Config(format!(
                    "openai-realtime: invalid auth header value for {header_name_raw:?}: {e}"
                ))
            })?;
            Some((header_name, header_value))
        };

        let fallback_lang = non_empty_trimmed(cfg, "lang")
            .or_else(|| non_empty_trimmed(cfg, "language"))
            .unwrap_or_default()
            .to_string();

        Ok(Self {
            url,
            session_init_mode,
            model,
            auth,
            fallback_lang,
        })
    }
}

fn non_empty_trimmed<'a>(cfg: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    cfg.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn build_prompt(hotwords: &[String], context_prompt: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    for raw in hotwords {
        let w = raw.trim();
        if w.is_empty() || !seen.insert(w.to_string()) {
            continue;
        }
        parts.push(w.to_string());
        if parts.len() >= MAX_PROMPT_HOTWORDS {
            break;
        }
    }
    let ctx_clean = context_prompt
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !ctx_clean.is_empty() {
        parts.push(ctx_clean);
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join(", ");
    Some(truncate_utf8(&joined, MAX_PROMPT_CHARS))
}

fn build_session_update_json(
    mode: SessionInitMode,
    model: &str,
    common: &AsrCommon,
    fallback_lang: &str,
) -> String {
    let mut transcription = Map::new();
    transcription.insert("model".to_string(), json!(model));

    let raw_lang = if !common.language.trim().is_empty() {
        common.language.as_str()
    } else {
        fallback_lang
    };
    let lang = normalize_iso639_lang(raw_lang);
    if !lang.is_empty() && lang != "auto" {
        transcription.insert("language".to_string(), json!(lang));
    }

    if let Some(prompt) = build_prompt(&common.hotwords, &common.context_prompt) {
        transcription.insert("prompt".to_string(), json!(prompt));
    }

    json!({
        "type": mode.event_type(),
        "session": {
            "input_audio_format": "pcm16",
            "input_audio_transcription": Value::Object(transcription),
            "turn_detection": null,
        }
    })
    .to_string()
}

fn extract_error_message(value: &Value) -> String {
    if let Some(err_val) = value.get("error") {
        if let Some(msg) = err_val.get("message").and_then(Value::as_str)
            && !msg.trim().is_empty()
        {
            return truncate_utf8(&msg.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        }
        if let Some(code) = err_val.get("code").and_then(Value::as_str)
            && !code.trim().is_empty()
        {
            return truncate_utf8(code.trim(), MAX_ERROR_SNIPPET_CHARS);
        }
        if let Some(s) = err_val.as_str()
            && !s.trim().is_empty()
        {
            return truncate_utf8(&s.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        }
    }
    let raw = value.to_string().replace(['\r', '\n'], " ");
    truncate_utf8(&raw, MAX_ERROR_SNIPPET_CHARS)
}

async fn connect_realtime_ws(
    cfg: &ResolvedConfig,
    timeout: Duration,
) -> Result<WsStream, AsrError> {
    ensure_rustls_crypto_provider();
    let mut req = cfg
        .url
        .as_str()
        .into_client_request()
        .map_err(|e| AsrError::Config(format!("invalid websocket URL {:?}: {e}", cfg.url)))?;
    if let Some((ref name, ref value)) = cfg.auth {
        req.headers_mut().insert(name.clone(), value.clone());
    }
    req.headers_mut().insert(
        HeaderName::from_static("openai-beta"),
        HeaderValue::from_static(OPENAI_BETA_VALUE),
    );

    let connect_res = tokio::time::timeout(timeout, connect_async(req))
        .await
        .map_err(|_| {
            AsrError::Timeout(format!(
                "openai-realtime websocket handshake timed out after {timeout:?}"
            ))
        })?;

    match connect_res {
        Ok((stream, _resp)) => Ok(stream),
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            let status = resp.status().as_u16();
            let body = resp
                .body()
                .as_ref()
                .map(|b| {
                    let flat = String::from_utf8_lossy(b)
                        .replace(['\r', '\n'], " ")
                        .trim()
                        .to_string();
                    truncate_utf8(&flat, MAX_ERROR_SNIPPET_CHARS)
                })
                .filter(|s| !s.is_empty());
            let detail = match body {
                Some(b) => format!("openai-realtime: HTTP {status}: {b}"),
                None => format!("openai-realtime: HTTP {status}"),
            };
            if status == 401 || status == 403 {
                Err(AsrError::Auth(detail))
            } else {
                Err(AsrError::Network(detail))
            }
        }
        Err(err) => Err(AsrError::Network(format!(
            "openai-realtime websocket dial: {err}"
        ))),
    }
}

async fn close_ws_sink(sink: &mut SplitSink<WsStream, Message>) {
    let _ = tokio::time::timeout(WS_CLOSE_TIMEOUT, sink.send(Message::Close(None))).await;
    let _ = tokio::time::timeout(WS_CLOSE_TIMEOUT, sink.close()).await;
}

struct LatchGuard(CompletionLatch);

impl Drop for LatchGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

fn handle_server_text(
    text: &str,
    last_text: &Mutex<String>,
    last_err: &Mutex<Option<AsrError>>,
    results_tx: &broadcast::Sender<AsrResult>,
    latch: &CompletionLatch,
) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("conversation.item.input_audio_transcription.delta") => {
            if let Some(delta) = value.get("delta").and_then(Value::as_str)
                && !delta.is_empty()
            {
                let full_text = {
                    let mut guard = last_text.lock().unwrap();
                    guard.push_str(delta);
                    guard.clone()
                };
                let _ = results_tx.send(AsrResult {
                    text: full_text,
                    is_final: false,
                    error: None,
                });
            }
        }
        Some("conversation.item.input_audio_transcription.completed") => {
            let transcript = value
                .get("transcript")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let final_text = {
                let mut guard = last_text.lock().unwrap();
                if !transcript.is_empty() {
                    *guard = transcript.to_string();
                }
                guard.clone()
            };
            if !final_text.is_empty() {
                let _ = results_tx.send(AsrResult {
                    text: final_text,
                    is_final: true,
                    error: None,
                });
            }
            latch.mark_done();
        }
        Some("conversation.item.input_audio_transcription.failed" | "error") => {
            let message = extract_error_message(&value);
            warn!(%message, "openai-realtime server error event");
            let err = AsrError::Protocol(format!("openai-realtime: {message}"));
            *last_err.lock().unwrap() = Some(err.clone());
            let _ = results_tx.send(AsrResult {
                text: String::new(),
                is_final: true,
                error: Some(err.to_string()),
            });
            latch.mark_done();
            return true;
        }
        Some(
            event @ ("transcription_session.created"
            | "transcription_session.updated"
            | "session.created"
            | "session.updated"),
        ) => {
            debug!(event, "openai-realtime session event");
        }
        _ => {}
    }
    false
}

struct OpenAiRealtimeClient {
    common: AsrCommon,
    cfg: ResolvedConfig,
    sink: AsyncMutex<Option<SplitSink<WsStream, Message>>>,
    last_text: Arc<Mutex<String>>,
    last_err: Arc<Mutex<Option<AsrError>>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    cancel: CancellationToken,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for OpenAiRealtimeClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        info!(
            url = %strip_url_query(&self.cfg.url),
            model = %self.cfg.model,
            init_event = self.cfg.session_init_mode.event_type(),
            "connecting to OpenAI Realtime ASR"
        );
        let ws = connect_realtime_ws(&self.cfg, WS_HANDSHAKE_TIMEOUT).await?;
        let (mut sink, mut stream) = ws.split();

        let init_payload = build_session_update_json(
            self.cfg.session_init_mode,
            &self.cfg.model,
            &self.common,
            &self.cfg.fallback_lang,
        );
        if let Err(err) =
            send_ws_text_bounded(&mut sink, "openai-realtime send session init", init_payload)
                .await
        {
            close_ws_sink(&mut sink).await;
            return Err(err);
        }

        {
            let mut guard = self.sink.lock().await;
            if self.cancel.is_cancelled() {
                drop(guard);
                close_ws_sink(&mut sink).await;
                return Err(AsrError::Closed);
            }
            *guard = Some(sink);
        }

        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch.clone());
            loop {
                let msg_res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        debug!("openai-realtime receive loop canceled");
                        break;
                    }
                    next = stream.next() => match next {
                        Some(m) => m,
                        None => break,
                    },
                };
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        debug!("openai-realtime ws read ended: {err}");
                        break;
                    }
                };
                match msg {
                    Message::Text(txt) => {
                        if handle_server_text(&txt, &last_text, &last_err, &results_tx, &latch) {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        self.bg_task.set(handle);

        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        let mut guard = self.sink.lock().await;
        let Some(sink) = guard.as_mut() else {
            return Err(AsrError::Closed);
        };

        if !pcm.is_empty() {
            let resampled = resample_pcm16_16k_to_24k(pcm);
            if !resampled.is_empty() {
                let append_payload = json!({
                    "type": "input_audio_buffer.append",
                    "audio": BASE64_STANDARD.encode(&resampled),
                })
                .to_string();
                send_ws_text_bounded(sink, "openai-realtime send audio", append_payload).await?;
            }
        }

        if is_last {
            let commit_payload = json!({ "type": "input_audio_buffer.commit" }).to_string();
            send_ws_text_bounded(sink, "openai-realtime send commit", commit_payload).await?;
        }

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
        let mut guard = self.sink.lock().await;
        if let Some(mut sink) = guard.take() {
            close_ws_sink(&mut sink).await;
        }
        self.latch.mark_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    use super::*;

    #[test]
    fn realtime_url_normalization_appends_intent_transcription_and_preserves_custom_model_query() {
        let (url, mode) = normalize_realtime_url("wss://api.openai.com/v1/realtime").unwrap();
        assert_eq!(url, "wss://api.openai.com/v1/realtime?intent=transcription");
        assert_eq!(mode, SessionInitMode::TranscriptionSessionUpdate);

        let (url, mode) =
            normalize_realtime_url("wss://api.openai.com/v1/realtime?intent=transcription")
                .unwrap();
        assert_eq!(url, "wss://api.openai.com/v1/realtime?intent=transcription");
        assert_eq!(mode, SessionInitMode::TranscriptionSessionUpdate);

        let (url, mode) =
            normalize_realtime_url("ws://127.0.0.1:8080/v1/realtime?model=custom").unwrap();
        assert_eq!(url, "ws://127.0.0.1:8080/v1/realtime?model=custom");
        assert_eq!(mode, SessionInitMode::SessionUpdate);

        let (url, mode) =
            normalize_realtime_url("wss://example.com/v1/realtime?a=1&model=custom-m&b=2").unwrap();
        assert_eq!(url, "wss://example.com/v1/realtime?a=1&model=custom-m&b=2");
        assert_eq!(mode, SessionInitMode::SessionUpdate);

        let (url, mode) =
            normalize_realtime_url("wss://example.com/v1/realtime?tenant=acme").unwrap();
        assert_eq!(url, "wss://example.com/v1/realtime?tenant=acme");
        assert_eq!(mode, SessionInitMode::TranscriptionSessionUpdate);

        assert!(matches!(
            normalize_realtime_url("https://api.openai.com/v1/realtime"),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            normalize_realtime_url("http://127.0.0.1:8080/v1/realtime"),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            normalize_realtime_url("not a url"),
            Err(AsrError::Config(_))
        ));

        let m = meta();
        assert!(m.is_streaming);
        assert_eq!(m.verification_badge, "通用流式协议");
        assert_eq!(m.display_name, "OpenAI Realtime");

        // Non-loopback requires api_key unless allow_empty_key=true.
        assert!(matches!(
            create(AsrCommon::default(), BTreeMap::new()),
            Err(AsrError::Config(_))
        ));
        let mut allow_empty = BTreeMap::new();
        allow_empty.insert("allow_empty_key".to_string(), "true".to_string());
        assert!(create(AsrCommon::default(), allow_empty).is_ok());

        // Loopback allows empty api_key.
        let mut loopback = BTreeMap::new();
        loopback.insert(
            "endpoint".to_string(),
            "ws://127.0.0.1:9999/v1/realtime".to_string(),
        );
        assert!(create(AsrCommon::default(), loopback).is_ok());
    }

    #[tokio::test]
    async fn realtime_streams_resampled_audio_delivers_partial_deltas_and_final() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut captured_uri = String::new();
            let mut captured_auth = String::new();
            let mut captured_beta = String::new();

            #[allow(clippy::result_large_err)]
            let ws = accept_hdr_async(sock, |req: &Request, resp: Response| {
                captured_uri = req.uri().to_string();
                captured_auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                captured_beta = req
                    .headers()
                    .get("openai-beta")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                Ok(resp)
            })
            .await
            .expect("accept_hdr_async");

            assert_eq!(captured_uri, "/v1/realtime?intent=transcription");
            assert_eq!(captured_auth, "Bearer sk-rt-test");
            assert_eq!(captured_beta, "realtime=v1");

            let (mut sink, mut stream) = ws.split();

            // 1. transcription_session.update
            let init_msg = match stream.next().await.unwrap().unwrap() {
                Message::Text(txt) => serde_json::from_str::<Value>(&txt).unwrap(),
                other => panic!("expected text init frame, got {other:?}"),
            };
            assert_eq!(init_msg["type"], "transcription_session.update");
            assert_eq!(init_msg["session"]["input_audio_format"], "pcm16");
            assert_eq!(
                init_msg["session"]["input_audio_transcription"]["model"],
                "gpt-4o-mini-transcribe"
            );
            assert_eq!(
                init_msg["session"]["input_audio_transcription"]["language"],
                "zh"
            );
            assert_eq!(
                init_msg["session"]["input_audio_transcription"]["prompt"],
                "Koe, Wayland, 桌面听写"
            );
            assert!(init_msg["session"]["turn_detection"].is_null());

            // 2. First audio chunk: 320 bytes (160 samples @ 16k) -> 480 bytes (240 samples @ 24k)
            let append1 = match stream.next().await.unwrap().unwrap() {
                Message::Text(txt) => serde_json::from_str::<Value>(&txt).unwrap(),
                other => panic!("expected text append1 frame, got {other:?}"),
            };
            assert_eq!(append1["type"], "input_audio_buffer.append");
            let decoded1 = BASE64_STANDARD
                .decode(append1["audio"].as_str().unwrap())
                .unwrap();
            assert_eq!(decoded1.len(), 480);

            // 3. Second audio chunk
            let append2 = match stream.next().await.unwrap().unwrap() {
                Message::Text(txt) => serde_json::from_str::<Value>(&txt).unwrap(),
                other => panic!("expected text append2 frame, got {other:?}"),
            };
            assert_eq!(append2["type"], "input_audio_buffer.append");
            let decoded2 = BASE64_STANDARD
                .decode(append2["audio"].as_str().unwrap())
                .unwrap();
            assert_eq!(decoded2.len(), 480);

            // 4. Commit frame after is_last = true
            let commit = match stream.next().await.unwrap().unwrap() {
                Message::Text(txt) => serde_json::from_str::<Value>(&txt).unwrap(),
                other => panic!("expected text commit frame, got {other:?}"),
            };
            assert_eq!(commit["type"], "input_audio_buffer.commit");

            // 5. Push deltas + completed transcript
            for payload in [
                serde_json::json!({
                    "type": "conversation.item.input_audio_transcription.delta",
                    "delta": "你"
                }),
                serde_json::json!({
                    "type": "conversation.item.input_audio_transcription.delta",
                    "delta": "好"
                }),
                serde_json::json!({
                    "type": "conversation.item.input_audio_transcription.completed",
                    "transcript": "你好！"
                }),
            ] {
                sink.send(Message::Text(payload.to_string().into()))
                    .await
                    .unwrap();
            }

            // Wait briefly for client close frame.
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "sk-rt-test".to_string());
        cfg.insert("base_url".to_string(), format!("ws://{addr}/v1/realtime"));

        let common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Koe".to_string(), "Wayland".to_string(), "Koe".to_string()],
            context_prompt: "桌面听写".to_string(),
            ..Default::default()
        };

        let client = create(common, cfg).expect("create");
        let mut rx = client.results();
        client.connect().await.expect("connect");

        let pcm = vec![0u8; 320];
        client.send_audio(&pcm, false).await.expect("chunk 1");
        client.send_audio(&pcm, true).await.expect("chunk 2");

        let r1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("delta 1 timeout")
            .unwrap();
        assert_eq!(r1.text, "你");
        assert!(!r1.is_final);
        assert!(r1.error.is_none());

        let r2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("delta 2 timeout")
            .unwrap();
        assert_eq!(r2.text, "你好");
        assert!(!r2.is_final);
        assert!(r2.error.is_none());

        let r3 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("completed timeout")
            .unwrap();
        assert_eq!(r3.text, "你好！");
        assert!(r3.is_final);
        assert!(r3.error.is_none());

        tokio::time::timeout(Duration::from_secs(2), client.wait_final())
            .await
            .expect("wait_final timeout")
            .expect("wait_final ok");
        assert_eq!(client.last_text(), "你好！");

        client.close().await.expect("close");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn realtime_model_query_uses_session_update_and_custom_auth_header() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut captured_uri = String::new();
            let mut captured_custom_auth = String::new();
            let mut captured_beta = String::new();

            #[allow(clippy::result_large_err)]
            let ws = accept_hdr_async(sock, |req: &Request, resp: Response| {
                captured_uri = req.uri().to_string();
                captured_custom_auth = req
                    .headers()
                    .get("api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                captured_beta = req
                    .headers()
                    .get("openai-beta")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                Ok(resp)
            })
            .await
            .unwrap();

            assert_eq!(captured_uri, "/v1/realtime?model=custom");
            assert_eq!(captured_custom_auth, "raw-key-123");
            assert_eq!(captured_beta, "realtime=v1");

            let (mut sink, mut stream) = ws.split();
            let init_msg = match stream.next().await.unwrap().unwrap() {
                Message::Text(txt) => serde_json::from_str::<Value>(&txt).unwrap(),
                other => panic!("expected text init frame, got {other:?}"),
            };
            assert_eq!(init_msg["type"], "session.update");
            assert!(
                init_msg["session"]["input_audio_transcription"]
                    .get("language")
                    .is_none()
            );

            // Abruptly close without sending .completed to verify LatchGuard unblocks wait_final.
            let _ = sink.close().await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "raw-key-123".to_string());
        cfg.insert("auth_header".to_string(), "api-key".to_string());
        cfg.insert(
            "base_url".to_string(),
            format!("ws://{addr}/v1/realtime?model=custom"),
        );

        let client = create(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), client.wait_final())
            .await
            .expect("abrupt disconnect must unblock wait_final")
            .expect("clean disconnect should not fabricate an error");
        client.close().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn realtime_test_connection_detects_ok_and_error_frame() {
        // Case 1: server sends transcription_session.created -> OK
        let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let server_ok = tokio::spawn(async move {
            let (sock, _) = listener_ok.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, mut stream) = ws.split();
            let _init = stream.next().await;
            sink.send(Message::Text(
                serde_json::json!({ "type": "transcription_session.created" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });
        let mut cfg_ok = BTreeMap::new();
        cfg_ok.insert("api_key".to_string(), "sk-ok".to_string());
        cfg_ok.insert(
            "base_url".to_string(),
            format!("ws://{addr_ok}/v1/realtime"),
        );
        let msg = test_openai_realtime_connection(&cfg_ok)
            .await
            .expect("expected OK");
        assert!(msg.contains("连接成功"), "unexpected ok msg: {msg}");
        server_ok.await.unwrap();

        // Case 2: server sends immediate error frame -> AsrError::Protocol
        let listener_err = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_err = listener_err.local_addr().unwrap();
        let server_err = tokio::spawn(async move {
            let (sock, _) = listener_err.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, mut stream) = ws.split();
            let _init = stream.next().await;
            sink.send(Message::Text(
                serde_json::json!({
                    "type": "error",
                    "error": { "message": "invalid api key" }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });
        let mut cfg_err = BTreeMap::new();
        cfg_err.insert("api_key".to_string(), "sk-bad".to_string());
        cfg_err.insert(
            "base_url".to_string(),
            format!("ws://{addr_err}/v1/realtime"),
        );
        let err = test_openai_realtime_connection(&cfg_err)
            .await
            .expect_err("expected error frame failure");
        match err {
            AsrError::Protocol(m) => {
                assert!(m.contains("invalid api key"), "missing error message: {m}");
            }
            other => panic!("expected AsrError::Protocol, got {other:?}"),
        }
        server_err.await.unwrap();

        // Case 3: server stays silent past ~600ms wait -> still OK after bounded wait
        let listener_silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_silent = listener_silent.local_addr().unwrap();
        let server_silent = tokio::spawn(async move {
            let (sock, _) = listener_silent.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (_sink, mut stream) = ws.split();
            let _init = stream.next().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });
        let mut cfg_silent = BTreeMap::new();
        cfg_silent.insert(
            "base_url".to_string(),
            format!("ws://{addr_silent}/v1/realtime"),
        );
        let msg = tokio::time::timeout(
            Duration::from_secs(2),
            test_openai_realtime_connection(&cfg_silent),
        )
        .await
        .expect("probe must finish promptly")
        .expect("silent server without error should pass probe");
        assert!(msg.contains("连接成功"), "unexpected silent msg: {msg}");
        server_silent.await.unwrap();

        // Case 4: HTTP 401 returns Auth error without Volcengine-specific hints
        let listener_401 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_401 = listener_401.local_addr().unwrap();
        let server_401 = tokio::spawn(async move {
            let (mut sock, _) = listener_401.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 16\r\n\r\nbad bearer token";
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let mut cfg_401 = BTreeMap::new();
        cfg_401.insert("api_key".to_string(), "sk-wrong".to_string());
        cfg_401.insert(
            "base_url".to_string(),
            format!("ws://{addr_401}/v1/realtime"),
        );
        let err_401 = test_openai_realtime_connection(&cfg_401)
            .await
            .expect_err("expected 401 Auth error");
        server_401.await.unwrap();
        match err_401 {
            AsrError::Auth(m) => {
                assert!(m.contains("401"), "missing status: {m}");
                assert!(!m.contains("火山"), "must not leak Volcengine hint: {m}");
            }
            other => panic!("expected AsrError::Auth, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn realtime_server_error_frame_propagates_to_results_and_wait_final() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, mut stream) = ws.split();
            let _init = stream.next().await;
            sink.send(Message::Text(
                serde_json::json!({
                    "type": "error",
                    "error": { "message": "quota exceeded" }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("ws://{addr}/v1/realtime"));
        let client = create(AsrCommon::default(), cfg).unwrap();
        let mut rx = client.results();
        client.connect().await.unwrap();

        let evt = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("error event timeout")
            .unwrap();
        assert!(evt.is_final);
        assert!(
            evt.error
                .as_deref()
                .is_some_and(|e| e.contains("quota exceeded")),
            "unexpected error event: {evt:?}"
        );

        let err = tokio::time::timeout(Duration::from_secs(2), client.wait_final())
            .await
            .expect("wait_final timeout")
            .expect_err("server error frame must fail wait_final");
        assert!(
            matches!(err, AsrError::Protocol(ref m) if m.contains("quota exceeded")),
            "unexpected err: {err:?}"
        );

        client.close().await.unwrap();
        server.await.unwrap();
    }
}
