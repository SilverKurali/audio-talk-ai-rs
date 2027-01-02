use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, DEFAULT_DOUBAO_RESOURCE_ID, FieldDef, FieldType,
    ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use flate2::read::GzDecoder;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use crate::util::{
    BackgroundTask, CompletionLatch, WsStream, connect_ws_with_headers_meta, random_uuid_v4,
};

const DOUBAO_URL: &str = "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async";

/// Official ByteDance Volcengine Doubao Streaming ASR resource presets (2.0 & 1.0).
pub const DOUBAO_RESOURCE_PRESETS: &[(&str, &str)] = &[
    ("volc.seedasr.sauc.duration", "豆包 2.0 小时版（推荐）"),
    ("volc.seedasr.sauc.concurrent", "豆包 2.0 并发版"),
    ("volc.bigasr.sauc.duration", "豆包 1.0 小时版"),
    ("volc.bigasr.sauc.concurrent", "豆包 1.0 并发版"),
];

const HDR_VERSION: u8 = 0x10;
const HDR_HEADER_SIZE: u8 = 0x01;
const MSG_FULL_CLIENT_REQ: u8 = 0x10;
const MSG_AUDIO_ONLY: u8 = 0x20;
const MSG_TYPE_SERVER_RESP: u8 = 0x09;
const MSG_TYPE_SERVER_ERROR: u8 = 0x0F;
const HDR_JSON: u8 = 0x10;
const HDR_RAW_AUDIO: u8 = 0x00;
const COMPRESS_GZIP: u8 = 0x01;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoubaoAuth {
    /// New Volcengine console single API Key (`X-Api-Key`).
    ApiKey(String),
    /// Classic Volcengine console pair: APP ID (`X-Api-App-Key`) + Access Token (`X-Api-Access-Key`).
    AppKeyPair { app_key: String, access_key: String },
}

impl DoubaoAuth {
    pub fn resolve(app_key: &str, access_key: &str, api_key: &str) -> Result<Self, AsrError> {
        let api_key = api_key.trim();
        if !api_key.is_empty() {
            return Ok(Self::ApiKey(api_key.to_string()));
        }
        let app_key = app_key.trim();
        let access_key = access_key.trim();
        if !app_key.is_empty() && !access_key.is_empty() {
            return Ok(Self::AppKeyPair {
                app_key: app_key.to_string(),
                access_key: access_key.to_string(),
            });
        }
        Err(AsrError::Config(
            "doubao: 请填写火山 APP ID + Access Token（不是 Secret Key），或新版单密钥 API Key"
                .to_string(),
        ))
    }

    pub fn mode_label(&self) -> &'static str {
        match self {
            Self::ApiKey(_) => "X-Api-Key",
            Self::AppKeyPair { .. } => "APP ID + Access Token",
        }
    }
}

