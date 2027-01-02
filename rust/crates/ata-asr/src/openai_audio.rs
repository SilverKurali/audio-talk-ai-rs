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
use reqwest::multipart::{Form, Part};
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

use crate::util::{BackgroundTask, CompletionLatch, ensure_rustls_crypto_provider};
use crate::wav::{
    MAX_BATCH_PCM_BYTES, is_loopback_url, normalize_iso639_lang, pcm16_to_wav, silent_test_wav,
    strip_diarization_and_timestamps, strip_url_query, truncate_utf8,
};

pub const MOSS_DEFAULT_URL: &str = "https://api.mosi.cn/v1/audio/transcriptions";
pub const MOSS_DEFAULT_MODEL: &str = "moss-transcribe-diarize-pro";
pub const SILICONFLOW_DEFAULT_URL: &str = "https://api.siliconflow.cn/v1/audio/transcriptions";
pub const SILICONFLOW_DEFAULT_MODEL: &str = "FunAudioLLM/SenseVoiceSmall";
pub const OPENAI_WHISPER_DEFAULT_URL: &str = "https://api.openai.com/v1/audio/transcriptions";
pub const OPENAI_WHISPER_DEFAULT_MODEL: &str = "whisper-1";
pub const GROQ_DEFAULT_URL: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
pub const GROQ_DEFAULT_MODEL: &str = "whisper-large-v3-turbo";
pub const MISTRAL_VOXTRAL_DEFAULT_URL: &str = "https://api.mistral.ai/v1/audio/transcriptions";
pub const MISTRAL_VOXTRAL_DEFAULT_MODEL: &str = "voxtral-mini-transcribe-3-0";
pub const LOCAL_WHISPER_DEFAULT_URL: &str = "http://127.0.0.1:8000/v1/audio/transcriptions";
pub const LOCAL_WHISPER_DEFAULT_MODEL: &str = "whisper-1";

#[derive(Clone, Copy)]
struct AudioPreset {
    provider_type: &'static str,
    display_name: &'static str,
    verification_badge: &'static str,
    category: ProviderCategory,
    console_url: &'static str,
    default_url: &'static str,
    default_model: &'static str,
    key_help: &'static str,
    url_help: &'static str,
    model_help: &'static str,
    default_strip_diarization: bool,
    default_allow_empty_key: bool,
}

const PRESET_MOSS: AudioPreset = AudioPreset {
    provider_type: "moss",
    display_name: "MOSS 语音转写",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::ChinaCloud,
    console_url: "https://platform.moss.cn",
    default_url: MOSS_DEFAULT_URL,
    default_model: MOSS_DEFAULT_MODEL,
    key_help: "MOSI.AI API Key（本地回环自建 vLLM 可留空）",
    url_help: "默认使用 MOSI.AI 云端；填 /v1 结尾会自动补全 /audio/transcriptions",
    model_help: "默认 moss-transcribe-diarize-pro",
    default_strip_diarization: true,
    default_allow_empty_key: false,
};

const PRESET_SILICONFLOW: AudioPreset = AudioPreset {
    provider_type: "siliconflow",
    display_name: "硅基流动 SiliconFlow",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::ChinaCloud,
    console_url: "https://cloud.siliconflow.cn/account/ak",
    default_url: SILICONFLOW_DEFAULT_URL,
    default_model: SILICONFLOW_DEFAULT_MODEL,
    key_help: "硅基流动 API Key（本地回环兼容网关可留空）",
    url_help: "默认 https://api.siliconflow.cn/v1/audio/transcriptions；填 /v1 会自动补全路径",
    model_help: "默认 FunAudioLLM/SenseVoiceSmall；也支持 TeleAI/TeleSpeechASR",
    default_strip_diarization: false,
    default_allow_empty_key: false,
};

const PRESET_OPENAI_WHISPER: AudioPreset = AudioPreset {
    provider_type: "openai-whisper",
    display_name: "OpenAI 音频接口",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::GlobalCloud,
    console_url: "https://platform.openai.com/api-keys",
    default_url: OPENAI_WHISPER_DEFAULT_URL,
    default_model: OPENAI_WHISPER_DEFAULT_MODEL,
    key_help: "OpenAI 或兼容服务 API Key（localhost / 127.0.0.1 可留空）",
    url_help: "默认 https://api.openai.com/v1/audio/transcriptions；填 /v1 会自动补全路径",
    model_help: "默认 whisper-1",
    default_strip_diarization: false,
    default_allow_empty_key: false,
};

