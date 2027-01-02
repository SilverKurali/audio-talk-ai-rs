use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

use crate::util::{BackgroundTask, CompletionLatch, ensure_rustls_crypto_provider};
use crate::wav::{
    MAX_BATCH_PCM_BYTES, is_loopback_url, pcm16_to_wav, silent_test_wav, strip_url_query,
    truncate_utf8,
};

pub const MIMO_DEFAULT_URL: &str = "https://api.xiaomimimo.com/v1/chat/completions";
pub const MIMO_TOKEN_PLAN_URL: &str = "https://token-plan-cn.xiaomimimo.com/v1/chat/completions";
pub const MIMO_DEFAULT_MODEL: &str = "mimo-v2.5-asr";
pub const DASHSCOPE_QWEN_ASR_DEFAULT_URL: &str =
    "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions";
pub const DASHSCOPE_QWEN_ASR_DEFAULT_MODEL: &str = "qwen3-asr-flash";
pub const GEMINI_ASR_DEFAULT_URL: &str =
    "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
pub const GEMINI_ASR_DEFAULT_MODEL: &str = "gemini-2.5-flash";

const PROVIDER_MIMO: &str = "xiaomi-mimo-asr";
const PROVIDER_MIMO_TOKEN_PLAN: &str = "xiaomi-mimo-asr-TokenPlan";
const PROVIDER_DASHSCOPE_QWEN: &str = "dashscope-qwen-asr";
const PROVIDER_GEMINI: &str = "gemini-asr";
const GEMINI_TRANSCRIBE_PROMPT: &str =
    "Transcribe the speech accurately in its original language. Output only the transcript text without commentary.";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 3_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const TEST_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ERROR_SNIPPET_CHARS: usize = 240;

#[derive(Clone, Copy)]
struct ChatAsrPreset {
    provider_type: &'static str,
    display_name: &'static str,
    verification_badge: &'static str,
    category: ProviderCategory,
    console_url: &'static str,
    default_url: &'static str,
    default_model: &'static str,
    default_auth_header: &'static str,
    default_auth_prefix: &'static str,
    key_help: &'static str,
    url_help: &'static str,
    model_help: &'static str,
    send_asr_options: bool,
    include_text_prompt: bool,
    use_audio_data_uri: bool,
}

const PRESET_MIMO: ChatAsrPreset = ChatAsrPreset {
    provider_type: PROVIDER_MIMO,
    display_name: "小米 MiMo ASR",
    verification_badge: "按已验证客户端协议实现 · 录完转写",
    category: ProviderCategory::ChinaCloud,
    console_url: "https://platform.xiaomimimo.com/console",
    default_url: MIMO_DEFAULT_URL,
    default_model: MIMO_DEFAULT_MODEL,
    default_auth_header: "api-key",
    default_auth_prefix: "",
    key_help: "小米 MiMo API Key（本地回环兼容网关可留空）",
    url_help: "默认使用小米 MiMo 标准节点；填 /v1 结尾会自动补全 /chat/completions",
    model_help: "当前默认 mimo-v2.5-asr",
    send_asr_options: true,
    include_text_prompt: false,
    use_audio_data_uri: true,
};

const PRESET_MIMO_TOKEN_PLAN: ChatAsrPreset = ChatAsrPreset {
    provider_type: PROVIDER_MIMO_TOKEN_PLAN,
    display_name: "小米 MiMo ASR（Token Plan）",
    verification_badge: "按已验证客户端协议实现 · 录完转写",
    category: ProviderCategory::ChinaCloud,
    console_url: "https://platform.xiaomimimo.com/console",
    default_url: MIMO_TOKEN_PLAN_URL,
    default_model: MIMO_DEFAULT_MODEL,
    default_auth_header: "api-key",
    default_auth_prefix: "",
    key_help: "小米 MiMo API Key（本地回环兼容网关可留空）",
    url_help: "默认使用 Token Plan 国内节点；填 /v1 结尾会自动补全 /chat/completions",
    model_help: "当前默认 mimo-v2.5-asr",
    send_asr_options: true,
    include_text_prompt: false,
    use_audio_data_uri: true,
};

