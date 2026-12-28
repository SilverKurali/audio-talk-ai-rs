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

use crate::util::{BackgroundTask, CompletionLatch, WsStream, connect_ws_with_headers};
use crate::xfyun_common::{
    WpgsAssembler, WsItem, XFYUN_FRAME_SIZE, attenuate_pcm_for_xfyun, build_hmac_sha256_ws_url,
    concat_ws_words, rfc1123_gmt_now,
};

const DEFAULT_HOST: &str = "iat.xf-yun.com";

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "讯飞星火".to_string(),
        fields: vec![
            FieldDef {
                key: "app_id".to_string(),
                label: "App ID".to_string(),
                help: "讯飞 App ID".to_string(),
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
                help: "讯飞 API Secret".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "dwa".to_string(),
                label: "动态修正".to_string(),
                help: "wpgs 开启语音纠偏".to_string(),
                field_type: FieldType::Select,
                default: String::new(),
                options: vec![String::new(), "wpgs".to_string()],
                labels: vec!["关闭".to_string(), "wpgs 开启".to_string()],
                secret: false,
            },
        ],
    }
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let app_id = cfg.get("app_id").cloned().unwrap_or_default();
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    let api_secret = cfg.get("api_secret").cloned().unwrap_or_default();
    if app_id.trim().is_empty() || api_key.trim().is_empty() || api_secret.trim().is_empty() {
        return Err(AsrError::Config(
            "xfyun-spark: app_id, api_key, api_secret are required".to_string(),
        ));
    }
    let host = cfg
        .get("host")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_HOST.to_string());
    let dwa = cfg.get("dwa").cloned().unwrap_or_default();

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(XfyunSparkClient {
        common,
        app_id,
        api_key,
        api_secret,
        host,
        dwa,
        state: AsyncMutex::new(SparkConnState {
            sink: None,
            seq: 0,
        }),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct SparkConnState {
    sink: Option<SplitSink<WsStream, Message>>,
    seq: usize,
}

struct XfyunSparkClient {
    common: AsrCommon,
    app_id: String,
    api_key: String,
    api_secret: String,
    host: String,
    dwa: String,
    state: AsyncMutex<SparkConnState>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[derive(Deserialize)]
struct SparkMsg {
    header: SparkHeader,
    payload: Option<SparkPayload>,
}

#[derive(Deserialize)]
struct SparkHeader {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
    #[serde(default)]
    status: i32,
}

#[derive(Deserialize)]
struct SparkPayload {
    result: Option<SparkResult>,
}

#[derive(Deserialize)]
struct SparkResult {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct SparkTextPayload {
    #[serde(default)]
    sn: i32,
    #[serde(default)]
    pgs: String,
    #[serde(default)]
    rg: Vec<i32>,
    #[serde(default)]
    ws: Vec<WsItem>,
}

impl XfyunSparkClient {
    fn build_frame(&self, pcm: &[u8], status: i32, seq: usize) -> serde_json::Value {
        let mut frame = json!({
            "header": {
                "app_id": self.app_id,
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
                    "audio": STANDARD.encode(pcm),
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
            if !self.dwa.is_empty() {
                iat["dwa"] = json!(self.dwa);
            }
            if !self.common.hotwords.is_empty() {
                iat["dhw"] = json!(format!("dhw=utf-8;{}", self.common.hotwords.join("|")));
            }
            frame["parameter"] = json!({ "iat": iat });
        }
        frame
    }
}

#[async_trait]
impl AsrClient for XfyunSparkClient {
    async fn connect(&self) -> Result<(), AsrError> {
        let ws_url = build_hmac_sha256_ws_url(
            &self.host,
            "/v1",
            &self.api_key,
            &self.api_secret,
            &rfc1123_gmt_now(),
        );
        info!(host = %self.host, app_id = %self.app_id, "connecting to iFlytek Spark ASR");
        let ws = connect_ws_with_headers(&ws_url, &[]).await?;
        let (sink, mut stream) = ws.split();
        self.state.lock().await.sink = Some(sink);

        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            let mut assembler = WpgsAssembler::new();
            while let Some(msg_res) = stream.next().await {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        debug!("xfyun-spark ws read ended: {err}");
                        break;
                    }
                };
                let bytes = match msg {
                    Message::Text(t) => t.as_bytes().to_vec(),
                    Message::Binary(b) => b.to_vec(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(parsed) = serde_json::from_slice::<SparkMsg>(&bytes) else {
                    continue;
                };
                if parsed.header.code != 0 {
                    let _ = results_tx.send(AsrResult {
                        text: String::new(),
                        is_final: false,
                        error: Some(format!(
                            "讯飞错误 {}: {}",
                            parsed.header.code, parsed.header.message
                        )),
                    });
                    continue;
                }
                let is_final = parsed.header.status == 2;
                let encoded = parsed
                    .payload
                    .and_then(|p| p.result)
                    .map(|r| r.text)
                    .unwrap_or_default();
                if let Ok(decoded) = STANDARD.decode(encoded.as_bytes())
                    && let Ok(text_data) = serde_json::from_slice::<SparkTextPayload>(&decoded)
                {
                    let seg = concat_ws_words(&text_data.ws);
                    if !seg.is_empty() {
                        let full = assembler.apply(text_data.sn, &text_data.pgs, &text_data.rg, &seg);
                        *last_text.lock().unwrap() = full.clone();
                        let _ = results_tx.send(AsrResult {
                            text: full,
                            is_final,
                            error: None,
                        });
                    }
                }
                if is_final {
                    latch.mark_done();
                }
            }
            latch.mark_done();
        });
        self.bg_task.set(handle);

        Ok(())
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        let mut st = self.state.lock().await;
        if st.sink.is_none() {
            return Err(AsrError::Closed);
        }

        let adjusted = attenuate_pcm_for_xfyun(pcm);
        let mut offset = 0;
        while offset < adjusted.len() {
            let end = (offset + XFYUN_FRAME_SIZE).min(adjusted.len());
            let chunk = &adjusted[offset..end];
            offset = end;

            st.seq += 1;
            let status = if is_last && offset >= adjusted.len() {
                2
            } else if st.seq == 1 {
                0
            } else {
                1
            };
            let frame = self.build_frame(chunk, status, st.seq);
            st.sink
                .as_mut()
                .unwrap()
                .send(Message::Text(frame.to_string().into()))
                .await
                .map_err(|e| AsrError::Network(format!("xfyun-spark send: {e}")))?;
        }

        if is_last && adjusted.is_empty() {
            st.seq += 1;
            let frame = self.build_frame(&[], 2, st.seq);
            st.sink
                .as_mut()
                .unwrap()
                .send(Message::Text(frame.to_string().into()))
                .await
                .map_err(|e| AsrError::Network(format!("xfyun-spark send last: {e}")))?;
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
        if let Some(mut sink) = self.state.lock().await.sink.take() {
            let _ = sink.send(Message::Close(None)).await;
            let _ = sink.close().await;
        }
        self.latch.mark_done();
        Ok(())
    }
}
