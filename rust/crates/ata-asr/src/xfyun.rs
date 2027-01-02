use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::Utc;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use ring::hmac;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::util::{
    BackgroundTask, CompletionLatch, WS_HANDSHAKE_TIMEOUT, WsStream, ensure_rustls_crypto_provider,
};
use crate::wav::{strip_url_query, truncate_utf8};

pub const XFYUN_SPARK_DEFAULT_URL: &str = "wss://iat.xf-yun.com/v1";
pub const XFYUN_IAT_DEFAULT_URL: &str = "wss://iat-api.xfyun.cn/v2/iat";

const PROVIDER_SPARK: &str = "xfyun-spark";
const PROVIDER_IAT: &str = "xfyun-iat";
const FRAME_SIZE: usize = 1280; // 40 ms @ 16 kHz mono PCM16LE
const CLIP_THRESHOLD: i16 = 31_130; // ~95% full-scale attenuation threshold (audio-talk-ai C6)
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const WS_READ_TIMEOUT: Duration = Duration::from_secs(30);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_ERROR_SNIPPET_CHARS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XfyunVariant {
    Spark,
    Iat,
}

impl XfyunVariant {
    fn from_provider_type(provider_type: &str) -> Result<Self, AsrError> {
        match provider_type.trim() {
            PROVIDER_SPARK => Ok(Self::Spark),
            PROVIDER_IAT => Ok(Self::Iat),
            other => Err(AsrError::UnknownProvider(other.to_string())),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Spark => PROVIDER_SPARK,
            Self::Iat => PROVIDER_IAT,
        }
    }

    fn default_url(self) -> &'static str {
        match self {
            Self::Spark => XFYUN_SPARK_DEFAULT_URL,
            Self::Iat => XFYUN_IAT_DEFAULT_URL,
        }
    }
}