const PRESET_DASHSCOPE_QWEN: ChatAsrPreset = ChatAsrPreset {
    provider_type: PROVIDER_DASHSCOPE_QWEN,
    display_name: "阿里云百炼 Qwen3-ASR",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::ChinaCloud,
    console_url: "https://bailian.console.aliyun.com/",
    default_url: DASHSCOPE_QWEN_ASR_DEFAULT_URL,
    default_model: DASHSCOPE_QWEN_ASR_DEFAULT_MODEL,
    default_auth_header: "Authorization",
    default_auth_prefix: "Bearer ",
    key_help: "阿里云百炼 DashScope API Key（使用 Authorization: Bearer 认证）",
    url_help: "默认使用百炼 OpenAI 兼容端点；填 /v1 结尾会自动补全 /chat/completions",
    model_help: "当前默认 qwen3-asr-flash",
    send_asr_options: true,
    include_text_prompt: false,
    use_audio_data_uri: true,
};

const PRESET_GEMINI: ChatAsrPreset = ChatAsrPreset {
    provider_type: PROVIDER_GEMINI,
    display_name: "Google Gemini 语音转写",
    verification_badge: "按官方协议实现 · 录完转写",
    category: ProviderCategory::GlobalCloud,
    console_url: "https://aistudio.google.com/apikey",
    default_url: GEMINI_ASR_DEFAULT_URL,
    default_model: GEMINI_ASR_DEFAULT_MODEL,
    default_auth_header: "Authorization",
    default_auth_prefix: "Bearer ",
    key_help: "Google AI Studio Gemini API Key（使用 Authorization: Bearer 认证）",
    url_help: "默认使用 Gemini OpenAI 兼容端点",
    model_help: "当前默认 gemini-2.5-flash",
    send_asr_options: false,
    include_text_prompt: true,
    use_audio_data_uri: false,
};

fn preset_for(provider_type: &str) -> &'static ChatAsrPreset {
    match provider_type {
        PROVIDER_MIMO_TOKEN_PLAN => &PRESET_MIMO_TOKEN_PLAN,
        PROVIDER_DASHSCOPE_QWEN => &PRESET_DASHSCOPE_QWEN,
        PROVIDER_GEMINI => &PRESET_GEMINI,
        _ => &PRESET_MIMO,
    }
}

fn build_preset_meta(preset: &ChatAsrPreset) -> ProviderMeta {
    ProviderMeta {
        display_name: preset.display_name.to_string(),
        is_streaming: false,
        verification_badge: preset.verification_badge.to_string(),
        category: preset.category,
        console_url: preset.console_url.to_string(),
        fields: vec![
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
        ],
    }
}

pub fn meta_mimo() -> ProviderMeta {
    build_preset_meta(&PRESET_MIMO)
}

pub fn create_mimo(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(PROVIDER_MIMO, common, cfg)
}

pub fn meta_mimo_token_plan() -> ProviderMeta {
    build_preset_meta(&PRESET_MIMO_TOKEN_PLAN)
}

pub fn create_mimo_token_plan(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(PROVIDER_MIMO_TOKEN_PLAN, common, cfg)
}

pub fn meta_dashscope_qwen_asr() -> ProviderMeta {
    build_preset_meta(&PRESET_DASHSCOPE_QWEN)
}

pub fn create_dashscope_qwen_asr(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(PROVIDER_DASHSCOPE_QWEN, common, cfg)
}

pub fn meta_gemini_asr() -> ProviderMeta {
    build_preset_meta(&PRESET_GEMINI)
}

pub fn create_gemini_asr(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_client(PROVIDER_GEMINI, common, cfg)
}

/// Sends a 0.5-second 16 kHz silent WAV probe to verify endpoint reachability and auth.
/// HTTP 200 with an empty transcript is treated as a healthy connection.
pub async fn test_mimo_connection(
    provider_type: &str,
    cfg: &BTreeMap<String, String>,
) -> Result<String, AsrError> {
    let resolved = ResolvedConfig::from_cfg(provider_type, cfg)?;
    let http = build_http_client(TEST_CONNECTION_TIMEOUT)?;
    let wav = silent_test_wav();
    let started = Instant::now();
    let common = AsrCommon::default();
    let _text = send_mimo_request(&http, &resolved, &common, wav).await?;
    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(format!(
        "连接成功 ({latency_ms} ms，模型：{}，端点：{})",
        resolved.model,
        strip_url_query(&resolved.endpoint)
    ))
}