const PRESET_GROQ: AudioPreset = AudioPreset {
    provider_type: "groq",
    display_name: "Groq Whisper",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::GlobalCloud,
    console_url: "https://console.groq.com/keys",
    default_url: GROQ_DEFAULT_URL,
    default_model: GROQ_DEFAULT_MODEL,
    key_help: "Groq API Key（本地回环兼容网关可留空）",
    url_help: "默认 https://api.groq.com/openai/v1/audio/transcriptions；填 /v1 会自动补全路径",
    model_help: "默认 whisper-large-v3-turbo",
    default_strip_diarization: false,
    default_allow_empty_key: false,
};

const PRESET_MISTRAL_VOXTRAL: AudioPreset = AudioPreset {
    provider_type: "mistral-voxtral",
    display_name: "Mistral Voxtral",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::GlobalCloud,
    console_url: "https://console.mistral.ai/api-keys",
    default_url: MISTRAL_VOXTRAL_DEFAULT_URL,
    default_model: MISTRAL_VOXTRAL_DEFAULT_MODEL,
    key_help: "Mistral API Key（本地回环兼容网关可留空）",
    url_help: "默认 https://api.mistral.ai/v1/audio/transcriptions；填 /v1 会自动补全路径",
    model_help: "默认 voxtral-mini-transcribe-3-0",
    default_strip_diarization: false,
    default_allow_empty_key: false,
};

const PRESET_LOCAL_WHISPER: AudioPreset = AudioPreset {
    provider_type: "local-whisper",
    display_name: "本地离线服务（whisper.cpp / vLLM）",
    verification_badge: "按兼容协议实现 · 本地离线",
    category: ProviderCategory::LocalAndCustom,
    console_url: "",
    default_url: LOCAL_WHISPER_DEFAULT_URL,
    default_model: LOCAL_WHISPER_DEFAULT_MODEL,
    key_help: "本地离线服务默认可留空（如服务启用鉴权再填写）",
    url_help: "支持 whisper.cpp、faster-whisper-server、Speaches、vLLM；填 /v1 会自动补全路径",
    model_help: "默认 whisper-1（按本地服务实际加载的模型名修改）",
    default_strip_diarization: false,
    default_allow_empty_key: false,
};

fn preset_for(provider_type: &str) -> &'static AudioPreset {
    match provider_type {
        "moss" => &PRESET_MOSS,
        "siliconflow" => &PRESET_SILICONFLOW,
        "groq" => &PRESET_GROQ,
        "mistral-voxtral" => &PRESET_MISTRAL_VOXTRAL,
        "local-whisper" => &PRESET_LOCAL_WHISPER,
        _ => &PRESET_OPENAI_WHISPER,
    }
}

