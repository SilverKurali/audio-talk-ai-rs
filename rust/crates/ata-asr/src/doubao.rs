use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::sync::{Arc, Mutex};

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use flate2::read::GzDecoder;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info};

use crate::util::{
    BackgroundTask, CompletionLatch, WsStream, connect_ws_with_headers, random_uuid_v4,
};

const DOUBAO_URL: &str = "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async";
const DEFAULT_RESOURCE_ID: &str = "volc.bigasr.sauc.duration";

const HDR_VERSION: u8 = 0x10;
const HDR_HEADER_SIZE: u8 = 0x01;
const MSG_FULL_CLIENT_REQ: u8 = 0x10;
const MSG_AUDIO_ONLY: u8 = 0x20;
const HDR_JSON: u8 = 0x10;
const HDR_RAW_AUDIO: u8 = 0x00;
const COMPRESS_GZIP: u8 = 0x01;

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "豆包".to_string(),
        fields: vec![
            FieldDef {
                key: "app_key".to_string(),
                label: "App Key".to_string(),
                help: "火山 App ID".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "access_key".to_string(),
                label: "Access Key".to_string(),
                help: "火山 Access Token".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "resource_id".to_string(),
                label: "Resource ID".to_string(),
                help: "火山资源 ID".to_string(),
                field_type: FieldType::Text,
                default: DEFAULT_RESOURCE_ID.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
        ],
    }
}

pub fn build_hotwords_context(words: &[String]) -> Option<String> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for raw in words {
        let w = raw.trim();
        if w.is_empty() || !seen.insert(w.to_string()) {
            continue;
        }
        items.push(json!({ "word": w }));
    }
    if items.is_empty() {
        return None;
    }
    serde_json::to_string(&json!({ "hotwords": items })).ok()
}