/// Normalizes a MiMo / OpenAI-compatible chat-completions endpoint URL:
/// appends `/chat/completions` when the path ends in `/v1`, preserving query parameters.
pub fn normalize_chat_completions_url(raw: &str) -> Result<String, AsrError> {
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
        let new_path = format!("{trimmed_path}/chat/completions");
        url.set_path(&new_path);
    }
    Ok(url.to_string())
}

#[derive(Clone)]
struct ResolvedConfig {
    provider_label: String,
    endpoint: String,
    model: String,
    auth: Option<(HeaderName, HeaderValue)>,
    timeout: Duration,
    fallback_lang: String,
    send_asr_options: bool,
    include_text_prompt: bool,
    use_audio_data_uri: bool,
}

impl ResolvedConfig {
    fn from_cfg(provider_type: &str, cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let preset = preset_for(provider_type);
        let provider_label = preset.provider_type;

        let raw_url = non_empty_trimmed(cfg, "base_url")
            .or_else(|| non_empty_trimmed(cfg, "endpoint"))
            .unwrap_or(preset.default_url);
        let endpoint = normalize_chat_completions_url(raw_url)?;

        let model = non_empty_trimmed(cfg, "model")
            .unwrap_or(preset.default_model)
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
                "{provider_label}: 请填写 API Key（本地回环地址 localhost/127.0.0.1 可留空）"
            )));
        }

        let auth = if api_key.is_empty() {
            None
        } else {
            let header_name_raw =
                non_empty_trimmed(cfg, "auth_header").unwrap_or(preset.default_auth_header);
            let header_name = HeaderName::from_bytes(header_name_raw.as_bytes()).map_err(|e| {
                AsrError::Config(format!(
                    "{provider_label}: invalid auth_header {header_name_raw:?}: {e}"
                ))
            })?;
            // Preserve explicit `Some("")` prefix from `to_cfg_map()` so raw tokens work verbatim.
            let prefix = match cfg.get("auth_prefix") {
                Some(explicit) => explicit.as_str(),
                None if header_name_raw.eq_ignore_ascii_case(preset.default_auth_header) => {
                    preset.default_auth_prefix
                }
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
            timeout: Duration::from_millis(timeout_ms),
            fallback_lang,
            send_asr_options: preset.send_asr_options,
            include_text_prompt: preset.include_text_prompt,
            use_audio_data_uri: preset.use_audio_data_uri,
        })
    }
}

fn non_empty_trimmed<'a>(cfg: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    cfg.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn normalize_mimo_lang(lang: &str) -> &'static str {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        "zh"
    } else if lower.starts_with("en") {
        "en"
    } else {
        "auto"
    }
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, AsrError> {
    ensure_rustls_crypto_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| AsrError::Network(format!("build HTTP client: {e}")))
}

fn build_request_body(cfg: &ResolvedConfig, common: &AsrCommon, wav_bytes: &[u8]) -> Value {
    let b64 = BASE64_STANDARD.encode(wav_bytes);
    let hotwords: Vec<&str> = common
        .hotwords
        .iter()
        .map(|w| w.trim())
        .filter(|w| !w.is_empty())
        .collect();

    let mut content = Vec::with_capacity(if cfg.include_text_prompt { 2 } else { 1 });
    if cfg.include_text_prompt {
        let prompt_text = if hotwords.is_empty() {
            GEMINI_TRANSCRIBE_PROMPT.to_string()
        } else {
            format!(
                "{GEMINI_TRANSCRIBE_PROMPT} Vocabulary hints: {}.",
                hotwords.join(", ")
            )
        };
        content.push(json!({
            "type": "text",
            "text": prompt_text
        }));
    }
    let audio_data = if cfg.use_audio_data_uri {
        format!("data:audio/wav;base64,{b64}")
    } else {
        b64
    };
    content.push(json!({
        "type": "input_audio",
        "input_audio": {
            "data": audio_data,
            "format": "wav"
        }
    }));

    let mut body = Map::new();
    body.insert("model".to_string(), Value::String(cfg.model.clone()));
    body.insert(
        "messages".to_string(),
        json!([{
            "role": "user",
            "content": content
        }]),
    );

    if cfg.send_asr_options {
        let raw_lang = if !common.language.trim().is_empty() {
            common.language.as_str()
        } else {
            cfg.fallback_lang.as_str()
        };
        let lang = normalize_mimo_lang(raw_lang);
        let mut asr_options = Map::new();
        asr_options.insert("language".to_string(), Value::String(lang.to_string()));
        if !hotwords.is_empty() {
            asr_options.insert(
                "hotwords".to_string(),
                Value::Array(
                    hotwords
                        .into_iter()
                        .map(|w| Value::String(w.to_string()))
                        .collect(),
                ),
            );
        }
        body.insert("asr_options".to_string(), Value::Object(asr_options));
    }

    Value::Object(body)
}