fn build_preset_meta(preset: &AudioPreset) -> ProviderMeta {
    let mut fields = vec![
        FieldDef {
            key: "api_key".to_string(),
            label: "API Key".to_string(),
            help: preset.key_help.to_string(),
            field_type: FieldType::Secret,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: true,
        },
        FieldDef {
            key: "base_url".to_string(),
            label: "接口地址（Base URL）".to_string(),
            help: preset.url_help.to_string(),
            field_type: FieldType::Text,
            default: preset.default_url.to_string(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        },
        FieldDef {
            key: "model".to_string(),
            label: "模型名".to_string(),
            help: preset.model_help.to_string(),
            field_type: FieldType::Text,
            default: preset.default_model.to_string(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        },
    ];

    if preset.default_strip_diarization {
        fields.push(FieldDef {
            key: "strip_diarization_tags".to_string(),
            label: "自动清理说话人与时间戳标记".to_string(),
            help: "去除 [S01]、[0.11] 等转写标记，保留代码方括号".to_string(),
            field_type: FieldType::Select,
            default: "true".to_string(),
            options: vec!["true".to_string(), "false".to_string()],
            labels: vec!["开启".to_string(), "关闭".to_string()],
            secret: false,
        });
    } else {
        fields.push(FieldDef {
            key: "auth_header".to_string(),
            label: "自定义认证头（可选）".to_string(),
            help: "留空使用 Authorization".to_string(),
            field_type: FieldType::Text,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        });
        fields.push(FieldDef {
            key: "auth_prefix".to_string(),
            label: "认证头前缀（可选）".to_string(),
            help: "默认 Authorization 使用 \"Bearer \"；自定义认证头默认无前缀".to_string(),
            field_type: FieldType::Text,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        });
        fields.push(FieldDef {
            key: "allow_empty_key".to_string(),
            label: "允许非回环地址留空 API Key".to_string(),
            help: "仅在无鉴权的内网兼容网关下开启".to_string(),
            field_type: FieldType::Select,
            default: if preset.default_allow_empty_key {
                "true".to_string()
            } else {
                "false".to_string()
            },
            options: vec!["false".to_string(), "true".to_string()],
            labels: vec!["关闭".to_string(), "开启".to_string()],
            secret: false,
        });
    }

    ProviderMeta {
        display_name: preset.display_name.to_string(),
        is_streaming: false,
        verification_badge: preset.verification_badge.to_string(),
        category: preset.category,
        console_url: preset.console_url.to_string(),
        fields,
    }
}

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 3_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const TEST_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROMPT_HOTWORDS: usize = 64;
const MAX_PROMPT_CHARS: usize = 240;
const MAX_ERROR_SNIPPET_CHARS: usize = 240;

pub fn meta_moss() -> ProviderMeta {
    build_preset_meta(&PRESET_MOSS)
}

pub fn create_moss(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("moss", common, cfg)
}

pub fn meta_siliconflow() -> ProviderMeta {
    build_preset_meta(&PRESET_SILICONFLOW)
}

pub fn create_siliconflow(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("siliconflow", common, cfg)
}

pub fn meta_openai_whisper() -> ProviderMeta {
    build_preset_meta(&PRESET_OPENAI_WHISPER)
}

pub fn create_openai_whisper(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("openai-whisper", common, cfg)
}

pub fn meta_groq() -> ProviderMeta {
    build_preset_meta(&PRESET_GROQ)
}

pub fn create_groq(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("groq", common, cfg)
}

pub fn meta_mistral_voxtral() -> ProviderMeta {
    build_preset_meta(&PRESET_MISTRAL_VOXTRAL)
}

pub fn create_mistral_voxtral(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("mistral-voxtral", common, cfg)
}

pub fn meta_local_whisper() -> ProviderMeta {
    build_preset_meta(&PRESET_LOCAL_WHISPER)
}

pub fn create_local_whisper(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client("local-whisper", common, cfg)
}

/// Sends a 0.5-second 16 kHz silent WAV probe to verify endpoint reachability and auth.
/// HTTP 200 with an empty transcript is treated as a healthy connection.
pub async fn test_openai_audio_connection(
    provider_type: &str,
    cfg: &BTreeMap<String, String>,
) -> Result<String, AsrError> {
    let resolved = ResolvedConfig::from_cfg(provider_type, cfg)?;
    let http = build_http_client(TEST_CONNECTION_TIMEOUT)?;
    let wav = silent_test_wav();
    let started = Instant::now();
    let common = AsrCommon::default();
    let _text = send_transcription_request(&http, &resolved, &common, wav).await?;
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(format!(
        "连接成功 ({latency_ms} ms，模型：{}，端点：{})",
        resolved.model,
        strip_url_query(&resolved.endpoint)
    ))
}

#[derive(Clone)]
struct ResolvedConfig {
    provider_label: String,
    endpoint: String,
    model: String,
    auth: Option<(HeaderName, HeaderValue)>,
    strip_diarization_tags: bool,
    timeout: Duration,
    fallback_lang: String,
}

impl ResolvedConfig {
    fn from_cfg(provider_type: &str, cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let preset = preset_for(provider_type);
        let provider_label = preset.provider_type;

        let raw_url = non_empty_trimmed(cfg, "base_url")
            .or_else(|| non_empty_trimmed(cfg, "endpoint"))
            .unwrap_or(preset.default_url);
        let endpoint = normalize_audio_transcriptions_url(raw_url)?;

        let model = non_empty_trimmed(cfg, "model")
            .unwrap_or(preset.default_model)
            .to_string();

        let api_key = cfg
            .get("api_key")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let allow_empty_key = match non_empty_trimmed(cfg, "allow_empty_key") {
            Some(v) => v.eq_ignore_ascii_case("true") || v == "1",
            None => preset.default_allow_empty_key,
        };

        if api_key.is_empty() && !is_loopback_url(&endpoint) && !allow_empty_key {
            return Err(AsrError::Config(format!(
                "{provider_label}: 请填写 API Key（本地回环地址 localhost/127.0.0.1 可留空）"
            )));
        }

        let auth = if api_key.is_empty() {
            None
        } else {
            let header_name_raw = non_empty_trimmed(cfg, "auth_header").unwrap_or("Authorization");
            let header_name = HeaderName::from_bytes(header_name_raw.as_bytes()).map_err(|e| {
                AsrError::Config(format!(
                    "{provider_label}: invalid auth_header {header_name_raw:?}: {e}"
                ))
            })?;
            // Preserve explicit `Some("")` prefix from `to_cfg_map()` so raw tokens work verbatim.
            let prefix = match cfg.get("auth_prefix") {
                Some(explicit) => explicit.as_str(),
                None if header_name_raw.eq_ignore_ascii_case("authorization") => "Bearer ",
                None => "",
            };
            let header_value_str = format!("{prefix}{api_key}");
            let header_value = HeaderValue::from_str(&header_value_str).map_err(|e| {
                AsrError::Config(format!(
                    "{provider_label}: invalid auth header value for {header_name_raw:?}: {e}"
                ))
            })?;
            Some((header_name, header_value))
        };

        let strip_diarization_tags = match non_empty_trimmed(cfg, "strip_diarization_tags") {
            Some(v) => v.eq_ignore_ascii_case("true") || v == "1",
            None => preset.default_strip_diarization,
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
            provider_label: provider_label.to_string(),
            endpoint,
            model,
            auth,
            strip_diarization_tags,
            timeout: Duration::from_millis(timeout_ms),
            fallback_lang,
        })
    }
}

fn non_empty_trimmed<'a>(cfg: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    cfg.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// Normalizes an OpenAI-compatible audio transcription endpoint URL:
/// appends `/audio/transcriptions` when the path ends in `/v1`, leaving explicit paths verbatim.
pub fn normalize_audio_transcriptions_url(raw: &str) -> Result<String, AsrError> {
    let mut url = Url::parse(raw.trim()).map_err(|e| {
        AsrError::Config(format!("invalid endpoint URL {:?}: {e}", strip_url_query(raw)))
    })?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(AsrError::Config(format!(
            "unsupported endpoint URL scheme {:?}: expected http or https",
            url.scheme()
        )));
    }
    let trimmed_path = url.path().trim_end_matches('/');
    if trimmed_path.ends_with("/v1") {
        let new_path = format!("{trimmed_path}/audio/transcriptions");
        url.set_path(&new_path);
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

async fn send_transcription_request(
    http: &reqwest::Client,
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    wav_bytes: Vec<u8>,
) -> Result<String, AsrError> {
    let mut form = Form::new()
        .text("model", cfg.model.clone())
        .text("response_format", "json");

    let raw_lang = if !common.language.trim().is_empty() {
        common.language.as_str()
    } else {
        cfg.fallback_lang.as_str()
    };
    let lang = normalize_iso639_lang(raw_lang);
    if !lang.is_empty() && lang != "auto" {
        form = form.text("language", lang);
    }

    if let Some(prompt) = build_prompt(&common.hotwords, &common.context_prompt) {
        form = form.text("prompt", prompt);
    }

    let file_part = Part::bytes(wav_bytes)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|e| AsrError::Protocol(format!("build WAV multipart part: {e}")))?;
    form = form.part("file", file_part);

    let mut req = http.post(&cfg.endpoint).multipart(form);
    if let Some((ref name, ref value)) = cfg.auth {
        req = req.header(name.clone(), value.clone());
    }

    let resp = req.send().await.map_err(|e| {
        let safe_err = e.without_url();
        if safe_err.is_timeout() {
            AsrError::Timeout(format!(
                "{}: request timed out: {safe_err}",
                cfg.provider_label
            ))
        } else {
            AsrError::Network(format!(
                "{}: request failed: {safe_err}",
                cfg.provider_label
            ))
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
        let msg = format!("{}: HTTP {code}: {snippet}", cfg.provider_label);
        return if code == 401 || code == 403 {
            Err(AsrError::Auth(msg))
        } else if code == 404 {
            Err(AsrError::Network(format!(
                "{}: HTTP 404（请检查接口地址或模型名）：{snippet}",
                cfg.provider_label
            )))
        } else {
            Err(AsrError::Network(msg))
        };
    }

    parse_transcription_response(&body, &content_type)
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

fn parse_transcription_response(body: &[u8], content_type: &str) -> Result<String, AsrError> {
    let raw = String::from_utf8_lossy(body);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(text) = value.get("text").and_then(Value::as_str) {
            return Ok(text.to_string());
        }
        if let Some(segments) = value.get("segments").and_then(Value::as_array) {
            let mut joined = String::new();
            for seg in segments {
                if let Some(seg_text) = seg.get("text").and_then(Value::as_str) {
                    joined.push_str(seg_text);
                }
            }
            return Ok(joined.trim().to_string());
        }
        let snippet = truncate_utf8(trimmed, MAX_ERROR_SNIPPET_CHARS);
        return Err(AsrError::Protocol(format!(
            "unexpected JSON transcription response: {snippet}"
        )));
    }

    if content_type.to_ascii_lowercase().starts_with("text/html") {
        let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        return Err(AsrError::Protocol(format!(
            "unexpected HTML response instead of JSON transcript: {snippet}"
        )));
    }

    Ok(trimmed.to_string())
}

fn create_client(
    provider_type: &str,
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let resolved = ResolvedConfig::from_cfg(provider_type, &cfg)?;
    let http = build_http_client(resolved.timeout)?;
    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(OpenAiAudioClient {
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

struct OpenAiAudioClient {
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
impl AsrClient for OpenAiAudioClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        info!(
            provider = %self.cfg.provider_label,
            endpoint = %strip_url_query(&self.cfg.endpoint),
            model = %self.cfg.model,
            "openai_audio ASR client ready"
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
                    "{}: audio payload exceeds max batch size ({MAX_BATCH_PCM_BYTES} bytes)",
                    self.cfg.provider_label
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

        // Spawn upload so `send_audio(..., true)` returns promptly within coordinator's 3s budget.
        let http = self.http.clone();
        let cfg = self.cfg.clone();
        let common = self.common.clone();
        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        struct LatchGuard(CompletionLatch);
        impl Drop for LatchGuard {
            fn drop(&mut self) {
                self.0.mark_done();
            }
        }

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch);
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    debug!(provider = %cfg.provider_label, "openai_audio upload canceled");
                    None
                }
                res = async {
                    let wav = {
                        let w = pcm16_to_wav(&pcm_all, 16_000, 1)?;
                        drop(pcm_all);
                        w
                    };
                    send_transcription_request(&http, &cfg, &common, wav).await
                } => Some(res),
            };

            match outcome {
                Some(Ok(raw_text)) if !cancel.is_cancelled() => {
                    let cleaned = if cfg.strip_diarization_tags {
                        strip_diarization_and_timestamps(&raw_text)
                    } else {
                        raw_text
                    };
                    let text = cleaned.trim().to_string();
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
    use std::time::Duration;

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

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    #[tokio::test]
    async fn moss_sends_multipart_wav_and_strips_speaker_tags() {
        let resp = serde_json::json!({ "text": "[S01] [0.11] 你好 arr[0] [INFO]" })
            .to_string()
            .into_bytes();
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", &resp).await;

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "sk-moss-test".to_string());
        // Smart suffixing: /v1 -> /v1/audio/transcriptions
        cfg.insert("base_url".to_string(), format!("{base}/v1"));

        let common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Koe".to_string(), "Wayland".to_string()],
            ..Default::default()
        };

        let client = create_moss(common, cfg).expect("create_moss");
        let mut rx = client.results();
        client.connect().await.expect("connect");

        let pcm1 = vec![0u8; 320];
        let pcm2 = vec![1u8; 320];
        client.send_audio(&pcm1, false).await.expect("chunk 1");
        tokio::time::timeout(Duration::from_secs(1), client.send_audio(&pcm2, true))
            .await
            .expect("send_audio(is_last=true) must return promptly")
            .expect("chunk 2");

        client.wait_final().await.expect("wait_final");
        let req = server.await.unwrap();

        assert_eq!(req.method_path, "POST /v1/audio/transcriptions HTTP/1.1");
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer sk-moss-test")
        );
        let body_lossy = String::from_utf8_lossy(&req.body);
        assert!(body_lossy.contains("name=\"model\""), "missing model field");
        assert!(
            body_lossy.contains(MOSS_DEFAULT_MODEL),
            "missing default MOSS model"
        );
        assert!(
            body_lossy.contains("name=\"language\""),
            "missing language field"
        );
        assert!(body_lossy.contains("\r\n\r\nzh\r\n"), "expected language=zh");
        assert!(
            body_lossy.contains("name=\"prompt\""),
            "missing prompt field"
        );
        assert!(
            body_lossy.contains("Koe, Wayland"),
            "missing hotword prompt content"
        );
        assert!(
            body_lossy.contains("name=\"response_format\""),
            "missing response_format"
        );
        assert!(
            body_lossy.contains("\r\n\r\njson\r\n"),
            "expected response_format=json"
        );
        assert!(
            body_lossy.contains("name=\"file\"; filename=\"audio.wav\""),
            "missing audio.wav file part"
        );
        let riff_pos = find_bytes(&req.body, b"RIFF").expect("file part must contain RIFF header");
        assert_eq!(&req.body[riff_pos + 8..riff_pos + 12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(req.body[riff_pos + 40..riff_pos + 44].try_into().unwrap()),
            640
        );

        assert_eq!(client.last_text(), "你好 arr[0] [INFO]");
        let delivered = rx.try_recv().expect("final result broadcast");
        assert!(delivered.is_final);
        assert!(delivered.error.is_none());
        assert_eq!(delivered.text, "你好 arr[0] [INFO]");

        client.close().await.expect("close");
    }

    #[tokio::test]
    async fn whisper_allows_empty_key_on_localhost_and_custom_auth_header() {
        // 1) Localhost with empty api_key sends no auth header and accepts plain-text response.
        let (base, server) = spawn_mock_http_server(
            "200 OK",
            "text/plain; charset=utf-8",
            "  hello local  ".as_bytes(),
        )
        .await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_openai_whisper(AsrCommon::default(), cfg).expect("localhost empty key");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert!(!req.headers.contains_key("authorization"));
        assert_eq!(client.last_text(), "hello local");

        // 2) Custom auth header with explicit empty prefix sends raw token and supports verbose_json.
        let verbose = serde_json::json!({
            "segments": [
                { "text": "Hello" },
                { "text": " world" }
            ]
        })
        .to_string()
        .into_bytes();
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", &verbose).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/custom/transcribe"));
        cfg.insert("api_key".to_string(), "raw-secret-token".to_string());
        cfg.insert("auth_header".to_string(), "X-Gateway-Key".to_string());
        cfg.insert("auth_prefix".to_string(), String::new());
        let client = create_openai_whisper(AsrCommon::default(), cfg).expect("custom header");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert_eq!(req.method_path, "POST /custom/transcribe HTTP/1.1");
        assert_eq!(
            req.headers.get("x-gateway-key").map(String::as_str),
            Some("raw-secret-token")
        );
        assert!(!req.headers.contains_key("authorization"));
        assert_eq!(client.last_text(), "Hello world");

        // 3) Non-loopback without allow_empty_key rejects empty key.
        let mut bad_cfg = BTreeMap::new();
        bad_cfg.insert(
            "base_url".to_string(),
            "https://api.openai.com/v1/audio/transcriptions".to_string(),
        );
        assert!(matches!(
            create_openai_whisper(AsrCommon::default(), bad_cfg),
            Err(AsrError::Config(_))
        ));

        // 4) Non-JSON HTML 502 with multi-byte UTF-8 produces bounded error without panicking.
        let html_502 = format!(
            "<html><body>网关错误：{}</body></html>",
            "上游超时".repeat(120)
        )
        .into_bytes();
        let (base, server) = spawn_mock_http_server("502 Bad Gateway", "text/html", &html_502).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_openai_whisper(AsrCommon::default(), cfg).expect("502 client");
        let mut rx = client.results();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        let err = client.wait_final().await.expect_err("expected 502 error");
        let _ = server.await.unwrap();
        match err {
            AsrError::Network(msg) | AsrError::Protocol(msg) => {
                assert!(msg.contains("502"), "expected 502 in {msg}");
                assert!(
                    msg.chars().count() < 320,
                    "expected bounded UTF-8 error message, got {} chars",
                    msg.chars().count()
                );
            }
            other => panic!("expected Network or Protocol error, got {other:?}"),
        }
        let evt = rx.try_recv().expect("error broadcast");
        assert!(evt.error.is_some());
    }

    #[tokio::test]
    async fn test_connection_succeeds_on_empty_silence_200_and_reports_401() {
        let ok_body = br#"{"text":""}"#;
        let (base_ok, server_ok) = spawn_mock_http_server("200 OK", "application/json", ok_body).await;
        let mut ok_cfg = BTreeMap::new();
        ok_cfg.insert(
            "base_url".to_string(),
            format!("{base_ok}/v1/audio/transcriptions?token=SECRET"),
        );
        ok_cfg.insert("api_key".to_string(), "sk-valid".to_string());
        let summary = test_openai_audio_connection("moss", &ok_cfg)
            .await
            .expect("empty silence 200 must succeed");
        assert!(!summary.is_empty());
        assert!(
            !summary.contains("SECRET"),
            "probe message must redact query string: {summary}"
        );
        let req = server_ok.await.unwrap();
        let riff_pos = find_bytes(&req.body, b"RIFF").expect("silent test wav RIFF");
        assert_eq!(
            u32::from_le_bytes(req.body[riff_pos + 40..riff_pos + 44].try_into().unwrap()),
            16_000
        );

        let err_body = br#"{"error":{"message":"Invalid API key"}}"#;
        let (base_err, server_err) =
            spawn_mock_http_server("401 Unauthorized", "application/json", err_body).await;
        let mut err_cfg = BTreeMap::new();
        err_cfg.insert("base_url".to_string(), format!("{base_err}/v1"));
        err_cfg.insert("api_key".to_string(), "sk-bad".to_string());
        let err = test_openai_audio_connection("openai-whisper", &err_cfg)
            .await
            .expect_err("401 must return error");
        let _ = server_err.await.unwrap();
        assert!(
            matches!(err, AsrError::Auth(ref m) if m.contains("401")),
            "expected Auth error with 401, got {err:?}"
        );
    }

    #[tokio::test]
    async fn close_cancels_inflight_http_request_promptly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _slow = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("http://{addr}/v1"));
        let client = create_openai_whisper(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        tokio::time::timeout(Duration::from_millis(500), client.close())
            .await
            .expect("close() must cancel in-flight HTTP upload immediately")
            .unwrap();
        tokio::time::timeout(Duration::from_millis(500), client.wait_final())
            .await
            .expect("wait_final() must unblock after close()")
            .unwrap();
    }

    #[tokio::test]
    async fn curated_presets_use_expected_defaults_and_send_multipart() {
        let cases = [
            (
                "siliconflow",
                SILICONFLOW_DEFAULT_URL,
                SILICONFLOW_DEFAULT_MODEL,
                false,
            ),
            ("groq", GROQ_DEFAULT_URL, GROQ_DEFAULT_MODEL, false),
            (
                "mistral-voxtral",
                MISTRAL_VOXTRAL_DEFAULT_URL,
                MISTRAL_VOXTRAL_DEFAULT_MODEL,
                false,
            ),
            (
                "local-whisper",
                LOCAL_WHISPER_DEFAULT_URL,
                LOCAL_WHISPER_DEFAULT_MODEL,
                true,
            ),
        ];
        for (ptype, expected_url, expected_model, allow_empty) in cases {
            let resolved = ResolvedConfig::from_cfg(
                ptype,
                &if allow_empty {
                    BTreeMap::new()
                } else {
                    BTreeMap::from([("api_key".to_string(), "sk-test".to_string())])
                },
            )
            .unwrap_or_else(|e| panic!("{ptype} defaults should resolve: {e}"));
            assert_eq!(resolved.endpoint, expected_url, "{ptype} default URL");
            assert_eq!(resolved.model, expected_model, "{ptype} default model");
            assert!(!resolved.strip_diarization_tags, "{ptype} strip default");
        }

        // Non-loopback local-whisper still requires API key unless allow_empty_key=true.
        assert!(matches!(
            ResolvedConfig::from_cfg(
                "local-whisper",
                &BTreeMap::from([(
                    "base_url".to_string(),
                    "https://remote.example.com/v1/audio/transcriptions".to_string(),
                )]),
            ),
            Err(AsrError::Config(_))
        ));

        // Verify a curated preset posts its default model via loopback.
        let resp = br#"{"text":"ok-groq"}"#;
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", resp).await;
        let cfg = BTreeMap::from([
            ("base_url".to_string(), format!("{base}/openai/v1")),
            ("api_key".to_string(), "gsk-test".to_string()),
        ]);
        let client = create_groq(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 320], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert_eq!(
            req.method_path,
            "POST /openai/v1/audio/transcriptions HTTP/1.1"
        );
        let body = String::from_utf8_lossy(&req.body);
        assert!(body.contains(GROQ_DEFAULT_MODEL));
        assert_eq!(client.last_text(), "ok-groq");
    }
}