pub fn encode_full_client_request(common: &AsrCommon) -> Vec<u8> {
    let mut request = json!({
        "model_name": "bigmodel",
        "enable_itn": true,
        "enable_punc": true,
        "enable_ddc": false,
        "enable_word": false,
        "enable_nonstream": true,
        "result_type": "full",
        "show_utterances": true,
    });
    if let Some(ctx) = build_hotwords_context(&common.hotwords) {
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
    frame.extend_from_slice(&[HDR_VERSION | HDR_HEADER_SIZE, MSG_FULL_CLIENT_REQ, HDR_JSON, 0x00]);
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

pub fn parse_server_response(data: &[u8]) -> Option<(String, bool)> {
    if data.len() < 8 {
        return None;
    }
    let header_size = ((data[0] & 0x0F) as usize) * 4;
    if header_size < 4 || data.len() < header_size + 4 {
        return None;
    }
    let flags = data[1] & 0x0F;
    let msg_type = (data[1] >> 4) & 0x0F;
    if msg_type != 0x09 {
        return None;
    }
    let compression = data[2] & 0x0F;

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
    let payload_size = u32::from_be_bytes(data[size_offset..payload_offset].try_into().ok()?) as usize;
    let payload_end = payload_offset.checked_add(payload_size)?;
    if data.len() < payload_end {
        return None;
    }
    let raw_payload = &data[payload_offset..payload_end];

    let decoded_bytes: Vec<u8>;
    let json_slice = if compression == COMPRESS_GZIP {
        let mut decoder = GzDecoder::new(raw_payload);
        let mut buf = Vec::new();
        decoder.read_to_end(&mut buf).ok()?;
        decoded_bytes = buf;
        &decoded_bytes
    } else {
        raw_payload
    };

    let parsed: ServerResp = serde_json::from_slice(json_slice).ok()?;
    // Volcengine SAUC v3 marks the stream's final packet via header flags 0x02 or 0x03.
    // Mid-recording utterances can have `definite: true` after pauses while the user is
    // still speaking, so `definite` must not terminate `wait_final()`.
    let is_final = flags == 0x02 || flags == 0x03;
    if parsed.result.text.is_empty() {
        return None;
    }
    Some((parsed.result.text, is_final))
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let app_key = cfg.get("app_key").cloned().unwrap_or_default();
    let access_key = cfg.get("access_key").cloned().unwrap_or_default();
    if app_key.trim().is_empty() || access_key.trim().is_empty() {
        return Err(AsrError::Config(
            "doubao: app_key and access_key are required".to_string(),
        ));
    }
    let resource_id = cfg
        .get("resource_id")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_RESOURCE_ID.to_string());

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(DoubaoClient {
        common,
        app_key,
        access_key,
        resource_id,
        sink: AsyncMutex::new(None),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct DoubaoClient {
    common: AsrCommon,
    app_key: String,
    access_key: String,
    resource_id: String,
    sink: AsyncMutex<Option<SplitSink<WsStream, Message>>>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for DoubaoClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(url = DOUBAO_URL, "connecting to Doubao SAUC ASR");
        let req_id = random_uuid_v4();
        let conn_id = random_uuid_v4();
        let ws = connect_ws_with_headers(
            DOUBAO_URL,
            &[
                ("X-Api-App-Key", &self.app_key),
                ("X-Api-Access-Key", &self.access_key),
                ("X-Api-Resource-Id", &self.resource_id),
                ("X-Api-Request-Id", &req_id),
                ("X-Api-Connect-Id", &conn_id),
                ("X-Api-Sequence", "-1"),
            ],
        )
        .await?;

        let (mut sink, mut stream) = ws.split();
        let init_frame = encode_full_client_request(&self.common);
        sink.send(Message::Binary(init_frame.into()))
            .await
            .map_err(|e| AsrError::Network(format!("doubao send init: {e}")))?;

        *self.sink.lock().await = Some(sink);

        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            while let Some(msg_res) = stream.next().await {
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        debug!("doubao ws read ended: {err}");
                        break;
                    }
                };
                match msg {
                    Message::Binary(data) => {
                        if let Some((text, is_final)) = parse_server_response(&data) {
                            *last_text.lock().unwrap() = text.clone();
                            let _ = results_tx.send(AsrResult {
                                text,
                                is_final,
                                error: None,
                            });
                            if is_final {
                                latch.mark_done();
                            }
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

        // Full client request frame header + length + JSON
        let req_frame = encode_full_client_request(&AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Wayland".to_string()],
        });
        assert_eq!(&req_frame[0..4], &[0x11, 0x10, 0x10, 0x00]);
        let req_len = u32::from_be_bytes(req_frame[4..8].try_into().unwrap()) as usize;
        assert_eq!(req_frame.len(), 8 + req_len);
        let req_payload: serde_json::Value = serde_json::from_slice(&req_frame[8..]).unwrap();
        assert_eq!(req_payload["user"]["uid"], "koe");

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
        assert_eq!(parse_server_response(&[0x11, 0x90, 0x10, 0x00, 0, 0, 0, 5]), None);
    }

    #[test]
    fn doubao_mid_recording_definite_utterance_does_not_mark_stream_final() {
        // flags == 0x01 (non-final mid-stream packet) with utterances[0].definite == true
        let mid_definite_json = r#"{"result":{"text":"第一句结束了。","utterances":[{"text":"第一句结束了。","definite":true}]}}"#.as_bytes();
        let mut mid_frame = vec![0x11, 0x91, 0x10, 0x00, 0, 0, 0, 1];
        mid_frame.extend_from_slice(&(mid_definite_json.len() as u32).to_be_bytes());
        mid_frame.extend_from_slice(mid_definite_json);
        assert_eq!(
            parse_server_response(&mid_frame),
            Some(("第一句结束了。".to_string(), false)),
            "mid-stream definite utterance must not prematurely mark stream final"
        );

        // flags == 0x02 (final packet without sequence number? bit 1 set => has sequence)
        let final_json = r#"{"result":{"text":"第一句结束了。第二句。"}}"#.as_bytes();
        let mut final_frame = vec![0x11, 0x92, 0x10, 0x00, 0, 0, 0, 2];
        final_frame.extend_from_slice(&(final_json.len() as u32).to_be_bytes());
        final_frame.extend_from_slice(final_json);
        assert_eq!(
            parse_server_response(&final_frame),
            Some(("第一句结束了。第二句。".to_string(), true))
        );
    }
}
