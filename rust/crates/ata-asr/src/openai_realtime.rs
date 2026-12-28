use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info};

use crate::util::{
    BackgroundTask, CompletionLatch, WsStream, connect_ws_with_headers, normalize_lang,
    resample_16k_to_24k_s16le,
};

const DEFAULT_URL: &str = "wss://api.openai.com/v1/realtime";

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "OpenAI Realtime".to_string(),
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
                default: "gpt-4o-mini-transcribe".to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    if api_key.trim().is_empty() {
        return Err(AsrError::Config(
            "openai-realtime: api_key is required".to_string(),
        ));
    }
    let model = cfg
        .get("model")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "gpt-4o-mini-transcribe".to_string());
    let base_url = cfg
        .get("base_url")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_URL.to_string());

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(OpenAiRealtimeClient {
        common,
        api_key,
        model,
        base_url,
        sink: AsyncMutex::new(None),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct OpenAiRealtimeClient {
    common: AsrCommon,
    api_key: String,
    model: String,
    base_url: String,
    sink: AsyncMutex<Option<SplitSink<WsStream, Message>>>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[derive(Deserialize)]
struct RealtimeEvent {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    delta: String,
    #[serde(default)]
    transcript: String,
    error: Option<RealtimeError>,
}

#[derive(Deserialize)]
struct RealtimeError {
    #[serde(default)]
    message: String,
}

#[async_trait]
impl AsrClient for OpenAiRealtimeClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(url = %self.base_url, model = %self.model, "connecting to OpenAI Realtime ASR");
        let auth = format!("Bearer {}", self.api_key);
        let ws = connect_ws_with_headers(
            &self.base_url,
            &[("Authorization", &auth), ("OpenAI-Beta", "realtime=v1")],
        )
        .await?;

        let (mut sink, mut stream) = ws.split();

        let lang = if self.common.language.is_empty() {
            "zh".to_string()
        } else {
            normalize_lang(&self.common.language)
        };
        let mut transcription = json!({
            "model": self.model,
            "language": lang,
        });
        if !self.common.hotwords.is_empty() {
            transcription["prompt"] = json!(self.common.hotwords.join(", "));
        }
        let update = json!({
            "type": "session.update",
            "session": {
                "input_audio_format": "pcm16",
                "input_audio_transcription": transcription,
                "turn_detection": null,
            }
        });
        sink.send(Message::Text(update.to_string().into()))
            .await
            .map_err(|e| AsrError::Network(format!("session update: {e}")))?;

        *self.sink.lock().await = Some(sink);

        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            while let Some(msg_res) = stream.next().await {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        debug!("openai realtime ws read ended: {err}");
                        break;
                    }
                };
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                if let Ok(evt) = serde_json::from_str::<RealtimeEvent>(&text) {
                    match evt.event_type.as_str() {
                        "conversation.item.input_audio_transcription.delta" => {
                            if !evt.delta.is_empty() {
                                let full = {
                                    let mut guard = last_text.lock().unwrap();
                                    guard.push_str(&evt.delta);
                                    guard.clone()
                                };
                                let _ = results_tx.send(AsrResult {
                                    text: full,
                                    is_final: false,
                                    error: None,
                                });
                            }
                        }
                        "conversation.item.input_audio_transcription.completed" => {
                            let final_text = if evt.transcript.is_empty() {
                                last_text.lock().unwrap().clone()
                            } else {
                                let mut guard = last_text.lock().unwrap();
                                *guard = evt.transcript.clone();
                                evt.transcript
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
                        "error" => {
                            if let Some(err) = evt.error {
                                let _ = results_tx.send(AsrResult {
                                    text: String::new(),
                                    is_final: false,
                                    error: Some(format!("openai realtime: {}", err.message)),
                                });
                            }
                        }
                        _ => {}
                    }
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

        if !pcm.is_empty() {
            let resampled = resample_16k_to_24k_s16le(pcm);
            let append = json!({
                "type": "input_audio_buffer.append",
                "audio": STANDARD.encode(resampled),
            });
            sink.send(Message::Text(append.to_string().into()))
                .await
                .map_err(|e| AsrError::Network(format!("append audio: {e}")))?;
        }

        if is_last {
            let commit = json!({ "type": "input_audio_buffer.commit" });
            sink.send(Message::Text(commit.to_string().into()))
                .await
                .map_err(|e| AsrError::Network(format!("commit audio: {e}")))?;
        }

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
    use std::time::Duration;

    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn close_aborts_ws_reader_task_even_when_peer_holds_open() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let _server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            // Consume initial session.update, then hold connection open without closing
            let _ = ws.next().await;
            std::future::pending::<()>().await;
        });

        let (results_tx, _) = broadcast::channel(64);
        let client = OpenAiRealtimeClient {
            common: AsrCommon::default(),
            api_key: "sk-test".to_string(),
            model: "gpt-4o-mini-transcribe".to_string(),
            base_url: format!("ws://{addr}/v1/realtime"),
            sink: AsyncMutex::new(None),
            last_text: Arc::new(Mutex::new(String::new())),
            results_tx,
            latch: CompletionLatch::new(),
            bg_task: BackgroundTask::new(),
        };

        client.connect().await.unwrap();
        // Background reader task holds a clone of `last_text`
        assert_eq!(Arc::strong_count(&client.last_text), 2);

        client.close().await.unwrap();
        for _ in 0..40 {
            if Arc::strong_count(&client.last_text) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            Arc::strong_count(&client.last_text),
            1,
            "close() must abort WS reader task so its Arc clones are dropped immediately"
        );
    }
}
