use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info};

use crate::util::{BackgroundTask, CompletionLatch, WsStream, connect_ws_with_headers};
use crate::xfyun_common::{
    WsItem, XFYUN_FRAME_SIZE, attenuate_pcm_for_xfyun, concat_ws_words, encode_query_params,
    sign_md5_hmac_sha1,
};

const DEFAULT_HOST: &str = "rtasr.xfyun.cn";

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "讯飞实时转写标准版".to_string(),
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
                key: "lang".to_string(),
                label: "语种".to_string(),
                help: "cn=中文, en=英文".to_string(),
                field_type: FieldType::Select,
                default: "cn".to_string(),
                options: vec!["cn".to_string(), "en".to_string()],
                labels: vec!["中文 (cn)".to_string(), "英文 (en)".to_string()],
                secret: false,
            },
            FieldDef {
                key: "pd".to_string(),
                label: "领域".to_string(),
                help: "可选: court/edu/finance/medical/tech/sport/gov".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn create(
    _common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let app_id = cfg.get("app_id").cloned().unwrap_or_default();
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    if app_id.trim().is_empty() || api_key.trim().is_empty() {
        return Err(AsrError::Config(
            "xfyun-rtasr-std: app_id and api_key are required".to_string(),
        ));
    }
    let host = cfg
        .get("host")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_HOST.to_string());
    let lang = cfg
        .get("lang")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| cfg.get("language").filter(|s| !s.trim().is_empty()))
        .cloned()
        .unwrap_or_else(|| "cn".to_string());
    let pd = cfg.get("pd").cloned().unwrap_or_default();

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(XfyunRtasrStdClient {
        app_id,
        api_key,
        host,
        lang,
        pd,
        sink: AsyncMutex::new(None),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct XfyunRtasrStdClient {
    app_id: String,
    api_key: String,
    host: String,
    lang: String,
    pd: String,
    sink: AsyncMutex<Option<SplitSink<WsStream, Message>>>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[derive(Deserialize)]
struct RtasrStdEnvelope {
    #[serde(default)]
    action: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    data: String,
    #[serde(default)]
    desc: String,
}

#[derive(Deserialize)]
struct RtasrStdData {
    #[serde(default)]
    cn: RtasrStdCn,
    #[serde(default)]
    ls: bool,
}

#[derive(Default, Deserialize)]
struct RtasrStdCn {
    #[serde(default)]
    st: RtasrStdSt,
}

#[derive(Default, Deserialize)]
struct RtasrStdSt {
    #[serde(default)]
    rt: Vec<RtasrStdRt>,
}

#[derive(Deserialize)]
struct RtasrStdRt {
    #[serde(default)]
    ws: Vec<WsItem>,
}

impl XfyunRtasrStdClient {
    fn build_auth_url(&self) -> String {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string();
        let signa = sign_md5_hmac_sha1(&self.app_id, &ts, &self.api_key);
        let mut params = BTreeMap::new();
        params.insert("appid".to_string(), self.app_id.clone());
        params.insert("ts".to_string(), ts);
        params.insert("signa".to_string(), signa);
        if !self.lang.is_empty() {
            params.insert("lang".to_string(), self.lang.clone());
        }
        if !self.pd.is_empty() {
            params.insert("pd".to_string(), self.pd.clone());
        }
        format!("wss://{}/v1/ws?{}", self.host, encode_query_params(&params))
    }
}

#[async_trait]
impl AsrClient for XfyunRtasrStdClient {
    async fn connect(&self) -> Result<(), AsrError> {
        let url = self.build_auth_url();
        info!(host = %self.host, lang = %self.lang, "connecting to iFlytek RTASR Standard");
        let ws = connect_ws_with_headers(&url, &[]).await?;
        let (sink, mut stream) = ws.split();
        *self.sink.lock().await = Some(sink);

        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            while let Some(msg_res) = stream.next().await {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        debug!("xfyun-rtasr-std ws read ended: {err}");
                        break;
                    }
                };
                let bytes = match msg {
                    Message::Text(t) => t.as_bytes().to_vec(),
                    Message::Binary(b) => b.to_vec(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(env) = serde_json::from_slice::<RtasrStdEnvelope>(&bytes) else {
                    continue;
                };
                if env.action == "error" || (!env.code.is_empty() && env.code != "0") {
                    let _ = results_tx.send(AsrResult {
                        text: String::new(),
                        is_final: false,
                        error: Some(format!("讯飞RTASR标准版错误 {}: {}", env.code, env.desc)),
                    });
                    continue;
                }
                if env.action == "started" || env.data.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_str::<RtasrStdData>(&env.data) else {
                    continue;
                };
                let mut text = String::new();
                for rt in &parsed.cn.st.rt {
                    text.push_str(&concat_ws_words(&rt.ws));
                }
                if !text.is_empty() {
                    let full = {
                        let mut guard = last_text.lock().unwrap();
                        guard.push_str(&text);
                        guard.clone()
                    };
                    let _ = results_tx.send(AsrResult {
                        text: full,
                        is_final: parsed.ls,
                        error: None,
                    });
                }
                if parsed.ls {
                    latch.mark_done();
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
        let adjusted = attenuate_pcm_for_xfyun(pcm);
        for chunk in adjusted.chunks(XFYUN_FRAME_SIZE) {
            sink.send(Message::Binary(chunk.to_vec().into()))
                .await
                .map_err(|e| AsrError::Network(format!("rtasr-std send audio: {e}")))?;
        }
        if is_last {
            sink.send(Message::Text(r#"{"end": "true"}"#.into()))
                .await
                .map_err(|e| AsrError::Network(format!("rtasr-std send end: {e}")))?;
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
        if let Some(mut sink) = self.sink.lock().await.take() {
            let _ = sink.send(Message::Close(None)).await;
            let _ = sink.close().await;
        }
        self.latch.mark_done();
        Ok(())
    }
}
