use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;
use tracing::info;

use crate::util::{
    BackgroundTask, CompletionLatch, build_http_client, encode_wav_16k_mono_s16le,
};

pub const DEFAULT_ENDPOINT: &str = "https://api.xiaomimimo.com/v1/chat/completions";
pub const TOKEN_PLAN_ENDPOINT: &str = "https://token-plan-cn.xiaomimimo.com/v1/chat/completions";

pub fn resolve_endpoint(cfg: &BTreeMap<String, String>, fallback_endpoint: &str) -> String {
    if let Some(ep) = cfg.get("endpoint").filter(|s| !s.trim().is_empty()) {
        return ep.trim().to_string();
    }
    if let Some(base) = cfg.get("base_url").filter(|s| !s.trim().is_empty()) {
        return base.trim().to_string();
    }
    fallback_endpoint.to_string()
}

fn mimo_fields() -> Vec<FieldDef> {
    vec![
        FieldDef {
            key: "api_key".to_string(),
            label: "API Key".to_string(),
            help: "MiMo API Key".to_string(),
            field_type: FieldType::Secret,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: true,
        },
        FieldDef {
            key: "model".to_string(),
            label: "Model".to_string(),
            help: "当前仅支持 mimo-v2.5-asr".to_string(),
            field_type: FieldType::Text,
            default: "mimo-v2.5-asr".to_string(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        },
    ]
}

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "小米 MiMo".to_string(),
        fields: mimo_fields(),
    }
}

pub fn token_plan_meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "小米 MiMo Token Plan".to_string(),
        fields: mimo_fields(),
    }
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

pub fn build_request_payload(model: &str, common: &AsrCommon, pcm: &[u8]) -> serde_json::Value {
    let wav = encode_wav_16k_mono_s16le(pcm);
    let b64 = STANDARD.encode(wav);
    let lang = if common.language.is_empty() {
        "auto"
    } else {
        normalize_mimo_lang(&common.language)
    };

    let mut asr_options = json!({ "language": lang });
    if !common.hotwords.is_empty() {
        asr_options["hotwords"] = json!(common.hotwords);
    }

    json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [{
                "type": "input_audio",
                "input_audio": {
                    "data": format!("data:audio/wav;base64,{b64}"),
                    "format": "wav",
                }
            }]
        }],
        "asr_options": asr_options,
    })
}

#[derive(Deserialize)]
struct ChatCompletionResp {
    #[serde(default)]
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: String,
}

pub fn parse_chat_response(body: &[u8]) -> Result<String, AsrError> {
    let parsed: ChatCompletionResp = serde_json::from_slice(body)
        .map_err(|e| AsrError::Protocol(format!("mimo-asr response json: {e}")))?;
    let first = parsed
        .choices
        .first()
        .ok_or_else(|| AsrError::Protocol("mimo-asr: empty choices".to_string()))?;
    Ok(first.message.content.trim().to_string())
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_with_fallback(common, cfg, DEFAULT_ENDPOINT)
}

pub fn create_token_plan(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_with_fallback(common, cfg, TOKEN_PLAN_ENDPOINT)
}

fn create_with_fallback(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
    fallback_endpoint: &str,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    if api_key.trim().is_empty() {
        return Err(AsrError::Config(
            "mimo-asr: api_key is required".to_string(),
        ));
    }
    let model = cfg
        .get("model")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "mimo-v2.5-asr".to_string());
    let endpoint = resolve_endpoint(&cfg, fallback_endpoint);

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(MimoClient {
        common,
        api_key,
        model,
        endpoint,
        pcm_buf: Arc::new(Mutex::new(Vec::new())),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct MimoClient {
    common: AsrCommon,
    api_key: String,
    model: String,
    endpoint: String,
    pcm_buf: Arc<Mutex<Vec<u8>>>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for MimoClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(model = %self.model, endpoint = %self.endpoint, "MiMo ASR ready");
        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        if self.bg_task.is_closed() {
            return Err(AsrError::Closed);
        }
        if !pcm.is_empty() {
            self.pcm_buf.lock().unwrap().extend_from_slice(pcm);
        }
        if !is_last {
            return Ok(());
        }

        let all_pcm = std::mem::take(&mut *self.pcm_buf.lock().unwrap());
        let api_key = self.api_key.clone();
        let model = self.model.clone();
        let endpoint = self.endpoint.clone();
        let common = self.common.clone();
        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            if all_pcm.is_empty() {
                latch.mark_done();
                return;
            }
            let res = send_mimo_request(&endpoint, &api_key, &model, &common, &all_pcm).await;
            match res {
                Ok(text) => {
                    if !text.is_empty() {
                        *last_text.lock().unwrap() = text.clone();
                        let _ = results_tx.send(AsrResult {
                            text,
                            is_final: true,
                            error: None,
                        });
                    }
                }
                Err(err) => {
                    let _ = results_tx.send(AsrResult {
                        text: String::new(),
                        is_final: false,
                        error: Some(err.to_string()),
                    });
                }
            }
            latch.mark_done();
        });
        self.bg_task.set(handle);

        Ok(())
    }

    fn results(&self) -> broadcast::Receiver<AsrResult> {
        self.results_tx.subscribe()
    }

    async fn wait_final(&self) -> Result<(), AsrError> {
        self.latch.wait().await;
        Ok(())
    }

    fn last_text(&self) -> String {
        self.last_text.lock().unwrap().clone()
    }

    async fn close(&self) -> Result<(), AsrError> {
        self.bg_task.abort();
        self.latch.mark_done();
        Ok(())
    }
}