async fn send_mimo_request(
    http: &reqwest::Client,
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    wav_bytes: Vec<u8>,
) -> Result<String, AsrError> {
    let payload = build_request_body(cfg, common, &wav_bytes);
    drop(wav_bytes);
    let mut req = http.post(&cfg.endpoint).json(&payload);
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

    parse_mimo_response(&cfg.provider_label, &body, &content_type)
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

fn parse_mimo_response(
    provider_label: &str,
    body: &[u8],
    content_type: &str,
) -> Result<String, AsrError> {
    let raw = String::from_utf8_lossy(body);
    let trimmed = raw.trim();
    if content_type.to_ascii_lowercase().starts_with("text/html") {
        let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        return Err(AsrError::Protocol(format!(
            "{provider_label}: unexpected HTML response instead of JSON: {snippet}"
        )));
    }

    let value: Value = serde_json::from_str(trimmed).map_err(|e| {
        let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
        AsrError::Protocol(format!(
            "{provider_label}: invalid JSON response ({e}): {snippet}"
        ))
    })?;

    let choices = value
        .get("choices")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty())
        .ok_or_else(|| {
            let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
            AsrError::Protocol(format!(
                "{provider_label}: empty choices in response: {snippet}"
            ))
        })?;

    let message = choices[0]
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            let snippet = truncate_utf8(&trimmed.replace(['\r', '\n'], " "), MAX_ERROR_SNIPPET_CHARS);
            AsrError::Protocol(format!(
                "{provider_label}: missing message object in response: {snippet}"
            ))
        })?;

    match message.get("content") {
        Some(Value::String(s)) => Ok(s.trim().to_string()),
        Some(Value::Null) | None => Ok(String::new()),
        Some(other) => {
            let snippet = truncate_utf8(&other.to_string(), MAX_ERROR_SNIPPET_CHARS);
            Err(AsrError::Protocol(format!(
                "{provider_label}: unexpected message.content value: {snippet}"
            )))
        }
    }
}