pub fn build_doubao_headers<'a>(
    auth: &'a DoubaoAuth,
    resource_id: &'a str,
    req_id: &'a str,
    conn_id: &'a str,
) -> Vec<(&'static str, &'a str)> {
    let mut headers = Vec::with_capacity(6);
    match auth {
        DoubaoAuth::ApiKey(key) => {
            headers.push(("X-Api-Key", key.as_str()));
        }
        DoubaoAuth::AppKeyPair {
            app_key,
            access_key,
        } => {
            headers.push(("X-Api-App-Key", app_key.as_str()));
            headers.push(("X-Api-Access-Key", access_key.as_str()));
        }
    }
    headers.push(("X-Api-Resource-Id", resource_id));
    headers.push(("X-Api-Request-Id", req_id));
    headers.push(("X-Api-Connect-Id", conn_id));
    headers.push(("X-Api-Sequence", "-1"));
    headers
}

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "豆包".to_string(),
        is_streaming: true,
        verification_badge: "真机实测 · 实时流式".to_string(),
        category: ProviderCategory::Streaming,
        console_url: "https://console.volcengine.com/speech/service/8".to_string(),
        fields: vec![
            FieldDef {
                key: "app_key".to_string(),
                label: "App Key（火山 APP ID）".to_string(),
                help: "火山控制台的 APP ID".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "access_key".to_string(),
                label: "Access Key（火山 Access Token）".to_string(),
                help: "火山控制台的 Access Token（不是 Secret Key）".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key（新版单密钥 X-Api-Key，可选）".to_string(),
                help: "新版控制台单个 API Key；填写后无需填写 APP ID 与 Access Token".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "resource_id".to_string(),
                label: "Resource ID".to_string(),
                help: "火山资源 ID（2.0 小时版默认 volc.seedasr.sauc.duration）".to_string(),
                field_type: FieldType::Text,
                default: DEFAULT_DOUBAO_RESOURCE_ID.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

const MAX_DOUBAO_HOTWORDS: usize = 5000;
const MAX_CONTEXT_PROMPT_CHARS: usize = 300;
const MAX_DIALOG_CTX_TOTAL_CHARS: usize = 700;
const MAX_DIALOG_CTX_ITEMS: usize = 12;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let clean = text
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = clean.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    out
}

/// Builds the JSON string for Doubao SAUC v3 `request.corpus.context`, supporting both
/// `hotwords` (up to 5000 words) and Seed ASR 2.0 `context_type: "dialog_ctx"` (`context_data`
/// ordered newest-first within a conservative character budget well below the 800-token limit).
pub fn build_corpus_context(
    hotwords: &[String],
    context_prompt: &str,
    recent_context: &[String],
) -> Option<String> {
    let mut root = serde_json::Map::new();

    let mut seen_words = HashSet::new();
    let mut hw_items = Vec::new();
    for raw in hotwords {
        let w = raw.trim();
        if w.is_empty() || !seen_words.insert(w.to_string()) {
            continue;
        }
        hw_items.push(json!({ "word": w }));
        if hw_items.len() >= MAX_DOUBAO_HOTWORDS {
            break;
        }
    }
    if !hw_items.is_empty() {
        root.insert("hotwords".to_string(), serde_json::Value::Array(hw_items));
    }

    let mut ctx_data = Vec::new();
    let mut seen_ctx = HashSet::new();
    let mut used_chars = 0usize;

    let prompt_clean = truncate_chars(context_prompt, MAX_CONTEXT_PROMPT_CHARS);
    if !prompt_clean.is_empty() {
        used_chars += prompt_clean.chars().count();
        seen_ctx.insert(prompt_clean.clone());
        ctx_data.push(json!({ "text": prompt_clean }));
    }

    for raw in recent_context {
        if ctx_data.len() >= MAX_DIALOG_CTX_ITEMS {
            break;
        }
        let item = truncate_chars(raw, 200);
        if item.is_empty() || !seen_ctx.insert(item.clone()) {
            continue;
        }
        let item_chars = item.chars().count();
        if used_chars + item_chars > MAX_DIALOG_CTX_TOTAL_CHARS {
            let remaining = MAX_DIALOG_CTX_TOTAL_CHARS.saturating_sub(used_chars);
            if remaining >= 16 {
                let clipped: String = item.chars().take(remaining).collect();
                ctx_data.push(json!({ "text": clipped }));
            }
            break;
        }
        used_chars += item_chars;
        ctx_data.push(json!({ "text": item }));
    }

    if !ctx_data.is_empty() {
        root.insert("context_type".to_string(), json!("dialog_ctx"));
        root.insert(
            "context_data".to_string(),
            serde_json::Value::Array(ctx_data),
        );
    }

    if root.is_empty() {
        return None;
    }
    serde_json::to_string(&serde_json::Value::Object(root)).ok()
}

pub fn build_hotwords_context(words: &[String]) -> Option<String> {
    build_corpus_context(words, "", &[])
}

pub fn encode_full_client_request(common: &AsrCommon) -> Vec<u8> {
    let mut request = json!({
        "model_name": "bigmodel",
        "enable_itn": true,
        "enable_punc": true,
        "enable_ddc": common.enable_ddc,
        "enable_word": false,
        "enable_nonstream": true,
        "result_type": "full",
        "show_utterances": true,
    });
    if let Some(ctx) = build_corpus_context(
        &common.hotwords,
        &common.context_prompt,
        &common.recent_context,
    ) {
        request["corpus"] = json!({ "context": ctx });
    }
    let payload = json!({
        "user": { "uid": "koe" },
        "audio": {
            "format": "pcm",
            "rate": 16000,
            "bits": 16,
            "channel": 1,
            "codec": "raw",
        },
        "request": request,
    });
    let json_bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let mut frame = Vec::with_capacity(8 + json_bytes.len());
    frame.extend_from_slice(&[
        HDR_VERSION | HDR_HEADER_SIZE,
        MSG_FULL_CLIENT_REQ,
        HDR_JSON,
        0x00,
    ]);
    frame.extend_from_slice(&(json_bytes.len() as u32).to_be_bytes());
    frame.extend_from_slice(&json_bytes);
    frame
}

pub fn encode_audio_frame(pcm: &[u8], is_last: bool) -> Vec<u8> {
    let flags = if is_last { 0x02 } else { 0x00 };
    let mut frame = Vec::with_capacity(8 + pcm.len());
    frame.extend_from_slice(&[
        HDR_VERSION | HDR_HEADER_SIZE,
        MSG_AUDIO_ONLY | flags,
        HDR_RAW_AUDIO,
        0x00,
    ]);
    frame.extend_from_slice(&(pcm.len() as u32).to_be_bytes());
    frame.extend_from_slice(pcm);
    frame
}

#[derive(Deserialize)]
struct ServerResp {
    #[serde(default)]
    result: ServerResult,
}

#[derive(Default, Deserialize)]
struct ServerResult {
    #[serde(default)]
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerFrame {
    /// Non-empty recognition transcript frame (`is_final` reflects SAUC v3 final-packet flags).
    Result { text: String, is_final: bool },
    /// Final stream packet (`flags == 0x02 | 0x03`) whose transcript is empty (e.g. silence).
    EmptyFinal,
    /// Protocol error frame from server (`msg_type == 0x0F`).
    ServerError { code: u32, message: String },
}

fn decompress_payload(raw: &[u8], compression: u8) -> Option<Vec<u8>> {
    if compression == COMPRESS_GZIP {
        let mut decoder = GzDecoder::new(raw);
        let mut buf = Vec::new();
        decoder.read_to_end(&mut buf).ok()?;
        Some(buf)
    } else {
        Some(raw.to_vec())
    }
}

/// Parses a Volcengine SAUC v3 binary server frame (`0x09` full response or `0x0F` server error).
pub fn parse_server_frame(data: &[u8]) -> Option<ServerFrame> {
    if data.len() < 8 {
        return None;
    }
    let header_size = ((data[0] & 0x0F) as usize) * 4;
    if header_size < 4 || data.len() < header_size + 4 {
        return None;
    }
    let flags = data[1] & 0x0F;
    let msg_type = (data[1] >> 4) & 0x0F;
    let compression = data[2] & 0x0F;

    if msg_type == MSG_TYPE_SERVER_ERROR {
        // Error frame: Header | Error code (4B BE) | Message size (4B BE) | UTF-8 / JSON message
        let err_offset = header_size;
        let size_offset = err_offset + 4;
        let payload_offset = size_offset + 4;
        if data.len() < payload_offset {
            return None;
        }
        let code = u32::from_be_bytes(data[err_offset..size_offset].try_into().ok()?);
        let payload_size =
            u32::from_be_bytes(data[size_offset..payload_offset].try_into().ok()?) as usize;
        let payload_end = payload_offset.checked_add(payload_size)?;
        if data.len() < payload_end {
            return None;
        }
        let decoded = decompress_payload(&data[payload_offset..payload_end], compression)?;
        let raw_msg = String::from_utf8_lossy(&decoded).trim().to_string();
        let message = serde_json::from_str::<serde_json::Value>(&raw_msg)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .or_else(|| v.get("error"))
                    .or_else(|| v.get("msg"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| {
                if raw_msg.is_empty() {
                    format!("server error code {code}")
                } else {
                    raw_msg
                }
            });
        return Some(ServerFrame::ServerError { code, message });
    }

    if msg_type != MSG_TYPE_SERVER_RESP {
        return None;
    }

    // 4-byte sequence number precedes 4-byte payload size when flags has bit 0 or bit 1 set.
    let size_offset = if flags & 0x03 != 0 {
        header_size + 4
    } else {
        header_size
    };
    let payload_offset = size_offset + 4;
    if data.len() < payload_offset {
        return None;
    }
    let payload_size =
        u32::from_be_bytes(data[size_offset..payload_offset].try_into().ok()?) as usize;
    let payload_end = payload_offset.checked_add(payload_size)?;
    if data.len() < payload_end {
        return None;
    }
    let decoded = decompress_payload(&data[payload_offset..payload_end], compression)?;
    let parsed: ServerResp = serde_json::from_slice(&decoded).ok()?;

    // Volcengine SAUC v3 marks the stream's final packet via header flags 0x02 or 0x03.
    // Mid-recording utterances can have `definite: true` after pauses while the user is
    // still speaking, so `definite` must not terminate `wait_final()`.
    let is_final = flags == 0x02 || flags == 0x03;
    if parsed.result.text.is_empty() {
        return if is_final {
            Some(ServerFrame::EmptyFinal)
        } else {
            None
        };
    }
    Some(ServerFrame::Result {
        text: parsed.result.text,
        is_final,
    })
}

pub fn parse_server_response(data: &[u8]) -> Option<(String, bool)> {
    match parse_server_frame(data)? {
        ServerFrame::Result { text, is_final } => Some((text, is_final)),
        ServerFrame::EmptyFinal | ServerFrame::ServerError { .. } => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoubaoTestReport {
    pub latency_ms: u64,
    pub log_id: Option<String>,
    pub auth_mode: &'static str,
    pub resource_id: String,
}

/// Tests live connectivity, credentials, and Resource ID against Volcengine Doubao Streaming ASR
/// by performing a WebSocket handshake, sending an init request + 200ms silent PCM + final packet,
/// and checking for any immediate server error frame (`0x0F`).
pub async fn test_doubao_connection(
    app_key: &str,
    access_key: &str,
    api_key: &str,
    resource_id: &str,
) -> Result<DoubaoTestReport, AsrError> {
    let auth = DoubaoAuth::resolve(app_key, access_key, api_key)?;
    let resource_id = if resource_id.trim().is_empty() {
        DEFAULT_DOUBAO_RESOURCE_ID.to_string()
    } else {
        resource_id.trim().to_string()
    };

    let req_id = random_uuid_v4();
    let conn_id = random_uuid_v4();
    let headers = build_doubao_headers(&auth, &resource_id, &req_id, &conn_id);

    let started = Instant::now();
    let (ws, log_id) = connect_ws_with_headers_meta(DOUBAO_URL, &headers).await?;
    let latency_ms = started.elapsed().as_millis() as u64;

    let (mut sink, mut stream) = ws.split();
    let init_frame = encode_full_client_request(&AsrCommon::default());
    sink.send(Message::Binary(init_frame.into()))
        .await
        .map_err(|e| AsrError::Network(format!("doubao send init: {e}")))?;

    // Send 200ms silent 16kHz mono PCM + final marker so server completes one full roundtrip.
    let silence = vec![0u8; 6400];
    let audio_frame = encode_audio_frame(&silence, false);
    let final_frame = encode_audio_frame(&[], true);
    sink.send(Message::Binary(audio_frame.into()))
        .await
        .map_err(|e| AsrError::Network(format!("doubao send probe audio: {e}")))?;
    sink.send(Message::Binary(final_frame.into()))
        .await
        .map_err(|e| AsrError::Network(format!("doubao send final frame: {e}")))?;

    let probe_res = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(msg_res) = stream.next().await {
            let msg = match msg_res {
                Ok(m) => m,
                Err(err) => return Err(AsrError::Network(format!("doubao probe read: {err}"))),
            };
            match msg {
                Message::Binary(data) => match parse_server_frame(&data) {
                    Some(ServerFrame::ServerError { code, message }) => {
                        return Err(AsrError::Protocol(format!(
                            "豆包服务端返回错误 ({code}): {message}"
                        )));
                    }
                    Some(ServerFrame::EmptyFinal)
                    | Some(ServerFrame::Result { is_final: true, .. }) => {
                        return Ok(());
                    }
                    _ => {}
                },
                Message::Close(_) => return Ok(()),
                _ => {}
            }
        }
        Ok(())
    })
    .await;

    let _ = sink.send(Message::Close(None)).await;
    let _ = sink.close().await;

    match probe_res {
        Ok(Ok(())) | Err(_) => Ok(DoubaoTestReport {
            latency_ms,
            log_id,
            auth_mode: auth.mode_label(),
            resource_id,
        }),
        Ok(Err(err)) => Err(err),
    }
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let app_key = cfg.get("app_key").cloned().unwrap_or_default();
    let access_key = cfg.get("access_key").cloned().unwrap_or_default();
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    let auth = DoubaoAuth::resolve(&app_key, &access_key, &api_key)?;
    let resource_id = cfg
        .get("resource_id")
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| DEFAULT_DOUBAO_RESOURCE_ID.to_string());

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(DoubaoClient {
        common,
        auth,
        resource_id,
        sink: AsyncMutex::new(None),
        last_text: Arc::new(Mutex::new(String::new())),
        last_err: Arc::new(Mutex::new(None)),
        final_received: Arc::new(AtomicBool::new(false)),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

fn handle_server_frame(
    data: &[u8],
    last_text: &Mutex<String>,
    last_err: &Mutex<Option<AsrError>>,
    final_received: &AtomicBool,
    results_tx: &broadcast::Sender<AsrResult>,
    latch: &CompletionLatch,
) -> bool {
    match parse_server_frame(data) {
        Some(ServerFrame::Result { text, is_final }) => {
            *last_text.lock().unwrap() = text.clone();
            let _ = results_tx.send(AsrResult {
                text,
                is_final,
                error: None,
            });
            if is_final {
                final_received.store(true, Ordering::SeqCst);
                latch.mark_done();
            }
            false
        }
        Some(ServerFrame::EmptyFinal) => {
            debug!("doubao received empty final packet; completing wait_final");
            final_received.store(true, Ordering::SeqCst);
            latch.mark_done();
            false
        }
        Some(ServerFrame::ServerError { code, message }) => {
            warn!(code, %message, "doubao server protocol error frame");
            let err = AsrError::Protocol(format!("豆包服务端错误 ({code}): {message}"));
            *last_err.lock().unwrap() = Some(err.clone());
            let _ = results_tx.send(AsrResult {
                text: String::new(),
                is_final: true,
                error: Some(err.to_string()),
            });
            latch.mark_done();
            true
        }
        None => false,
    }
}

struct DoubaoClient {
    common: AsrCommon,
    auth: DoubaoAuth,
    resource_id: String,
    sink: AsyncMutex<Option<SplitSink<WsStream, Message>>>,
    last_text: Arc<Mutex<String>>,
    last_err: Arc<Mutex<Option<AsrError>>>,
    final_received: Arc<AtomicBool>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for DoubaoClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(
            url = DOUBAO_URL,
            auth_mode = self.auth.mode_label(),
            resource_id = %self.resource_id,
            "connecting to Doubao SAUC ASR"
        );
        let req_id = random_uuid_v4();
        let conn_id = random_uuid_v4();
        let headers = build_doubao_headers(&self.auth, &self.resource_id, &req_id, &conn_id);
        let (ws, log_id) = connect_ws_with_headers_meta(DOUBAO_URL, &headers).await?;
        if let Some(lid) = log_id {
            info!(log_id = %lid, "connected to Doubao SAUC ASR");
        }

        let (mut sink, mut stream) = ws.split();
        let init_frame = encode_full_client_request(&self.common);
        sink.send(Message::Binary(init_frame.into()))
            .await
            .map_err(|e| AsrError::Network(format!("doubao send init: {e}")))?;

        *self.sink.lock().await = Some(sink);

        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let final_received = self.final_received.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            while let Some(msg_res) = stream.next().await {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        if !final_received.load(Ordering::SeqCst) {
                            warn!("doubao ws read error: {err}");
                            let mut err_guard = last_err.lock().unwrap();
                            if err_guard.is_none() {
                                *err_guard =
                                    Some(AsrError::Network(format!("doubao ws read: {err}")));
                            }
                        }
                        break;
                    }
                };
                match msg {
                    Message::Binary(data) => {
                        if handle_server_frame(
                            &data,
                            &last_text,
                            &last_err,
                            &final_received,
                            &results_tx,
                            &latch,
                        ) {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            latch.mark_done();
        });
        self.bg_task.set(handle);

        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        let mut guard = self.sink.lock().await;
        let Some(sink) = guard.as_mut() else {
            return Err(AsrError::Closed);
        };
        let frame = encode_audio_frame(pcm, is_last);
        sink.send(Message::Binary(frame.into()))
            .await
            .map_err(|e| AsrError::Network(format!("doubao send audio: {e}")))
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
        self.bg_task.abort();
        let mut guard = self.sink.lock().await;
        if let Some(mut sink) = guard.take() {
            let _ = sink.send(Message::Close(None)).await;
            let _ = sink.close().await;
        }
        self.latch.mark_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    #[test]
    fn doubao_auth_resolves_api_key_and_app_key_pair_headers() {
        let pair = DoubaoAuth::resolve("1234567890", "tok-123", "").unwrap();
        assert_eq!(pair.mode_label(), "APP ID + Access Token");
        let pair_headers = build_doubao_headers(&pair, "volc.seedasr.sauc.duration", "req", "conn");
        assert!(pair_headers.contains(&("X-Api-App-Key", "1234567890")));
        assert!(pair_headers.contains(&("X-Api-Access-Key", "tok-123")));
        assert!(pair_headers.contains(&("X-Api-Resource-Id", "volc.seedasr.sauc.duration")));
        assert!(!pair_headers.iter().any(|(k, _)| *k == "X-Api-Key"));

        // New console single X-Api-Key takes priority when supplied.
        let single = DoubaoAuth::resolve("", "", "vk-api-key-999").unwrap();
        assert_eq!(single.mode_label(), "X-Api-Key");
        let single_headers =
            build_doubao_headers(&single, "volc.seedasr.sauc.duration", "req", "conn");
        assert!(single_headers.contains(&("X-Api-Key", "vk-api-key-999")));
        assert!(single_headers.contains(&("X-Api-Resource-Id", "volc.seedasr.sauc.duration")));
        assert!(!single_headers.iter().any(|(k, _)| *k == "X-Api-App-Key"));
        assert!(!single_headers.iter().any(|(k, _)| *k == "X-Api-Access-Key"));

        // Missing credentials fail cleanly with Config error.
        assert!(matches!(
            DoubaoAuth::resolve("", "", ""),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            DoubaoAuth::resolve("1234567890", "", ""),
            Err(AsrError::Config(_))
        ));
    }

    #[test]
    fn doubao_binary_frame_encode_and_parse_response() {
        // Hotword deduplication & trimming
        let ctx = build_hotwords_context(&[
            "  Fedora ".to_string(),
            "".to_string(),
            "GNOME".to_string(),
            "Fedora".to_string(),
        ])
        .unwrap();
        let parsed_ctx: serde_json::Value = serde_json::from_str(&ctx).unwrap();
        assert_eq!(parsed_ctx["hotwords"].as_array().unwrap().len(), 2);
        assert_eq!(parsed_ctx["hotwords"][0]["word"], "Fedora");
        assert_eq!(parsed_ctx["hotwords"][1]["word"], "GNOME");

        // Full client request frame header + length + JSON (with enable_ddc & Doubao 2.0 dialog_ctx)
        let req_frame = encode_full_client_request(&AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Wayland".to_string(), "PipeWire".to_string()],
            enable_ddc: true,
            context_prompt: "Vibe Coding 场景，使用 Rust 和 Fedora GNOME".to_string(),
            recent_context: vec![
                "帮我修一下 tokio-tungstenite 的 TLS 问题".to_string(),
                "再跑一遍 cargo clippy".to_string(),
            ],
        });
        assert_eq!(&req_frame[0..4], &[0x11, 0x10, 0x10, 0x00]);
        let req_len = u32::from_be_bytes(req_frame[4..8].try_into().unwrap()) as usize;
        assert_eq!(req_frame.len(), 8 + req_len);
        let req_payload: serde_json::Value = serde_json::from_slice(&req_frame[8..]).unwrap();
        assert_eq!(req_payload["user"]["uid"], "koe");
        assert_eq!(req_payload["request"]["enable_ddc"], true);
        let corpus_str = req_payload["request"]["corpus"]["context"]
            .as_str()
            .expect("missing corpus.context");
        let corpus: serde_json::Value = serde_json::from_str(corpus_str).unwrap();
        assert_eq!(corpus["hotwords"].as_array().unwrap().len(), 2);
        assert_eq!(corpus["context_type"], "dialog_ctx");
        let ctx_data = corpus["context_data"].as_array().unwrap();
        assert_eq!(ctx_data.len(), 3);
        assert_eq!(ctx_data[0]["text"], "Vibe Coding 场景，使用 Rust 和 Fedora GNOME");
        assert_eq!(ctx_data[1]["text"], "帮我修一下 tokio-tungstenite 的 TLS 问题");
        assert_eq!(ctx_data[2]["text"], "再跑一遍 cargo clippy");

        // Context budget capping keeps dialog_ctx comfortably under 800 tokens even with huge input.
        let huge_turns: Vec<String> = (0..25).map(|i| format!("第{i}句{}", "代码".repeat(80))).collect();
        let bounded_ctx = build_corpus_context(&[], "领域提示", &huge_turns).unwrap();
        let bounded: serde_json::Value = serde_json::from_str(&bounded_ctx).unwrap();
        let total_chars: usize = bounded["context_data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["text"].as_str().unwrap().chars().count())
            .sum();
        assert!(
            total_chars <= MAX_DIALOG_CTX_TOTAL_CHARS,
            "context_data exceeded char budget: {total_chars}"
        );
        assert!(bounded["context_data"].as_array().unwrap().len() <= MAX_DIALOG_CTX_ITEMS);

        // Empty hotwords and empty context must omit corpus field entirely.
        let bare_frame = encode_full_client_request(&AsrCommon::default());
        let bare_payload: serde_json::Value = serde_json::from_slice(&bare_frame[8..]).unwrap();
        assert_eq!(bare_payload["request"]["enable_ddc"], false);
        assert!(bare_payload["request"].get("corpus").is_none());

        // Audio frame (normal vs last)
        let audio_mid = encode_audio_frame(&[1, 2, 3, 4], false);
        assert_eq!(&audio_mid[0..4], &[0x11, 0x20, 0x00, 0x00]);
        let audio_last = encode_audio_frame(&[5, 6], true);
        assert_eq!(&audio_last[0..4], &[0x11, 0x22, 0x00, 0x00]);

        // Uncompressed partial response
        let partial_json =
            r#"{"result":{"text":"你好","utterances":[{"text":"你好","definite":false}]}}"#
                .as_bytes();
        let mut frame = vec![0x11, 0x91, 0x10, 0x00, 0, 0, 0, 1];
        frame.extend_from_slice(&(partial_json.len() as u32).to_be_bytes());
        frame.extend_from_slice(partial_json);
        assert_eq!(
            parse_server_response(&frame),
            Some(("你好".to_string(), false))
        );

        // Gzipped final response
        let final_json =
            r#"{"result":{"text":"你好世界","utterances":[{"text":"你好世界","definite":true}]}}"#
                .as_bytes();
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(final_json).unwrap();
        let gz = enc.finish().unwrap();
        let mut gz_frame = vec![0x11, 0x93, 0x11, 0x00, 0, 0, 0, 2];
        gz_frame.extend_from_slice(&(gz.len() as u32).to_be_bytes());
        gz_frame.extend_from_slice(&gz);
        assert_eq!(
            parse_server_response(&gz_frame),
            Some(("你好世界".to_string(), true))
        );
    }

    #[test]
    fn doubao_parse_server_frame_handles_empty_final_and_0x0f_error_frames() {
        // Real Seed ASR 2.0 silence final response: flags == 0x03, empty text.
        let empty_final_json =
            r#"{"audio_info":{"duration":200},"result":{"additions":{"log_id":"abc"}}}"#.as_bytes();
        let mut empty_final_frame = vec![0x11, 0x93, 0x10, 0x00, 0, 0, 0, 2];
        empty_final_frame.extend_from_slice(&(empty_final_json.len() as u32).to_be_bytes());
        empty_final_frame.extend_from_slice(empty_final_json);
        assert_eq!(
            parse_server_frame(&empty_final_frame),
            Some(ServerFrame::EmptyFinal)
        );
        // Non-final empty packet returns None.
        let mut empty_mid_frame = vec![0x11, 0x90, 0x10, 0x00];
        empty_mid_frame.extend_from_slice(&(empty_final_json.len() as u32).to_be_bytes());
        empty_mid_frame.extend_from_slice(empty_final_json);
        assert_eq!(parse_server_frame(&empty_mid_frame), None);

        // Server binary error frame (msg_type == 0x0F): 4B code + 4B size + JSON payload.
        let err_json = br#"{"message":"invalid resource id"}"#;
        let mut err_frame = vec![0x11, 0xF0, 0x10, 0x00];
        err_frame.extend_from_slice(&45000001u32.to_be_bytes());
        err_frame.extend_from_slice(&(err_json.len() as u32).to_be_bytes());
        err_frame.extend_from_slice(err_json);
        assert_eq!(
            parse_server_frame(&err_frame),
            Some(ServerFrame::ServerError {
                code: 45000001,
                message: "invalid resource id".to_string(),
            })
        );
    }

    #[test]
    fn doubao_parse_server_response_handles_flags_without_sequence() {
        // flags == 0x00 => no 4-byte sequence number before payload size
        let json_body =
            r#"{"result":{"text":"无序号帧","utterances":[{"text":"无序号帧","definite":false}]}}"#
                .as_bytes();
        let mut frame = vec![0x11, 0x90, 0x10, 0x00];
        frame.extend_from_slice(&(json_body.len() as u32).to_be_bytes());
        frame.extend_from_slice(json_body);
        assert_eq!(
            parse_server_response(&frame),
            Some(("无序号帧".to_string(), false))
        );

        // Truncated header / payload must safely return None
        assert_eq!(
            parse_server_response(&[0x11, 0x90, 0x10, 0x00, 0, 0, 0, 5]),
            None
        );
    }

    #[test]
    fn doubao_mid_recording_definite_utterance_does_not_mark_stream_final() {
        // flags == 0x01 (non-final mid-stream packet) with utterances[0].definite == true
        let mid_definite_json =
            r#"{"result":{"text":"第一句结束了。","utterances":[{"text":"第一句结束了。","definite":true}]}}"#
                .as_bytes();
        let mut mid_frame = vec![0x11, 0x91, 0x10, 0x00, 0, 0, 0, 1];
        mid_frame.extend_from_slice(&(mid_definite_json.len() as u32).to_be_bytes());
        mid_frame.extend_from_slice(mid_definite_json);
        assert_eq!(
            parse_server_response(&mid_frame),
            Some(("第一句结束了。".to_string(), false)),
            "mid-stream definite utterance must not prematurely mark stream final"
        );

        // flags == 0x02 (final packet)
        let final_json = r#"{"result":{"text":"第一句结束了。第二句。"}}"#.as_bytes();
        let mut final_frame = vec![0x11, 0x92, 0x10, 0x00, 0, 0, 0, 2];
        final_frame.extend_from_slice(&(final_json.len() as u32).to_be_bytes());
        final_frame.extend_from_slice(final_json);
        assert_eq!(
            parse_server_response(&final_frame),
            Some(("第一句结束了。第二句。".to_string(), true))
        );
    }

    #[tokio::test]
    async fn doubao_wait_final_propagates_server_error_frame() {
        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "vk-test".to_string());
        let (results_tx, mut results_rx) = broadcast::channel(8);
        let last_text = Arc::new(Mutex::new(String::new()));
        let last_err = Arc::new(Mutex::new(None));
        let final_received = Arc::new(AtomicBool::new(false));
        let latch = CompletionLatch::new();

        let client = DoubaoClient {
            common: AsrCommon::default(),
            auth: DoubaoAuth::ApiKey("vk-test".to_string()),
            resource_id: DEFAULT_DOUBAO_RESOURCE_ID.to_string(),
            sink: AsyncMutex::new(None),
            last_text: last_text.clone(),
            last_err: last_err.clone(),
            final_received: final_received.clone(),
            results_tx: results_tx.clone(),
            latch: latch.clone(),
            bg_task: BackgroundTask::new(),
        };

        let err_json = br#"{"message":"quota exceeded"}"#;
        let mut err_frame = vec![0x11, 0xF0, 0x10, 0x00];
        err_frame.extend_from_slice(&45000001u32.to_be_bytes());
        err_frame.extend_from_slice(&(err_json.len() as u32).to_be_bytes());
        err_frame.extend_from_slice(err_json);

        let should_break = handle_server_frame(
            &err_frame,
            &last_text,
            &last_err,
            &final_received,
            &results_tx,
            &latch,
        );
        assert!(should_break, "server error frame must stop reader loop");

        let res = results_rx.try_recv().expect("should emit error AsrResult");
        assert!(res.is_final);
        assert!(res.error.as_deref().unwrap_or_default().contains("45000001"));

        let err = client
            .wait_final()
            .await
            .expect_err("wait_final must propagate ServerError");
        match err {
            AsrError::Protocol(msg) => {
                assert!(
                    msg.contains("45000001") && msg.contains("quota exceeded"),
                    "unexpected error message: {msg}"
                );
            }
            other => panic!("expected AsrError::Protocol, got {other:?}"),
        }
    }

    #[tokio::test]
    #[ignore = "requires outbound network to openspeech.bytedance.com"]
    async fn doubao_live_tls_handshake_returns_structured_401_for_dummy_creds() {
        let err = test_doubao_connection("0000000000", "invalid-token", "", "")
            .await
            .expect_err("dummy credentials must fail with HTTP 401");
        match err {
            AsrError::Auth(msg) => {
                assert!(msg.contains("HTTP 401"), "unexpected auth msg: {msg}");
                assert!(msg.contains("logid="), "expected server logid in {msg}");
            }
            other => panic!("expected AsrError::Auth from live TLS handshake, got {other:?}"),
        }
    }
}