async fn send_mimo_request(
    endpoint: &str,
    api_key: &str,
    model: &str,
    common: &AsrCommon,
    pcm: &[u8],
) -> Result<String, AsrError> {
    let payload = build_request_payload(model, common, pcm);
    let client = build_http_client(Duration::from_secs(30))?;
    let resp = client
        .post(endpoint)
        .header("api-key", api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("mimo-asr request: {e}")))?;

    let status = resp.status();
    let body = resp
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("mimo-asr read body: {e}")))?;
    if !status.is_success() {
        let msg = String::from_utf8_lossy(&body);
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(AsrError::Auth(format!(
                "mimo-asr API: HTTP {}: {msg}",
                status.as_u16()
            )));
        }
        return Err(AsrError::Network(format!(
            "mimo-asr API: HTTP {}: {msg}",
            status.as_u16()
        )));
    }
    parse_chat_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mimo_builds_chat_completions_audio_payload_and_parses_response() {
        let common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Wayland".to_string()],
        };
        let payload = build_request_payload("mimo-v2.5-asr", &common, &[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(payload["model"], "mimo-v2.5-asr");
        assert_eq!(payload["asr_options"]["language"], "zh");
        assert_eq!(payload["asr_options"]["hotwords"][0], "Wayland");
        let audio_data = payload["messages"][0]["content"][0]["input_audio"]["data"]
            .as_str()
            .unwrap();
        assert!(audio_data.starts_with("data:audio/wav;base64,"));
        assert_eq!(
            payload["messages"][0]["content"][0]["input_audio"]["format"],
            "wav"
        );

        let resp = r#"{"choices":[{"message":{"content":"  测试文本  "}}]}"#.as_bytes();
        assert_eq!(parse_chat_response(resp).unwrap(), "测试文本");

        assert_eq!(
            DEFAULT_ENDPOINT,
            "https://api.xiaomimimo.com/v1/chat/completions"
        );
        assert_eq!(
            TOKEN_PLAN_ENDPOINT,
            "https://token-plan-cn.xiaomimimo.com/v1/chat/completions"
        );
    }

    #[tokio::test]
    async fn mimo_empty_endpoint_falls_back_to_base_url_and_close_aborts_inflight_http() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            // Read request headers so we know the client actually dialed `base_url`
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let _ = accepted_tx.send(());
            // Hold open without responding until client drops/aborts the connection
            loop {
                match sock.read(&mut buf).await {
                    Ok(0) | Err(_) => return true,
                    Ok(_) => {}
                }
            }
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "test-key".to_string());
        // Empty endpoint must fall back to base_url (Minor #1)
        cfg.insert("endpoint".to_string(), String::new());
        cfg.insert(
            "base_url".to_string(),
            format!("http://{addr}/v1/chat/completions"),
        );

        let client = create(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        client.send_audio(&[1, 2, 3, 4], true).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), accepted_rx)
            .await
            .expect("empty endpoint should fall back to base_url and hit local server")
            .unwrap();

        client.close().await.unwrap();
        tokio::time::timeout(Duration::from_millis(200), client.wait_final())
            .await
            .unwrap()
            .unwrap();

        let peer_closed = tokio::time::timeout(Duration::from_millis(500), server)
            .await
            .expect("close() must abort in-flight HTTP task promptly")
            .unwrap();
        assert!(peer_closed);
    }

    #[test]
    fn mimo_resolve_endpoint_filters_endpoint_and_base_url_individually() {
        let mut cfg = BTreeMap::new();
        assert_eq!(resolve_endpoint(&cfg, DEFAULT_ENDPOINT), DEFAULT_ENDPOINT);

        cfg.insert("endpoint".to_string(), String::new());
        cfg.insert("base_url".to_string(), "https://custom/v1".to_string());
        assert_eq!(resolve_endpoint(&cfg, DEFAULT_ENDPOINT), "https://custom/v1");

        cfg.insert("endpoint".to_string(), "   ".to_string());
        assert_eq!(resolve_endpoint(&cfg, TOKEN_PLAN_ENDPOINT), "https://custom/v1");

        cfg.insert("endpoint".to_string(), " https://override/v1 ".to_string());
        assert_eq!(resolve_endpoint(&cfg, DEFAULT_ENDPOINT), "https://override/v1");

        cfg.insert("endpoint".to_string(), String::new());
        cfg.insert("base_url".to_string(), "  ".to_string());
        assert_eq!(resolve_endpoint(&cfg, TOKEN_PLAN_ENDPOINT), TOKEN_PLAN_ENDPOINT);
    }
}