fn create_client(
    provider_type: &str,
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let resolved = ResolvedConfig::from_cfg(provider_type, &cfg)?;
    let http = build_http_client(resolved.timeout)?;
    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(MimoClient {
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

struct MimoClient {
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
impl AsrClient for MimoClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        info!(
            provider = %self.cfg.provider_label,
            endpoint = %strip_url_query(&self.cfg.endpoint),
            model = %self.cfg.model,
            "MiMo ASR client ready"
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

        // Spawn upload so `send_audio(..., true)` returns promptly within coordinator's budget.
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
                    debug!(provider = %cfg.provider_label, "MiMo ASR upload canceled");
                    None
                }
                res = async {
                    let wav = {
                        let w = pcm16_to_wav(&pcm_all, 16_000, 1)?;
                        drop(pcm_all);
                        w
                    };
                    send_mimo_request(&http, &cfg, &common, wav).await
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
    use std::time::Duration;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use serde_json::Value;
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
    async fn mimo_sends_api_key_header_and_input_audio_with_asr_options() {
        let resp = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "  你好小米 MiMo  "
                }
            }]
        })
        .to_string()
        .into_bytes();
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", &resp).await;

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "sk-mimo-test".to_string());
        cfg.insert("base_url".to_string(), format!("{base}/v1"));

        let common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Koe".to_string(), "Rust".to_string()],
            ..Default::default()
        };

        let client = create_mimo(common, cfg).expect("create_mimo");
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

        assert_eq!(req.method_path, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(
            req.headers.get("api-key").map(String::as_str),
            Some("sk-mimo-test")
        );
        assert!(
            !req.headers.contains_key("authorization"),
            "default MiMo request must not send Authorization header"
        );
        assert_eq!(
            req.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );

        let payload: Value = serde_json::from_slice(&req.body).expect("JSON payload");
        assert_eq!(payload["model"], Value::String(MIMO_DEFAULT_MODEL.to_string()));
        assert_eq!(payload["messages"][0]["role"], "user");
        let content_item = &payload["messages"][0]["content"][0];
        assert_eq!(content_item["type"], "input_audio");
        assert_eq!(content_item["input_audio"]["format"], "wav");
        let data_url = content_item["input_audio"]["data"]
            .as_str()
            .expect("input_audio.data string");
        let b64 = data_url
            .strip_prefix("data:audio/wav;base64,")
            .expect("data URL prefix");
        let wav = BASE64_STANDARD.decode(b64).expect("valid base64 WAV");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            640
        );
        assert_eq!(payload["asr_options"]["language"], "zh");
        assert_eq!(
            payload["asr_options"]["hotwords"],
            serde_json::json!(["Koe", "Rust"])
        );

        assert_eq!(client.last_text(), "你好小米 MiMo");
        let delivered = rx.try_recv().expect("final result broadcast");
        assert!(delivered.is_final);
        assert!(delivered.error.is_none());
        assert_eq!(delivered.text, "你好小米 MiMo");

        client.close().await.expect("close");
    }

    #[tokio::test]
    async fn mimo_token_plan_uses_cn_endpoint_and_supports_base_url_normalization() {
        assert_eq!(
            MIMO_DEFAULT_URL,
            "https://api.xiaomimimo.com/v1/chat/completions"
        );
        assert_eq!(
            MIMO_TOKEN_PLAN_URL,
            "https://token-plan-cn.xiaomimimo.com/v1/chat/completions"
        );
        assert_eq!(MIMO_DEFAULT_MODEL, "mimo-v2.5-asr");

        let std_meta = meta_mimo();
        let tp_meta = meta_mimo_token_plan();
        assert!(!std_meta.is_streaming);
        assert!(!tp_meta.is_streaming);
        assert!(!std_meta.display_name.is_empty());
        assert!(!tp_meta.display_name.is_empty());
        assert_eq!(
            std_meta
                .fields
                .iter()
                .find(|f| f.key == "base_url")
                .map(|f| f.default.as_str()),
            Some(MIMO_DEFAULT_URL)
        );
        assert_eq!(
            tp_meta
                .fields
                .iter()
                .find(|f| f.key == "base_url")
                .map(|f| f.default.as_str()),
            Some(MIMO_TOKEN_PLAN_URL)
        );
        // Zero emojis across metadata strings.
        for meta in [&std_meta, &tp_meta] {
            for s in [&meta.display_name, &meta.verification_badge] {
                assert!(
                    s.chars().all(|c| (c as u32) < 0x1F000 && !('\u{2600}'..='\u{27BF}').contains(&c)),
                    "unexpected emoji in metadata string: {s}"
                );
            }
        }

        // URL normalization: /v1 and /v1/ append /chat/completions preserving query params.
        assert_eq!(
            normalize_chat_completions_url("https://token-plan-cn.xiaomimimo.com/v1").unwrap(),
            "https://token-plan-cn.xiaomimimo.com/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_completions_url("https://example.com/proxy/v1/?api-version=2026")
                .unwrap(),
            "https://example.com/proxy/v1/chat/completions?api-version=2026"
        );
        assert_eq!(
            normalize_chat_completions_url("https://example.com/custom/asr?k=v").unwrap(),
            "https://example.com/custom/asr?k=v"
        );
        assert!(matches!(
            normalize_chat_completions_url("ftp://example.com/v1"),
            Err(AsrError::Config(_))
        ));

        // Non-loopback Token Plan rejects empty api_key unless allow_empty_key=true.
        assert!(matches!(
            create_mimo_token_plan(AsrCommon::default(), BTreeMap::new()),
            Err(AsrError::Config(_))
        ));

        // Custom auth_header="Authorization" defaults to "Bearer " prefix, and `endpoint` alias works.
        let ok_resp = br#"{"choices":[{"message":{"content":"ok-bearer"}}]}"#;
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", ok_resp).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("endpoint".to_string(), format!("{base}/v1/?trace=1"));
        cfg.insert("api_key".to_string(), "gw-token".to_string());
        cfg.insert("auth_header".to_string(), "Authorization".to_string());
        let common = AsrCommon {
            language: "ja-JP".to_string(),
            ..Default::default()
        };
        let client = create_mimo_token_plan(common, cfg).expect("token plan bearer override");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert_eq!(
            req.method_path,
            "POST /v1/chat/completions?trace=1 HTTP/1.1"
        );
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer gw-token")
        );
        assert!(!req.headers.contains_key("api-key"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(payload["asr_options"]["language"], "auto");
        assert!(payload["asr_options"].get("hotwords").is_none());
        assert_eq!(client.last_text(), "ok-bearer");

        // Explicit empty auth_prefix sends raw key with Authorization header.
        let raw_resp = br#"{"choices":[{"message":{"content":"ok-raw"}}]}"#;
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", raw_resp).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/custom/chat"));
        cfg.insert("api_key".to_string(), "raw-token".to_string());
        cfg.insert("auth_header".to_string(), "Authorization".to_string());
        cfg.insert("auth_prefix".to_string(), String::new());
        let common = AsrCommon {
            language: "en_US".to_string(),
            ..Default::default()
        };
        let client = create_mimo_token_plan(common, cfg).expect("raw auth_prefix override");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert_eq!(req.method_path, "POST /custom/chat HTTP/1.1");
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("raw-token")
        );
        assert!(!req.headers.contains_key("api-key"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(payload["asr_options"]["language"], "en");
        assert_eq!(client.last_text(), "ok-raw");

        // Loopback permits empty api_key without emitting auth headers.
        let local_resp = br#"{"choices":[{"message":{"content":"ok-local"}}]}"#;
        let (base, server) = spawn_mock_http_server("200 OK", "application/json", local_resp).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_mimo(AsrCommon::default(), cfg).expect("loopback empty key");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        client.wait_final().await.unwrap();
        let req = server.await.unwrap();
        assert!(!req.headers.contains_key("api-key"));
        assert!(!req.headers.contains_key("authorization"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(payload["asr_options"]["language"], "auto");
        assert_eq!(client.last_text(), "ok-local");
    }

    #[tokio::test]
    async fn mimo_handles_non_200_html_body_and_empty_choices_cleanly() {
        // 1) Non-200 HTML 502 with multi-byte UTF-8 truncates cleanly without panicking.
        let html_502 = format!(
            "<html><body>网关错误：{}</body></html>",
            "上游超时".repeat(120)
        )
        .into_bytes();
        let (base, server) = spawn_mock_http_server("502 Bad Gateway", "text/html", &html_502).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_mimo(AsrCommon::default(), cfg).expect("502 client");
        let mut rx = client.results();
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        let err = client.wait_final().await.expect_err("expected 502 error");
        let _ = server.await.unwrap();
        match err {
            AsrError::Network(msg) => {
                assert!(msg.contains("502"), "expected 502 in {msg}");
                assert!(
                    msg.chars().count() < 320,
                    "expected bounded UTF-8 error message, got {} chars",
                    msg.chars().count()
                );
            }
            other => panic!("expected Network error for 502, got {other:?}"),
        }
        let evt = rx.try_recv().expect("error broadcast");
        assert!(evt.error.is_some());

        // 2) HTTP 200 with HTML body fails cleanly as Protocol error.
        let (base, server) =
            spawn_mock_http_server("200 OK", "text/html", b"<html>not json</html>").await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_mimo(AsrCommon::default(), cfg).expect("html 200 client");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        let err = client.wait_final().await.expect_err("expected HTML 200 error");
        let _ = server.await.unwrap();
        assert!(matches!(err, AsrError::Protocol(_)), "got {err:?}");

        // 3) HTTP 200 with empty choices array fails cleanly as Protocol error.
        let (base, server) =
            spawn_mock_http_server("200 OK", "application/json", br#"{"choices":[]}"#).await;
        let mut cfg = BTreeMap::new();
        cfg.insert("base_url".to_string(), format!("{base}/v1"));
        let client = create_mimo(AsrCommon::default(), cfg).expect("empty choices client");
        client.connect().await.unwrap();
        client.send_audio(&[0u8; 640], true).await.unwrap();
        let err = client
            .wait_final()
            .await
            .expect_err("expected empty choices error");
        let _ = server.await.unwrap();
        assert!(matches!(err, AsrError::Protocol(_)), "got {err:?}");

        // 4) test_mimo_connection succeeds on HTTP 200 empty content and returns Auth on 401.
        let ok_body = br#"{"choices":[{"message":{"content":""}}]}"#;
        let (base_ok, server_ok) = spawn_mock_http_server("200 OK", "application/json", ok_body).await;
        let mut ok_cfg = BTreeMap::new();
        ok_cfg.insert(
            "base_url".to_string(),
            format!("{base_ok}/v1/chat/completions?token=SECRET"),
        );
        ok_cfg.insert("api_key".to_string(), "sk-valid".to_string());
        let summary = test_mimo_connection("xiaomi-mimo-asr", &ok_cfg)
            .await
            .expect("empty silence 200 must succeed");
        assert!(!summary.is_empty());
        assert!(
            !summary.contains("SECRET"),
            "probe message must redact query string: {summary}"
        );
        let req = server_ok.await.unwrap();
        assert_eq!(
            req.headers.get("api-key").map(String::as_str),
            Some("sk-valid")
        );
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        let b64 = payload["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap()
            .strip_prefix("data:audio/wav;base64,")
            .unwrap();
        let wav = BASE64_STANDARD.decode(b64).unwrap();
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 16_000);

        let err_body = br#"{"error":{"message":"Invalid api-key"}}"#;
        let (base_err, server_err) =
            spawn_mock_http_server("401 Unauthorized", "application/json", err_body).await;
        let mut err_cfg = BTreeMap::new();
        err_cfg.insert("base_url".to_string(), format!("{base_err}/v1"));
        err_cfg.insert("api_key".to_string(), "sk-bad".to_string());
        let err = test_mimo_connection("xiaomi-mimo-asr-TokenPlan", &err_cfg)
            .await
            .expect_err("401 must return error");
        let _ = server_err.await.unwrap();
        assert!(
            matches!(err, AsrError::Auth(ref m) if m.contains("401")),
            "expected Auth error with 401, got {err:?}"
        );
    }

    #[tokio::test]
    async fn mimo_close_cancels_inflight_http_request_promptly() {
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
        let client = create_mimo(AsrCommon::default(), cfg).unwrap();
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
    async fn dashscope_and_gemini_presets_send_expected_auth_and_payloads() {
        // 1) DashScope Qwen3-ASR: Authorization: Bearer, qwen3-asr-flash, includes asr_options.
        let ds_resp = r#"{"choices":[{"message":{"content":"你好百炼"}}]}"#.as_bytes();
        let (ds_base, ds_server) =
            spawn_mock_http_server("200 OK", "application/json", ds_resp).await;
        let ds_cfg = BTreeMap::from([
            (
                "base_url".to_string(),
                format!("{ds_base}/compatible-mode/v1"),
            ),
            ("api_key".to_string(), "sk-ds-test".to_string()),
        ]);
        let ds_common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Koe".to_string()],
            ..Default::default()
        };
        let ds_client = create_dashscope_qwen_asr(ds_common, ds_cfg).unwrap();
        ds_client.connect().await.unwrap();
        ds_client.send_audio(&[0u8; 320], true).await.unwrap();
        ds_client.wait_final().await.unwrap();
        let ds_req = ds_server.await.unwrap();
        assert_eq!(
            ds_req.method_path,
            "POST /compatible-mode/v1/chat/completions HTTP/1.1"
        );
        assert_eq!(
            ds_req.headers.get("authorization").map(String::as_str),
            Some("Bearer sk-ds-test")
        );
        assert!(!ds_req.headers.contains_key("api-key"));
        let ds_payload: Value = serde_json::from_slice(&ds_req.body).unwrap();
        assert_eq!(ds_payload["model"], DASHSCOPE_QWEN_ASR_DEFAULT_MODEL);
        let ds_audio = ds_payload["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap();
        assert!(
            ds_audio.starts_with("data:audio/wav;base64,"),
            "DashScope must use data URI prefix, got: {ds_audio}"
        );
        assert_eq!(ds_payload["asr_options"]["language"], "zh");
        assert_eq!(ds_payload["asr_options"]["hotwords"], json!(["Koe"]));
        assert_eq!(ds_client.last_text(), "你好百炼");

        // 2) Gemini ASR: Authorization: Bearer, gemini-2.5-flash, text + input_audio, NO asr_options.
        let gm_resp = br#"{"choices":[{"message":{"content":"Hello Gemini"}}]}"#;
        let (gm_base, gm_server) =
            spawn_mock_http_server("200 OK", "application/json", gm_resp).await;
        let gm_cfg = BTreeMap::from([
            (
                "base_url".to_string(),
                format!("{gm_base}/v1beta/openai/chat/completions"),
            ),
            ("api_key".to_string(), "gm-test-key".to_string()),
        ]);
        let gm_common = AsrCommon {
            language: "en-US".to_string(),
            hotwords: vec!["Rust".to_string(), "GNOME".to_string()],
            ..Default::default()
        };
        let gm_client = create_gemini_asr(gm_common, gm_cfg).unwrap();
        gm_client.connect().await.unwrap();
        gm_client.send_audio(&[0u8; 320], true).await.unwrap();
        gm_client.wait_final().await.unwrap();
        let gm_req = gm_server.await.unwrap();
        assert_eq!(
            gm_req.method_path,
            "POST /v1beta/openai/chat/completions HTTP/1.1"
        );
        assert_eq!(
            gm_req.headers.get("authorization").map(String::as_str),
            Some("Bearer gm-test-key")
        );
        assert!(!gm_req.headers.contains_key("api-key"));
        let gm_payload: Value = serde_json::from_slice(&gm_req.body).unwrap();
        assert_eq!(gm_payload["model"], GEMINI_ASR_DEFAULT_MODEL);
        assert!(
            gm_payload.get("asr_options").is_none(),
            "Gemini OpenAI-compat must omit top-level asr_options"
        );
        let content = gm_payload["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        let prompt_text = content[0]["text"].as_str().unwrap();
        assert!(prompt_text.contains(GEMINI_TRANSCRIBE_PROMPT));
        assert!(prompt_text.contains("Rust, GNOME"));
        assert_eq!(content[1]["type"], "input_audio");
        assert_eq!(content[1]["input_audio"]["format"], "wav");
        let gm_audio = content[1]["input_audio"]["data"].as_str().unwrap();
        assert!(
            !gm_audio.starts_with("data:"),
            "Gemini OpenAI-compat must send raw base64, not a data URI: {gm_audio}"
        );
        let gm_wav = BASE64_STANDARD
            .decode(gm_audio)
            .expect("Gemini input_audio.data must decode as raw base64");
        assert_eq!(&gm_wav[0..4], b"RIFF");
        assert_eq!(&gm_wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(gm_wav[40..44].try_into().unwrap()), 320);
        assert_eq!(gm_client.last_text(), "Hello Gemini");

        // 3) Missing message object and empty choices must return Protocol error with snippet.
        let err_empty = parse_mimo_response("test", br#"{"choices":[]}"#, "application/json")
            .expect_err("empty choices");
        assert!(
            matches!(err_empty, AsrError::Protocol(ref m) if m.contains("\"choices\":[]")),
            "expected snippet in {err_empty:?}"
        );
        let err_msg = parse_mimo_response(
            "test",
            br#"{"choices":[{"delta":"oops"}]}"#,
            "application/json",
        )
        .expect_err("missing message object");
        assert!(
            matches!(err_msg, AsrError::Protocol(ref m) if m.contains("message object")),
            "expected message object error in {err_msg:?}"
        );
    }
}