pub fn meta_spark() -> ProviderMeta {
    ProviderMeta {
        display_name: "科大讯飞星火大模型".to_string(),
        is_streaming: true,
        verification_badge: "按实测协议移植 · 实时流式".to_string(),
        category: ProviderCategory::Streaming,
        console_url: "https://console.xfyun.cn/services/bmc".to_string(),
        fields: vec![
            FieldDef {
                key: "app_id".to_string(),
                label: "App ID".to_string(),
                help: "讯飞开放平台 App ID".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                help: "讯飞 API Key".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "api_secret".to_string(),
                label: "API Secret".to_string(),
                help: "讯飞 API Secret（用于 HMAC-SHA256 签名）".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "dwa".to_string(),
                label: "动态修正".to_string(),
                help: "wpgs 开启流式语音纠偏".to_string(),
                field_type: FieldType::Select,
                default: String::new(),
                options: vec![String::new(), "wpgs".to_string()],
                labels: vec!["关闭".to_string(), "wpgs 开启".to_string()],
                secret: false,
            },
            FieldDef {
                key: "base_url".to_string(),
                label: "WebSocket 地址（Base URL）".to_string(),
                help: "默认 wss://iat.xf-yun.com/v1；可填写代理或本地调试地址".to_string(),
                field_type: FieldType::Text,
                default: XFYUN_SPARK_DEFAULT_URL.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn meta_iat() -> ProviderMeta {
    ProviderMeta {
        display_name: "科大讯飞语音听写".to_string(),
        is_streaming: true,
        verification_badge: "按实测协议移植 · 多方言流式".to_string(),
        category: ProviderCategory::Streaming,
        console_url: "https://console.xfyun.cn/services/iat".to_string(),
        fields: vec![
            FieldDef {
                key: "app_id".to_string(),
                label: "App ID".to_string(),
                help: "讯飞开放平台 App ID".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                help: "讯飞 API Key".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "api_secret".to_string(),
                label: "API Secret".to_string(),
                help: "讯飞 API Secret（用于 HMAC-SHA256 签名）".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "domain".to_string(),
                label: "领域".to_string(),
                help: "应用领域（默认 iat 日常用语）".to_string(),
                field_type: FieldType::Select,
                default: "iat".to_string(),
                options: vec![
                    "iat".to_string(),
                    "medical".to_string(),
                    "gov-seat-assistant".to_string(),
                    "seat-assistant".to_string(),
                    "gov-ansys".to_string(),
                    "gov-nav".to_string(),
                    "fin-nav".to_string(),
                    "fin-ansys".to_string(),
                ],
                labels: vec![
                    "日常用语".to_string(),
                    "医疗".to_string(),
                    "政务坐席".to_string(),
                    "金融坐席".to_string(),
                    "政务分析".to_string(),
                    "政务导航".to_string(),
                    "金融导航".to_string(),
                    "金融分析".to_string(),
                ],
                secret: false,
            },
            FieldDef {
                key: "accent".to_string(),
                label: "方言".to_string(),
                help: "mandarin 为普通话，xfime-mianqie 为方言免切".to_string(),
                field_type: FieldType::Text,
                default: "mandarin".to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "dwa".to_string(),
                label: "动态修正".to_string(),
                help: "wpgs 开启流式语音纠偏".to_string(),
                field_type: FieldType::Select,
                default: String::new(),
                options: vec![String::new(), "wpgs".to_string()],
                labels: vec!["关闭".to_string(), "wpgs 开启".to_string()],
                secret: false,
            },
            FieldDef {
                key: "base_url".to_string(),
                label: "WebSocket 地址（Base URL）".to_string(),
                help: "默认 wss://iat-api.xfyun.cn/v2/iat；可填写代理或本地调试地址".to_string(),
                field_type: FieldType::Text,
                default: XFYUN_IAT_DEFAULT_URL.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn create_spark(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(XfyunVariant::Spark, common, cfg)
}

pub fn create_iat(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(XfyunVariant::Iat, common, cfg)
}

/// Tests iFlytek Spark or IAT connectivity by signing the WebSocket URL, completing the
/// handshake (catching HTTP 401/403 auth/clock errors), and performing a clean close.
pub async fn test_xfyun_connection(
    provider_type: &str,
    cfg: &BTreeMap<String, String>,
) -> Result<String, AsrError> {
    let variant = XfyunVariant::from_provider_type(provider_type)?;
    let resolved = ResolvedConfig::from_cfg(variant, cfg)?;
    let signed_url = build_signed_url(
        &resolved.base_url,
        &resolved.api_key,
        &resolved.api_secret,
    )?;
    let started = Instant::now();
    let ws = connect_xfyun_ws(variant, &signed_url, WS_HANDSHAKE_TIMEOUT).await?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let (mut sink, _stream) = ws.split();
    close_ws_sink(&mut sink).await;
    Ok(format!(
        "连接成功 ({latency_ms} ms，端点：{})",
        strip_url_query(&resolved.base_url)
    ))
}

#[derive(Clone)]
struct ResolvedConfig {
    variant: XfyunVariant,
    app_id: String,
    api_key: String,
    api_secret: String,
    base_url: String,
    domain: String,
    accent: String,
    dwa: String,
}

impl ResolvedConfig {
    fn from_cfg(variant: XfyunVariant, cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let app_id = non_empty_trimmed(cfg, "app_id").unwrap_or_default();
        let api_key = non_empty_trimmed(cfg, "api_key").unwrap_or_default();
        let api_secret = non_empty_trimmed(cfg, "api_secret").unwrap_or_default();
        if app_id.is_empty() || api_key.is_empty() || api_secret.is_empty() {
            return Err(AsrError::Config(format!(
                "{}: app_id、api_key、api_secret 均为必填项",
                variant.label()
            )));
        }

        let raw_url = non_empty_trimmed(cfg, "base_url")
            .or_else(|| non_empty_trimmed(cfg, "endpoint"))
            .unwrap_or_else(|| variant.default_url());
        let parsed = Url::parse(raw_url).map_err(|e| {
            AsrError::Config(format!(
                "invalid websocket URL {:?}: {e}",
                strip_url_query(raw_url)
            ))
        })?;
        if parsed.scheme() != "ws" && parsed.scheme() != "wss" {
            return Err(AsrError::Config(format!(
                "unsupported websocket URL scheme {:?}: expected ws or wss",
                parsed.scheme()
            )));
        }

        let domain = non_empty_trimmed(cfg, "domain")
            .unwrap_or("iat")
            .to_string();
        let accent = non_empty_trimmed(cfg, "accent")
            .unwrap_or("mandarin")
            .to_string();
        let dwa = non_empty_trimmed(cfg, "dwa").unwrap_or_default().to_string();

        Ok(Self {
            variant,
            app_id: app_id.to_string(),
            api_key: api_key.to_string(),
            api_secret: api_secret.to_string(),
            base_url: parsed.to_string(),
            domain,
            accent,
            dwa,
        })
    }
}

fn non_empty_trimmed<'a>(cfg: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    cfg.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

pub fn rfc1123_now() -> String {
    Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// Signs an iFlytek WebSocket URL using RFC 1123 GMT date and HMAC-SHA256 (`ring`).
pub fn build_signed_url(base_url: &str, api_key: &str, api_secret: &str) -> Result<String, AsrError> {
    build_signed_url_with_date(base_url, api_key, api_secret, &rfc1123_now())
}

pub fn build_signed_url_with_date(
    base_url: &str,
    api_key: &str,
    api_secret: &str,
    date: &str,
) -> Result<String, AsrError> {
    let mut url = Url::parse(base_url.trim()).map_err(|e| {
        AsrError::Config(format!(
            "invalid websocket URL {:?}: {e}",
            strip_url_query(base_url)
        ))
    })?;
    if url.scheme() != "ws" && url.scheme() != "wss" {
        return Err(AsrError::Config(format!(
            "unsupported websocket URL scheme {:?}: expected ws or wss",
            url.scheme()
        )));
    }
    let host_base = url.host_str().ok_or_else(|| {
        AsrError::Config(format!(
            "websocket URL missing host: {:?}",
            strip_url_query(base_url)
        ))
    })?;
    let host = match url.port() {
        Some(port) => format!("{host_base}:{port}"),
        None => host_base.to_string(),
    };
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };

    let sign_origin = format!("host: {host}\ndate: {date}\nGET {path} HTTP/1.1");
    let key = hmac::Key::new(hmac::HMAC_SHA256, api_secret.as_bytes());
    let signature = BASE64_STANDARD.encode(hmac::sign(&key, sign_origin.as_bytes()).as_ref());
    let auth_origin = format!(
        "api_key=\"{api_key}\",algorithm=\"hmac-sha256\",headers=\"host date request-line\",signature=\"{signature}\""
    );
    let authorization = BASE64_STANDARD.encode(auth_origin.as_bytes());

    url.query_pairs_mut()
        .clear()
        .append_pair("authorization", &authorization)
        .append_pair("date", date)
        .append_pair("host", &host);
    Ok(url.to_string())
}

/// Scales a PCM16LE chunk by 4/5 only when any sample reaches or exceeds +/-95% full scale.
pub fn attenuate_if_clipping(pcm: &[u8]) -> Cow<'_, [u8]> {
    let has_clip = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| i16::from_le_bytes(c))
        .any(|s| s >= CLIP_THRESHOLD || s <= -CLIP_THRESHOLD);
    if !has_clip {
        return Cow::Borrowed(pcm);
    }

    let mut adjusted = Vec::with_capacity(pcm.len());
    for &chunk in pcm.as_chunks::<2>().0 {
        let s = i16::from_le_bytes(chunk);
        let v = (i32::from(s) * 4) / 5;
        adjusted.extend_from_slice(&(v as i16).to_le_bytes());
    }
    if pcm.len() % 2 == 1 {
        adjusted.push(pcm[pcm.len() - 1]);
    }
    Cow::Owned(adjusted)
}

#[derive(Default)]
struct SegmentBuffer {
    segments: BTreeMap<i64, String>,
    last_text: String,
}

impl SegmentBuffer {
    fn apply(&mut self, sn: i64, pgs: &str, rg: &[i64], text: &str) -> String {
        if pgs == "rpl" && rg.len() >= 2 {
            let start = rg[0];
            let end = rg[1];
            if start <= end {
                self.segments.retain(|&k, _| !(start..=end).contains(&k));
            }
            self.segments.insert(sn, text.to_string());
            self.rebuild();
        } else if pgs == "apd" {
            self.segments.insert(sn, text.to_string());
            self.rebuild();
        } else {
            self.last_text.push_str(text);
        }
        self.last_text.clone()
    }

    fn rebuild(&mut self) {
        self.last_text.clear();
        for seg in self.segments.values() {
            self.last_text.push_str(seg);
        }
    }
}

fn clean_hotwords(hotwords: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in hotwords {
        let w = raw.trim();
        if !w.is_empty() && seen.insert(w.to_string()) {
            out.push(w.to_string());
        }
    }
    out
}

fn build_spark_frame(
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    pcm: &[u8],
    seq: u64,
    status: u8,
) -> String {
    let mut frame = json!({
        "header": {
            "app_id": cfg.app_id,
            "status": status,
        },
        "payload": {
            "audio": {
                "encoding": "raw",
                "sample_rate": 16000,
                "channels": 1,
                "bit_depth": 16,
                "seq": seq,
                "status": status,
                "audio": BASE64_STANDARD.encode(pcm),
            }
        }
    });

    if seq == 1 {
        let mut iat = json!({
            "domain": "slm",
            "language": "zh_cn",
            "accent": "mandarin",
            "eos": 6000,
            "result": {
                "encoding": "utf8",
                "compress": "raw",
                "format": "json",
            }
        });
        if let Some(obj) = iat.as_object_mut() {
            if !cfg.dwa.is_empty() {
                obj.insert("dwa".to_string(), Value::String(cfg.dwa.clone()));
            }
            let hw = clean_hotwords(&common.hotwords);
            if !hw.is_empty() {
                obj.insert(
                    "dhw".to_string(),
                    Value::String(format!("dhw=utf-8;{}", hw.join("|"))),
                );
            }
        }
        frame["parameter"] = json!({ "iat": iat });
    }
    frame.to_string()
}

fn build_iat_frame(
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    pcm: &[u8],
    seq: u64,
    status: u8,
    empty_final_only: bool,
) -> String {
    if empty_final_only && seq > 1 {
        return json!({ "data": { "status": 2 } }).to_string();
    }

    let mut frame = json!({
        "data": {
            "status": status,
            "format": "audio/L16;rate=16000",
            "encoding": "raw",
            "audio": BASE64_STANDARD.encode(pcm),
        }
    });

    if seq == 1 {
        frame["common"] = json!({ "app_id": cfg.app_id });
        let mut business = json!({
            "language": "zh_cn",
            "domain": cfg.domain,
            "accent": cfg.accent,
            "eos": 6000,
        });
        if let Some(obj) = business.as_object_mut() {
            if !cfg.dwa.is_empty() {
                obj.insert("dwa".to_string(), Value::String(cfg.dwa.clone()));
            }
            let hw = clean_hotwords(&common.hotwords);
            if !hw.is_empty() {
                obj.insert("dhw".to_string(), Value::String(hw.join(",")));
            }
        }
        frame["business"] = business;
    }
    frame.to_string()
}

#[derive(Deserialize)]
struct SparkResp {
    header: SparkHeader,
    #[serde(default)]
    payload: Option<SparkPayload>,
}

#[derive(Deserialize)]
struct SparkHeader {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    status: i64,
}

#[derive(Deserialize)]
struct SparkPayload {
    #[serde(default)]
    result: Option<SparkResult>,
}

#[derive(Deserialize)]
struct SparkResult {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct IatResp {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<IatData>,
}

#[derive(Deserialize)]
struct IatData {
    #[serde(default)]
    status: i64,
    #[serde(default)]
    result: Option<TextResult>,
}

#[derive(Deserialize)]
struct TextResult {
    #[serde(default)]
    sn: i64,
    #[serde(default)]
    pgs: String,
    #[serde(default)]
    rg: Vec<i64>,
    #[serde(default)]
    ws: Vec<WsItem>,
}

#[derive(Deserialize)]
struct WsItem {
    #[serde(default)]
    cw: Vec<CwItem>,
}

#[derive(Deserialize)]
struct CwItem {
    #[serde(default)]
    w: String,
}

fn collect_ws_text(ws: &[WsItem]) -> String {
    let mut out = String::new();
    for item in ws {
        for cw in &item.cw {
            out.push_str(&cw.w);
        }
    }
    out
}

fn emit_segment_result(
    text_data: &TextResult,
    is_final: bool,
    state: &Mutex<SegmentBuffer>,
    final_received: &AtomicBool,
    results_tx: &broadcast::Sender<AsrResult>,
    latch: &CompletionLatch,
) {
    let text = collect_ws_text(&text_data.ws);
    if is_final && text.is_empty() {
        final_received.store(true, Ordering::SeqCst);
        latch.mark_done();
        return;
    }
    if text.is_empty() {
        return;
    }
    let full = state
        .lock()
        .unwrap()
        .apply(text_data.sn, &text_data.pgs, &text_data.rg, &text);
    let _ = results_tx.send(AsrResult {
        text: full,
        is_final,
        error: None,
    });
    if is_final {
        final_received.store(true, Ordering::SeqCst);
        latch.mark_done();
    }
}

fn emit_server_error(
    err: AsrError,
    last_err: &Mutex<Option<AsrError>>,
    results_tx: &broadcast::Sender<AsrResult>,
    latch: &CompletionLatch,
) {
    *last_err.lock().unwrap() = Some(err.clone());
    let _ = results_tx.send(AsrResult {
        text: String::new(),
        is_final: true,
        error: Some(err.to_string()),
    });
    latch.mark_done();
}

fn handle_server_text(
    variant: XfyunVariant,
    raw: &str,
    state: &Mutex<SegmentBuffer>,
    last_err: &Mutex<Option<AsrError>>,
    final_received: &AtomicBool,
    results_tx: &broadcast::Sender<AsrResult>,
    latch: &CompletionLatch,
) -> bool {
    match variant {
        XfyunVariant::Spark => {
            let Ok(msg) = serde_json::from_str::<SparkResp>(raw) else {
                return false;
            };
            if msg.header.code != 0 {
                let err_msg = format!(
                    "讯飞错误 {}: {}",
                    msg.header.code,
                    truncate_utf8(&msg.header.message, MAX_ERROR_SNIPPET_CHARS)
                );
                warn!(code = msg.header.code, message = %msg.header.message, "xfyun-spark ASR error");
                emit_server_error(AsrError::Protocol(err_msg), last_err, results_tx, latch);
                return true;
            }
            let is_final = msg.header.status == 2;
            let Some(encoded) = msg
                .payload
                .and_then(|p| p.result)
                .map(|r| r.text)
            else {
                if is_final {
                    final_received.store(true, Ordering::SeqCst);
                    latch.mark_done();
                }
                return false;
            };
            let Ok(decoded) = BASE64_STANDARD.decode(&encoded) else {
                if is_final {
                    final_received.store(true, Ordering::SeqCst);
                    latch.mark_done();
                }
                return false;
            };
            if decoded.is_empty() {
                if is_final {
                    final_received.store(true, Ordering::SeqCst);
                    latch.mark_done();
                }
                return false;
            }
            let Ok(text_data) = serde_json::from_slice::<TextResult>(&decoded) else {
                if is_final {
                    final_received.store(true, Ordering::SeqCst);
                    latch.mark_done();
                }
                return false;
            };
            emit_segment_result(&text_data, is_final, state, final_received, results_tx, latch);
            false
        }
        XfyunVariant::Iat => {
            let Ok(msg) = serde_json::from_str::<IatResp>(raw) else {
                return false;
            };
            if msg.code != 0 {
                let err_msg = format!(
                    "讯飞IAT错误 {}: {}",
                    msg.code,
                    truncate_utf8(&msg.message, MAX_ERROR_SNIPPET_CHARS)
                );
                warn!(code = msg.code, message = %msg.message, "xfyun-iat ASR error");
                emit_server_error(AsrError::Protocol(err_msg), last_err, results_tx, latch);
                return true;
            }
            let Some(data) = msg.data else {
                return false;
            };
            let is_final = data.status == 2;
            let Some(text_data) = data.result else {
                if is_final {
                    final_received.store(true, Ordering::SeqCst);
                    latch.mark_done();
                }
                return false;
            };
            emit_segment_result(&text_data, is_final, state, final_received, results_tx, latch);
            false
        }
    }
}

async fn connect_xfyun_ws(
    variant: XfyunVariant,
    signed_url: &str,
    timeout: Duration,
) -> Result<WsStream, AsrError> {
    ensure_rustls_crypto_provider();
    let req = signed_url
        .into_client_request()
        .map_err(|e| AsrError::Config(format!("{}: invalid websocket URL: {e}", variant.label())))?;

    let connect_res = tokio::time::timeout(timeout, connect_async(req))
        .await
        .map_err(|_| {
            AsrError::Timeout(format!(
                "{}: websocket handshake timed out after {timeout:?}",
                variant.label()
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
                Some(b) => format!("{}: HTTP {status}: {b}", variant.label()),
                None => format!("{}: HTTP {status}", variant.label()),
            };
            if status == 401 || status == 403 {
                Err(AsrError::Auth(format!(
                    "{detail}（请核对讯飞 App ID、API Key、API Secret 及系统 UTC 时间是否准确）"
                )))
            } else {
                Err(AsrError::Network(detail))
            }
        }
        Err(err) => Err(AsrError::Network(format!(
            "{}: websocket dial: {err}",
            variant.label()
        ))),
    }
}

async fn send_ws_text_bounded(
    sink: &mut SplitSink<WsStream, Message>,
    label: &str,
    payload: String,
) -> Result<(), AsrError> {
    tokio::time::timeout(WS_WRITE_TIMEOUT, sink.send(Message::Text(payload.into())))
        .await
        .map_err(|_| {
            AsrError::Timeout(format!("{label}: websocket send timed out after {WS_WRITE_TIMEOUT:?}"))
        })?
        .map_err(|e| AsrError::Network(format!("{label}: websocket send: {e}")))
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

struct SinkState {
    sink: SplitSink<WsStream, Message>,
    seq: u64,
}

fn create_client(
    variant: XfyunVariant,
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let resolved = ResolvedConfig::from_cfg(variant, &cfg)?;
    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(XfyunClient {
        common,
        cfg: resolved,
        sink: AsyncMutex::new(None),
        segments: Arc::new(Mutex::new(SegmentBuffer::default())),
        last_err: Arc::new(Mutex::new(None)),
        final_received: Arc::new(AtomicBool::new(false)),
        results_tx,
        latch: CompletionLatch::new(),
        cancel: CancellationToken::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct XfyunClient {
    common: AsrCommon,
    cfg: ResolvedConfig,
    sink: AsyncMutex<Option<SinkState>>,
    segments: Arc<Mutex<SegmentBuffer>>,
    last_err: Arc<Mutex<Option<AsrError>>>,
    final_received: Arc<AtomicBool>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    cancel: CancellationToken,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for XfyunClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        let signed_url = build_signed_url(
            &self.cfg.base_url,
            &self.cfg.api_key,
            &self.cfg.api_secret,
        )?;
        info!(
            provider = self.cfg.variant.label(),
            url = %strip_url_query(&self.cfg.base_url),
            "connecting to iFlytek ASR"
        );
        let ws = connect_xfyun_ws(self.cfg.variant, &signed_url, WS_HANDSHAKE_TIMEOUT).await?;
        let (mut sink, mut stream) = ws.split();

        {
            let mut guard = self.sink.lock().await;
            if self.cancel.is_cancelled() {
                drop(guard);
                close_ws_sink(&mut sink).await;
                return Err(AsrError::Closed);
            }
            *guard = Some(SinkState { sink, seq: 0 });
        }

        let variant = self.cfg.variant;
        let segments = self.segments.clone();
        let last_err = self.last_err.clone();
        let final_received = self.final_received.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch.clone());
            loop {
                let next_res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        debug!(provider = variant.label(), "iFlytek receive loop canceled");
                        break;
                    }
                    res = tokio::time::timeout(WS_READ_TIMEOUT, stream.next()) => match res {
                        Ok(Some(msg_res)) => msg_res,
                        Ok(None) => break,
                        Err(_) => {
                            if !final_received.load(Ordering::SeqCst) {
                                warn!(provider = variant.label(), "iFlytek ws read timed out");
                                let mut err_guard = last_err.lock().unwrap();
                                if err_guard.is_none() {
                                    *err_guard = Some(AsrError::Timeout(format!(
                                        "{}: websocket read timed out after {WS_READ_TIMEOUT:?}",
                                        variant.label()
                                    )));
                                }
                            }
                            break;
                        }
                    },
                };
                let msg = match next_res {
                    Ok(m) => m,
                    Err(err) => {
                        if !final_received.load(Ordering::SeqCst) && !cancel.is_cancelled() {
                            warn!(provider = variant.label(), "iFlytek ws read error: {err}");
                            let mut err_guard = last_err.lock().unwrap();
                            if err_guard.is_none() {
                                *err_guard = Some(AsrError::Network(format!(
                                    "{}: ws read: {err}",
                                    variant.label()
                                )));
                            }
                        }
                        break;
                    }
                };
                match msg {
                    Message::Text(txt) => {
                        if handle_server_text(
                            variant,
                            &txt,
                            &segments,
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
        });
        self.bg_task.set(handle);
        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        let mut guard = self.sink.lock().await;
        let Some(state) = guard.as_mut() else {
            return Err(AsrError::Closed);
        };

        let pcm_adj = attenuate_if_clipping(pcm);
        let bytes = pcm_adj.as_ref();
        let mut offset = 0usize;
        let mut sent_final = false;
        while offset < bytes.len() {
            let end = (offset + FRAME_SIZE).min(bytes.len());
            let chunk = &bytes[offset..end];
            offset = end;

            state.seq += 1;
            let status = if state.seq == 1 {
                0
            } else if is_last && offset >= bytes.len() {
                sent_final = true;
                2
            } else {
                1
            };
            let payload = match self.cfg.variant {
                XfyunVariant::Spark => {
                    build_spark_frame(&self.cfg, &self.common, chunk, state.seq, status)
                }
                XfyunVariant::Iat => {
                    build_iat_frame(&self.cfg, &self.common, chunk, state.seq, status, false)
                }
            };
            send_ws_text_bounded(&mut state.sink, self.cfg.variant.label(), payload).await?;
        }

        if is_last && !sent_final {
            state.seq += 1;
            let payload = match self.cfg.variant {
                XfyunVariant::Spark => {
                    build_spark_frame(&self.cfg, &self.common, &[], state.seq, 2)
                }
                XfyunVariant::Iat => {
                    build_iat_frame(&self.cfg, &self.common, &[], state.seq, 2, true)
                }
            };
            send_ws_text_bounded(&mut state.sink, self.cfg.variant.label(), payload).await?;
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
        self.segments.lock().unwrap().last_text.clone()
    }

    async fn close(&self) -> Result<(), AsrError> {
        self.cancel.cancel();
        self.bg_task.abort();
        let mut guard = self.sink.lock().await;
        if let Some(mut state) = guard.take() {
            close_ws_sink(&mut state.sink).await;
        }
        self.latch.mark_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    use super::*;

    #[test]
    fn xfyun_hmac_sha256_url_signing_matches_expected_vector() {
        let date = "Fri, 01 Jan 2027 00:00:00 GMT";
        let signed = build_signed_url_with_date(
            "wss://iat.xf-yun.com/v1",
            "test-api-key",
            "test-api-secret",
            date,
        )
        .expect("signed url");
        let parsed = Url::parse(&signed).unwrap();
        assert_eq!(parsed.scheme(), "wss");
        assert_eq!(parsed.host_str(), Some("iat.xf-yun.com"));
        assert_eq!(parsed.path(), "/v1");

        let params: BTreeMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("date").map(String::as_str), Some(date));
        assert_eq!(
            params.get("host").map(String::as_str),
            Some("iat.xf-yun.com")
        );

        let expected_origin =
            "host: iat.xf-yun.com\ndate: Fri, 01 Jan 2027 00:00:00 GMT\nGET /v1 HTTP/1.1";
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"test-api-secret");
        let expected_sig =
            BASE64_STANDARD.encode(hmac::sign(&key, expected_origin.as_bytes()).as_ref());
        let expected_auth_plain = format!(
            "api_key=\"test-api-key\",algorithm=\"hmac-sha256\",headers=\"host date request-line\",signature=\"{expected_sig}\""
        );
        let expected_auth_b64 = BASE64_STANDARD.encode(expected_auth_plain.as_bytes());
        assert_eq!(
            params.get("authorization").map(String::as_str),
            Some(expected_auth_b64.as_str())
        );

        // IAT custom loopback port must sign host:port and /v2/iat.
        let iat_signed = build_signed_url_with_date(
            "ws://127.0.0.1:9123/v2/iat",
            "k",
            "s",
            date,
        )
        .unwrap();
        let iat_parsed = Url::parse(&iat_signed).unwrap();
        let iat_params: BTreeMap<String, String> = iat_parsed.query_pairs().into_owned().collect();
        assert_eq!(
            iat_params.get("host").map(String::as_str),
            Some("127.0.0.1:9123")
        );
        let decoded_auth = String::from_utf8(
            BASE64_STANDARD
                .decode(iat_params.get("authorization").unwrap())
                .unwrap(),
        )
        .unwrap();
        let expected_iat_sig = BASE64_STANDARD.encode(
            hmac::sign(
                &hmac::Key::new(hmac::HMAC_SHA256, b"s"),
                b"host: 127.0.0.1:9123\ndate: Fri, 01 Jan 2027 00:00:00 GMT\nGET /v2/iat HTTP/1.1",
            )
            .as_ref(),
        );
        assert!(
            decoded_auth.contains(&expected_iat_sig),
            "decoded auth missing expected signature: {decoded_auth}"
        );
    }

    #[test]
    fn xfyun_clipping_attenuation_scales_only_clipping_chunks() {
        let clean: Vec<u8> = [0i16, 1000, -15000, 31129, -31129]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let clean_out = attenuate_if_clipping(&clean);
        assert!(matches!(clean_out, Cow::Borrowed(_)));
        assert_eq!(clean_out.as_ref(), clean.as_slice());

        let clipping: Vec<u8> = [1000i16, 31130, -32768]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let clipped_out = attenuate_if_clipping(&clipping);
        assert!(matches!(clipped_out, Cow::Owned(_)));
        let samples: Vec<i16> = clipped_out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c))
            .collect();
        assert_eq!(samples, vec![800, 24904, -26214]);
    }

    #[test]
    fn xfyun_segment_buffer_handles_apd_and_rpl_corrections() {
        let mut buf = SegmentBuffer::default();
        assert_eq!(buf.apply(1, "apd", &[], "今天"), "今天");
        assert_eq!(buf.apply(2, "apd", &[], "天汽"), "今天天汽");
        // Replace segments 1..=2 with corrected segment 3.
        assert_eq!(buf.apply(3, "rpl", &[1, 2], "今天天气"), "今天天气");
        assert_eq!(buf.apply(4, "apd", &[], "真好"), "今天天气真好");

        // Non-wpgs append mode.
        let mut plain = SegmentBuffer::default();
        assert_eq!(plain.apply(1, "", &[], "你好"), "你好");
        assert_eq!(plain.apply(2, "", &[], "世界"), "你好世界");

        // Pathological inverted range must not panic or clear valid segments.
        assert_eq!(buf.apply(5, "rpl", &[10, 1], "！"), "今天天气真好！");
    }

    #[tokio::test]
    async fn xfyun_spark_streams_frames_decodes_base64_and_applies_rpl() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut query_str = String::new();
            #[allow(clippy::result_large_err)]
            let ws = accept_hdr_async(sock, |req: &Request, resp: Response| {
                query_str = req.uri().query().unwrap_or_default().to_string();
                Ok(resp)
            })
            .await
            .unwrap();
            assert!(query_str.contains("authorization="), "missing auth param");
            assert!(query_str.contains("date="), "missing date param");
            assert!(query_str.contains("host="), "missing host param");

            let (mut sink, mut stream) = ws.split();

            // 1. First frame (1280 bytes, status=0, parameter.iat present)
            let f1 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f1, got {other:?}"),
            };
            assert_eq!(f1["header"]["app_id"], "app-spark");
            assert_eq!(f1["header"]["status"], 0);
            assert_eq!(f1["payload"]["audio"]["seq"], 1);
            assert_eq!(f1["parameter"]["iat"]["domain"], "slm");
            assert_eq!(f1["parameter"]["iat"]["dwa"], "wpgs");
            assert_eq!(f1["parameter"]["iat"]["dhw"], "dhw=utf-8;Koe|Rust");
            let a1 = BASE64_STANDARD
                .decode(f1["payload"]["audio"]["audio"].as_str().unwrap())
                .unwrap();
            assert_eq!(a1.len(), 1280);

            // 2. Second frame (middle, status=1, no parameter)
            let f2 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f2, got {other:?}"),
            };
            assert_eq!(f2["header"]["status"], 1);
            assert_eq!(f2["payload"]["audio"]["seq"], 2);
            assert!(f2.get("parameter").is_none());
            let a2 = BASE64_STANDARD
                .decode(f2["payload"]["audio"]["audio"].as_str().unwrap())
                .unwrap();
            assert_eq!(a2.len(), 320);

            // 3. Empty final frame (status=2)
            let f3 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f3, got {other:?}"),
            };
            assert_eq!(f3["header"]["status"], 2);
            assert_eq!(f3["payload"]["audio"]["seq"], 3);
            assert_eq!(f3["payload"]["audio"]["audio"], "");

            // Push Spark base64-encoded JSON: apd -> rpl -> empty final
            let p1 = BASE64_STANDARD.encode(
                json!({ "sn": 1, "pgs": "apd", "ws": [{ "cw": [{ "w": "讯非" }] }] })
                    .to_string(),
            );
            let p2 = BASE64_STANDARD.encode(
                json!({ "sn": 2, "pgs": "rpl", "rg": [1, 1], "ws": [{ "cw": [{ "w": "讯飞" }] }] })
                    .to_string(),
            );
            for (status, text) in [(1, p1), (1, p2), (2, String::new())] {
                let msg = json!({
                    "header": { "code": 0, "message": "success", "status": status },
                    "payload": { "result": { "text": text, "status": status } }
                });
                sink.send(Message::Text(msg.to_string().into()))
                    .await
                    .unwrap();
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("app_id".to_string(), "app-spark".to_string());
        cfg.insert("api_key".to_string(), "key-spark".to_string());
        cfg.insert("api_secret".to_string(), "sec-spark".to_string());
        cfg.insert("dwa".to_string(), "wpgs".to_string());
        cfg.insert("base_url".to_string(), format!("ws://{addr}/v1"));
        let common = AsrCommon {
            hotwords: vec!["Koe".to_string(), "Rust".to_string(), "Koe".to_string()],
            ..Default::default()
        };

        let client = create_spark(common, cfg).unwrap();
        let mut rx = client.results();
        client.connect().await.unwrap();
        // 1600 bytes -> splits into 1280 (seq 1, status 0) + 320 (seq 2, status 1)
        client.send_audio(&vec![0u8; 1600], false).await.unwrap();
        // Empty last -> seq 3, status 2
        client.send_audio(&[], true).await.unwrap();

        let r1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r1.text, "讯非");
        let r2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r2.text, "讯飞");

        tokio::time::timeout(Duration::from_secs(2), client.wait_final())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(client.last_text(), "讯飞");
        client.close().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn xfyun_iat_streams_and_handles_server_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, mut stream) = ws.split();

            let f1 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f1, got {other:?}"),
            };
            assert_eq!(f1["common"]["app_id"], "app-iat");
            assert_eq!(f1["business"]["domain"], "medical");
            assert_eq!(f1["business"]["accent"], "xfime-mianqie");
            assert_eq!(f1["business"]["dwa"], "wpgs");
            assert_eq!(f1["business"]["dhw"], "心电图,CT");
            assert_eq!(f1["data"]["status"], 0);

            let f2 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f2, got {other:?}"),
            };
            assert_eq!(f2["data"]["status"], 2);
            assert!(f2.get("common").is_none());

            let resp = json!({
                "code": 0,
                "message": "success",
                "data": {
                    "status": 2,
                    "result": {
                        "sn": 1,
                        "pgs": "apd",
                        "ws": [{ "cw": [{ "w": "粤语测试" }] }]
                    }
                }
            });
            sink.send(Message::Text(resp.to_string().into()))
                .await
                .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("app_id".to_string(), "app-iat".to_string());
        cfg.insert("api_key".to_string(), "key-iat".to_string());
        cfg.insert("api_secret".to_string(), "sec-iat".to_string());
        cfg.insert("domain".to_string(), "medical".to_string());
        cfg.insert("accent".to_string(), "xfime-mianqie".to_string());
        cfg.insert("dwa".to_string(), "wpgs".to_string());
        cfg.insert("base_url".to_string(), format!("ws://{addr}/v2/iat"));
        let common = AsrCommon {
            hotwords: vec!["心电图".to_string(), "CT".to_string()],
            ..Default::default()
        };
        let client = create_iat(common, cfg).unwrap();
        let mut rx = client.results();
        client.connect().await.unwrap();
        client.send_audio(&vec![0u8; 640], false).await.unwrap();
        client.send_audio(&vec![0u8; 320], true).await.unwrap();

        let r = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r.text, "粤语测试");
        assert!(r.is_final);
        client.wait_final().await.unwrap();
        client.close().await.unwrap();
        server.await.unwrap();

        // Error propagation test
        let listener_err = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_err = listener_err.local_addr().unwrap();
        let server_err = tokio::spawn(async move {
            let (sock, _) = listener_err.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, _stream) = ws.split();
            sink.send(Message::Text(
                json!({ "code": 10163, "message": "param invalid" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        });
        let mut cfg_err = BTreeMap::new();
        cfg_err.insert("app_id".to_string(), "a".to_string());
        cfg_err.insert("api_key".to_string(), "k".to_string());
        cfg_err.insert("api_secret".to_string(), "s".to_string());
        cfg_err.insert("base_url".to_string(), format!("ws://{addr_err}/v2/iat"));
        let err_client = create_iat(AsrCommon::default(), cfg_err).unwrap();
        err_client.connect().await.unwrap();
        let err = tokio::time::timeout(Duration::from_secs(2), err_client.wait_final())
            .await
            .unwrap()
            .expect_err("expected protocol error");
        assert!(matches!(err, AsrError::Protocol(ref m) if m.contains("10163")));
        err_client.close().await.unwrap();
        server_err.await.unwrap();
    }

    #[tokio::test]
    async fn test_xfyun_connection_handles_handshake_ok_and_401() {
        let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let server_ok = tokio::spawn(async move {
            let (sock, _) = listener_ok.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (_sink, mut stream) = ws.split();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });
        let mut cfg_ok = BTreeMap::new();
        cfg_ok.insert("app_id".to_string(), "a".to_string());
        cfg_ok.insert("api_key".to_string(), "k".to_string());
        cfg_ok.insert("api_secret".to_string(), "s".to_string());
        cfg_ok.insert("base_url".to_string(), format!("ws://{addr_ok}/v1"));
        let msg = test_xfyun_connection(PROVIDER_SPARK, &cfg_ok)
            .await
            .expect("ok handshake");
        assert!(msg.contains("连接成功"), "unexpected msg: {msg}");
        assert!(!msg.contains("authorization="), "must not leak signed query: {msg}");
        server_ok.await.unwrap();

        let listener_401 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_401 = listener_401.local_addr().unwrap();
        let server_401 = tokio::spawn(async move {
            let (mut sock, _) = listener_401.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\n\r\nbad hmac sig")
                .await;
        });
        let mut cfg_401 = BTreeMap::new();
        cfg_401.insert("app_id".to_string(), "a".to_string());
        cfg_401.insert("api_key".to_string(), "k".to_string());
        cfg_401.insert("api_secret".to_string(), "s".to_string());
        cfg_401.insert("base_url".to_string(), format!("ws://{addr_401}/v2/iat"));
        let err = test_xfyun_connection(PROVIDER_IAT, &cfg_401)
            .await
            .expect_err("401 must fail");
        server_401.await.unwrap();
        assert!(
            matches!(err, AsrError::Auth(ref m) if m.contains("401") && m.contains("讯飞")),
            "unexpected err: {err:?}"
        );
    }

    #[tokio::test]
    async fn xfyun_single_chunk_is_last_emits_status_0_then_empty_status_2() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let (mut sink, mut stream) = ws.split();

            let f1 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f1, got {other:?}"),
            };
            assert_eq!(f1["payload"]["audio"]["seq"], 1);
            assert_eq!(f1["header"]["status"], 0);
            assert!(f1.get("parameter").is_some());
            let a1 = BASE64_STANDARD
                .decode(f1["payload"]["audio"]["audio"].as_str().unwrap())
                .unwrap();
            assert_eq!(a1.len(), 320);

            let f2 = match stream.next().await.unwrap().unwrap() {
                Message::Text(t) => serde_json::from_str::<Value>(&t).unwrap(),
                other => panic!("expected text f2, got {other:?}"),
            };
            assert_eq!(f2["payload"]["audio"]["seq"], 2);
            assert_eq!(f2["header"]["status"], 2);
            assert_eq!(f2["payload"]["audio"]["audio"], "");
            assert!(f2.get("parameter").is_none());

            // Malformed JSON on an is_final=true Spark frame must still unblock wait_final.
            let bad_final = json!({
                "header": { "code": 0, "message": "ok", "status": 2 },
                "payload": { "result": { "text": BASE64_STANDARD.encode(b"not-json"), "status": 2 } }
            });
            sink.send(Message::Text(bad_final.to_string().into()))
                .await
                .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        });

        let cfg = BTreeMap::from([
            ("app_id".to_string(), "a".to_string()),
            ("api_key".to_string(), "k".to_string()),
            ("api_secret".to_string(), "s".to_string()),
            ("base_url".to_string(), format!("ws://{addr}/v1")),
        ]);
        let client = create_spark(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 320], true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), client.wait_final())
            .await
            .expect("malformed final Spark frame must unblock wait_final")
            .unwrap();
        client.close().await.unwrap();
        server.await.unwrap();
    }
}
