use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use tokio::sync::broadcast;
use tracing::info;

use crate::util::{
    BackgroundTask, CompletionLatch, build_http_client, encode_wav_16k_mono_s16le, normalize_lang,
};

const DEFAULT_ENDPOINT: &str = "https://api.openai.com/v1/audio/transcriptions";

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "OpenAI Whisper".to_string(),
        fields: vec![
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key".to_string(),
                help: "OpenAI API Key".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "model".to_string(),
                label: "Model".to_string(),
                help: "模型名".to_string(),
                field_type: FieldType::Text,
                default: "whisper-1".to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "base_url".to_string(),
                label: "Endpoint".to_string(),
                help: "API 端点（留空用默认）".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn resolve_endpoint(cfg: &BTreeMap<String, String>) -> String {
    if let Some(ep) = cfg.get("endpoint").filter(|s| !s.trim().is_empty()) {
        return ep.trim().to_string();
    }
    if let Some(base) = cfg.get("base_url").filter(|s| !s.trim().is_empty()) {
        return base.trim().to_string();
    }
    DEFAULT_ENDPOINT.to_string()
}

#[derive(Deserialize)]
struct WhisperResponse {
    #[serde(default)]
    text: String,
}

pub fn parse_transcription_response(body: &[u8]) -> Result<String, AsrError> {
    let parsed: WhisperResponse = serde_json::from_slice(body)
        .map_err(|e| AsrError::Protocol(format!("whisper response json: {e}")))?;
    Ok(parsed.text)
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    if api_key.trim().is_empty() {
        return Err(AsrError::Config(
            "openai-whisper: api_key is required".to_string(),
        ));
    }
    let model = cfg
        .get("model")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "whisper-1".to_string());
    let endpoint = resolve_endpoint(&cfg);
    let (results_tx, _) = broadcast::channel(64);

    Ok(Arc::new(OpenAiWhisperClient {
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

struct OpenAiWhisperClient {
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
impl AsrClient for OpenAiWhisperClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(model = %self.model, endpoint = %self.endpoint, "OpenAI Whisper ASR ready");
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
            let res = upload_and_transcribe(&endpoint, &api_key, &model, &common, &all_pcm).await;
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

async fn upload_and_transcribe(
    endpoint: &str,
    api_key: &str,
    model: &str,
    common: &AsrCommon,
    pcm: &[u8],
) -> Result<String, AsrError> {
    let wav = encode_wav_16k_mono_s16le(pcm);
    let lang = if common.language.is_empty() {
        "zh".to_string()
    } else {
        normalize_lang(&common.language)
    };

    let mut form = Form::new()
        .text("model", model.to_string())
        .text("language", lang);
    if !common.hotwords.is_empty() {
        form = form.text("prompt", common.hotwords.join(", "));
    }
    let file_part = Part::bytes(wav)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|e| AsrError::Protocol(format!("multipart mime: {e}")))?;
    form = form.part("file", file_part);

    let client = build_http_client(Duration::from_secs(30))?;
    let resp = client
        .post(endpoint)
        .bearer_auth(api_key)
        .multipart(form)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("whisper request: {e}")))?;

    let status = resp.status();
    let body = resp
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("whisper read body: {e}")))?;
    if !status.is_success() {
        let msg = String::from_utf8_lossy(&body);
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(AsrError::Auth(format!(
                "whisper API: HTTP {}: {msg}",
                status.as_u16()
            )));
        }
        return Err(AsrError::Network(format!(
            "whisper API: HTTP {}: {msg}",
            status.as_u16()
        )));
    }

    parse_transcription_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_whisper_endpoint_normalization() {
        let empty = BTreeMap::new();
        assert_eq!(
            resolve_endpoint(&empty),
            "https://api.openai.com/v1/audio/transcriptions"
        );

        let mut with_base = BTreeMap::new();
        with_base.insert(
            "base_url".to_string(),
            "http://localhost:11434/v1/audio/transcriptions".to_string(),
        );
        assert_eq!(
            resolve_endpoint(&with_base),
            "http://localhost:11434/v1/audio/transcriptions"
        );

        let mut with_endpoint = with_base.clone();
        with_endpoint.insert(
            "endpoint".to_string(),
            "http://127.0.0.1:8000/v1/audio/transcriptions".to_string(),
        );
        assert_eq!(
            resolve_endpoint(&with_endpoint),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );

        let text = parse_transcription_response(br#"{"text": "hello fedora wayland"}"#).unwrap();
        assert_eq!(text, "hello fedora wayland");
    }

    #[tokio::test]
    async fn close_aborts_inflight_http_request() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0);
            let _ = accepted_tx.send(());
            loop {
                match sock.read(&mut buf).await {
                    Ok(0) | Err(_) => return true,
                    Ok(_) => {}
                }
            }
        });

        let mut cfg = BTreeMap::new();
        cfg.insert("api_key".to_string(), "sk-test".to_string());
        cfg.insert(
            "endpoint".to_string(),
            format!("http://{addr}/v1/audio/transcriptions"),
        );

        let client = create(AsrCommon::default(), cfg).unwrap();
        client.connect().await.unwrap();
        client.send_audio(&[1, 2, 3, 4], true).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), accepted_rx)
            .await
            .unwrap()
            .unwrap();

        client.close().await.unwrap();
        tokio::time::timeout(Duration::from_millis(200), client.wait_final())
            .await
            .unwrap()
            .unwrap();

        let peer_closed = tokio::time::timeout(Duration::from_millis(500), server)
            .await
            .expect("close() must abort in-flight whisper HTTP task promptly")
            .unwrap();
        assert!(peer_closed);
    }
}
