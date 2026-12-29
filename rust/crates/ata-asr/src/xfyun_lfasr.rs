use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ata_core::{AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderMeta};
use async_trait::async_trait;
use rand::Rng;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::util::{
    BackgroundTask, CompletionLatch, build_http_client, encode_wav_16k_mono_s16le,
};
use crate::xfyun_common::{
    beijing_iso8601_now, encode_query_params, hmac_sha256_base64, parse_lattice_result,
    query_escape_go, rfc1123_gmt_now, sha256_digest_header, sign_md5_hmac_sha1,
    sign_sorted_params_hmac_sha1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LfasrVariant {
    Standard,
    LargeModel,
    Fast,
}

fn common_lfasr_fields(key_label: &str, key_help: &str, sec_label: &str, sec_help: &str) -> Vec<FieldDef> {
    vec![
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
            label: key_label.to_string(),
            help: key_help.to_string(),
            field_type: FieldType::Secret,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: true,
        },
        FieldDef {
            key: "api_secret".to_string(),
            label: sec_label.to_string(),
            help: sec_help.to_string(),
            field_type: FieldType::Secret,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: true,
        },
        FieldDef {
            key: "pd".to_string(),
            label: "领域".to_string(),
            help: "可选: court/edu/finance/medical/tech/sport".to_string(),
            field_type: FieldType::Text,
            default: String::new(),
            options: Vec::new(),
            labels: Vec::new(),
            secret: false,
        },
    ]
}

pub fn meta_standard() -> ProviderMeta {
    ProviderMeta {
        display_name: "讯飞录音转写".to_string(),
        fields: common_lfasr_fields(
            "API Key",
            "讯飞 API Key / AccessKeyId",
            "API Secret",
            "讯飞 API Secret / SecretKey",
        ),
    }
}

pub fn meta_llm() -> ProviderMeta {
    ProviderMeta {
        display_name: "讯飞转写大模型".to_string(),
        fields: common_lfasr_fields(
            "AccessKeyId",
            "讯飞 AccessKeyId",
            "AccessKeySecret",
            "讯飞 AccessKeySecret",
        ),
    }
}

pub fn meta_fast() -> ProviderMeta {
    ProviderMeta {
        display_name: "讯飞极速转写".to_string(),
        fields: common_lfasr_fields(
            "API Key",
            "讯飞 API Key / AccessKeyId",
            "API Secret",
            "讯飞 API Secret / SecretKey",
        ),
    }
}

pub fn create_standard(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_variant(LfasrVariant::Standard, common, cfg)
}

pub fn create_llm(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_variant(LfasrVariant::LargeModel, common, cfg)
}

pub fn create_fast(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    create_variant(LfasrVariant::Fast, common, cfg)
}

fn create_variant(
    variant: LfasrVariant,
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let app_id = cfg.get("app_id").cloned().unwrap_or_default();
    let api_key = cfg.get("api_key").cloned().unwrap_or_default();
    let api_secret = cfg.get("api_secret").cloned().unwrap_or_default();
    if app_id.trim().is_empty() || api_key.trim().is_empty() || api_secret.trim().is_empty() {
        return Err(AsrError::Config(
            "xfyun-lfasr: app_id, api_key, api_secret are required".to_string(),
        ));
    }
    let language = cfg
        .get("lang")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| cfg.get("language").filter(|s| !s.trim().is_empty()))
        .cloned()
        .unwrap_or_else(|| "cn".to_string());
    let pd = cfg.get("pd").cloned().unwrap_or_default();

    let (results_tx, _) = broadcast::channel(64);
    Ok(Arc::new(XfyunLfasrClient {
        common,
        variant,
        app_id,
        api_key,
        api_secret,
        language,
        pd,
        base_url_override: None,
        pcm_buf: Arc::new(Mutex::new(Vec::new())),
        last_text: Arc::new(Mutex::new(String::new())),
        results_tx,
        latch: CompletionLatch::new(),
        bg_task: BackgroundTask::new(),
    }))
}

struct XfyunLfasrClient {
    common: AsrCommon,
    variant: LfasrVariant,
    app_id: String,
    api_key: String,
    api_secret: String,
    language: String,
    pd: String,
    base_url_override: Option<String>,
    pcm_buf: Arc<Mutex<Vec<u8>>>,
    last_text: Arc<Mutex<String>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    bg_task: BackgroundTask,
}

#[async_trait]
impl AsrClient for XfyunLfasrClient {
    async fn connect(&self) -> Result<(), AsrError> {
        info!(variant = ?self.variant, app_id = %self.app_id, "iFlytek LFASR ready");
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
        let ctx = BatchCtx {
            variant: self.variant,
            app_id: self.app_id.clone(),
            api_key: self.api_key.clone(),
            api_secret: self.api_secret.clone(),
            language: self.language.clone(),
            pd: self.pd.clone(),
            hotwords: self.common.hotwords.clone(),
            base_url_override: self.base_url_override.clone(),
        };
        let last_text = self.last_text.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();

        let handle = tokio::spawn(async move {
            if all_pcm.is_empty() {
                latch.mark_done();
                return;
            }
            let wav = encode_wav_16k_mono_s16le(&all_pcm);
            let duration_ms = all_pcm.len() / 32;
            let res = match ctx.variant {
                LfasrVariant::Standard => transcribe_standard(&ctx, wav, duration_ms).await,
                LfasrVariant::LargeModel => transcribe_large_model(&ctx, wav, duration_ms).await,
                LfasrVariant::Fast => transcribe_fast(&ctx, wav, duration_ms).await,
            };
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

struct BatchCtx {
    variant: LfasrVariant,
    app_id: String,
    api_key: String,
    api_secret: String,
    language: String,
    pd: String,
    hotwords: Vec<String>,
    base_url_override: Option<String>,
}

#[derive(Deserialize)]
struct OrderUploadResp {
    #[serde(default)]
    code: String,
    #[serde(default, rename = "descInfo")]
    desc_info: String,
    #[serde(default)]
    content: OrderUploadContent,
}

#[derive(Default, Deserialize)]
struct OrderUploadContent {
    #[serde(default, rename = "orderId")]
    order_id: String,
}

#[derive(Deserialize)]
struct OrderQueryResp {
    #[serde(default)]
    code: String,
    #[serde(default)]
    content: OrderQueryContent,
}

#[derive(Default, Deserialize)]
struct OrderQueryContent {
    #[serde(default, rename = "orderInfo")]
    order_info: OrderInfo,
    #[serde(default, rename = "orderResult")]
    order_result: String,
}

#[derive(Default, Deserialize)]
struct OrderInfo {
    #[serde(default)]
    status: i32,
}

fn unix_secs_str() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

fn unix_nanos_str() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string()
}

fn random_alnum(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

// ── Standard (raasr.xfyun.cn) ────────────────────────────────────────────

async fn transcribe_standard(
    ctx: &BatchCtx,
    wav: Vec<u8>,
    duration_ms: usize,
) -> Result<String, AsrError> {
    let client = build_http_client(Duration::from_secs(60))?;
    let ts = unix_secs_str();
    let signa = sign_md5_hmac_sha1(&ctx.app_id, &ts, &ctx.api_secret);

    let base_url = ctx
        .base_url_override
        .as_deref()
        .unwrap_or("https://raasr.xfyun.cn");

    let mut url = format!(
        "{base_url}/v2/api/upload?duration={}&signa={}&fileName=audio.wav&fileSize={}&appId={}&ts={}&language={}&standardWav=1",
        duration_ms / 1000,
        query_escape_go(&signa),
        wav.len(),
        query_escape_go(&ctx.app_id),
        ts,
        query_escape_go(&ctx.language),
    );
    if !ctx.pd.is_empty() {
        url.push_str("&pd=");
        url.push_str(&query_escape_go(&ctx.pd));
    }
    if !ctx.hotwords.is_empty() {
        url.push_str("&hotWord=");
        url.push_str(&query_escape_go(&ctx.hotwords.join("|")));
    }

    let body = client
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .body(wav)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr upload: {e}")))?
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr upload body: {e}")))?;

    let up: OrderUploadResp = serde_json::from_slice(&body)
        .map_err(|e| AsrError::Protocol(format!("lfasr upload resp: {e}")))?;
    if up.code != "000000" {
        return Err(AsrError::Protocol(format!(
            "lfasr upload error {}: {}",
            up.code, up.desc_info
        )));
    }
    let order_id = up.content.order_id;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(AsrError::Timeout("lfasr poll timeout".to_string()));
        }
        let ts = unix_secs_str();
        let signa = sign_md5_hmac_sha1(&ctx.app_id, &ts, &ctx.api_secret);
        let qurl = format!(
            "{base_url}/v2/api/getResult?signa={}&orderId={}&appId={}&ts={}",
            query_escape_go(&signa),
            query_escape_go(&order_id),
            query_escape_go(&ctx.app_id),
            ts
        );
        let Ok(resp) = client
            .post(&qurl)
            .header("Content-Type", "multipart/form-data")
            .send()
            .await
        else {
            warn!("lfasr poll error, retrying");
            continue;
        };
        let Ok(qbody) = resp.bytes().await else {
            continue;
        };
        let Ok(q) = serde_json::from_slice::<OrderQueryResp>(&qbody) else {
            continue;
        };
        if q.code != "000000" {
            continue;
        }
        match q.content.order_info.status {
            4 => {
                return parse_lattice_result(&q.content.order_result).map_err(AsrError::Protocol);
            }
            -1 => return Err(AsrError::Protocol("lfasr transcribe failed".to_string())),
            _ => {}
        }
    }
}

// ── Large Model (office-api-ist-dx.iflyaisol.com) ────────────────────────

async fn transcribe_large_model(
    ctx: &BatchCtx,
    wav: Vec<u8>,
    duration_ms: usize,
) -> Result<String, AsrError> {
    let client = build_http_client(Duration::from_secs(60))?;
    let mut params = BTreeMap::new();
    params.insert("accessKeyId".to_string(), ctx.api_key.clone());
    params.insert("appId".to_string(), ctx.app_id.clone());
    params.insert("dateTime".to_string(), beijing_iso8601_now());
    params.insert("duration".to_string(), duration_ms.to_string());
    params.insert("fileName".to_string(), "audio.wav".to_string());
    params.insert("fileSize".to_string(), wav.len().to_string());
    params.insert("language".to_string(), ctx.language.clone());
    params.insert("signatureRandom".to_string(), random_alnum(16));
    if !ctx.pd.is_empty() {
        params.insert("pd".to_string(), ctx.pd.clone());
    }
    let sig = sign_sorted_params_hmac_sha1(&params, &ctx.api_secret, false);
    params.insert("signature".to_string(), sig.clone());

    let url = format!(
        "https://office-api-ist-dx.iflyaisol.com/v2/upload?{}",
        encode_query_params(&params)
    );
    let body = client
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .header("signature", &sig)
        .body(wav)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-llm upload: {e}")))?
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-llm upload body: {e}")))?;

    let up: OrderUploadResp = serde_json::from_slice(&body)
        .map_err(|e| AsrError::Protocol(format!("lfasr-llm upload resp: {e}")))?;
    if up.code != "000000" {
        return Err(AsrError::Protocol(format!(
            "lfasr-llm upload error {}: {}",
            up.code, up.desc_info
        )));
    }
    let order_id = up.content.order_id;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(AsrError::Timeout("lfasr-llm poll timeout".to_string()));
        }
        let mut qparams = BTreeMap::new();
        qparams.insert("accessKeyId".to_string(), ctx.api_key.clone());
        qparams.insert("dateTime".to_string(), beijing_iso8601_now());
        qparams.insert("orderId".to_string(), order_id.clone());
        qparams.insert("resultType".to_string(), "transfer".to_string());
        qparams.insert("signatureRandom".to_string(), random_alnum(16));
        let qsig = sign_sorted_params_hmac_sha1(&qparams, &ctx.api_secret, false);
        qparams.insert("signature".to_string(), qsig.clone());

        let qurl = format!(
            "https://office-api-ist-dx.iflyaisol.com/v2/getResult?{}",
            encode_query_params(&qparams)
        );
        let Ok(resp) = client
            .post(&qurl)
            .header("Content-Type", "application/json")
            .header("signature", &qsig)
            .body("{}")
            .send()
            .await
        else {
            continue;
        };
        let Ok(qbody) = resp.bytes().await else {
            continue;
        };
        let Ok(q) = serde_json::from_slice::<OrderQueryResp>(&qbody) else {
            continue;
        };
        if q.code != "000000" {
            continue;
        }
        match q.content.order_info.status {
            4 => {
                return parse_lattice_result(&q.content.order_result).map_err(AsrError::Protocol);
            }
            -1 => return Err(AsrError::Protocol("lfasr-llm transcribe failed".to_string())),
            _ => {}
        }
    }
}

// ── Fast OST (upload-ost-api.xfyun.cn + ost-api.xfyun.cn) ────────────────

fn build_ost_auth(host: &str, request_line: &str, body: &[u8], api_key: &str, api_secret: &str) -> (String, String, String) {
    let date = rfc1123_gmt_now();
    let digest = sha256_digest_header(body);
    let sign_origin = format!("host: {host}\ndate: {date}\n{request_line}\ndigest: {digest}");
    let sig = hmac_sha256_base64(api_secret, &sign_origin);
    let auth = format!(
        "api_key=\"{api_key}\", algorithm=\"hmac-sha256\", headers=\"host date request-line digest\", signature=\"{sig}\""
    );
    (date, digest, auth)
}

fn build_ost_multipart_body(boundary: &str, app_id: &str, request_id: &str, wav: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"data\"; filename=\"audio.wav\"\r\nContent-Type: application/octet-stream\r\n\r\n",
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n");

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"app_id\"\r\n\r\n{app_id}\r\n").as_bytes(),
    );

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"request_id\"\r\n\r\n{request_id}\r\n")
            .as_bytes(),
    );

    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

#[derive(Deserialize)]
struct FastUploadResp {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: FastUploadData,
}

#[derive(Default, Deserialize)]
struct FastUploadData {
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct FastCreateResp {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: FastCreateData,
}

#[derive(Default, Deserialize)]
struct FastCreateData {
    #[serde(default)]
    task_id: String,
}

#[derive(Deserialize)]
struct FastQueryResp {
    #[serde(default)]
    code: i32,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: FastQueryData,
}

#[derive(Default, Deserialize)]
struct FastQueryData {
    #[serde(default)]
    status: i32,
    #[serde(default)]
    result: String,
}

pub fn parse_fast_result(result_str: &str) -> String {
    parse_lattice_result(result_str).unwrap_or_else(|_| result_str.to_string())
}

async fn transcribe_fast(
    ctx: &BatchCtx,
    wav: Vec<u8>,
    duration_ms: usize,
) -> Result<String, AsrError> {
    let client = build_http_client(Duration::from_secs(60))?;
    let file_size = wav.len();

    // 1. Upload
    let upload_host = "upload-ost-api.xfyun.cn";
    let boundary = format!("----ataBoundary{}", random_alnum(16));
    let req_id = unix_nanos_str();
    let mp_body = build_ost_multipart_body(&boundary, &ctx.app_id, &req_id, &wav);
    let (date, digest, auth) = build_ost_auth(
        upload_host,
        "POST /file/upload HTTP/1.1",
        &mp_body,
        &ctx.api_key,
        &ctx.api_secret,
    );
    let up_bytes = client
        .post(format!("https://{upload_host}/file/upload"))
        .header("Host", upload_host)
        .header("Date", date)
        .header("Digest", digest)
        .header("Authorization", auth)
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .body(mp_body)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-fast upload: {e}")))?
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-fast upload body: {e}")))?;

    let up: FastUploadResp = serde_json::from_slice(&up_bytes)
        .map_err(|e| AsrError::Protocol(format!("lfasr-fast upload resp: {e}")))?;
    if up.code != 0 {
        return Err(AsrError::Protocol(format!(
            "lfasr-fast upload error {}: {}",
            up.code, up.message
        )));
    }
    let audio_url = up.data.url;

    // 2. Create task
    let ost_host = "ost-api.xfyun.cn";
    let mut business = json!({
        "request_id": unix_nanos_str(),
        "language": "zh_cn",
        "domain": "pro_ost_ed",
        "accent": "mandarin",
        "duration": duration_ms / 1000,
    });
    if !ctx.pd.is_empty() {
        business["pd"] = json!(ctx.pd);
    }
    if !ctx.hotwords.is_empty() {
        business["dhw"] = json!(ctx.hotwords.join(","));
    }
    let create_payload = serde_json::to_vec(&json!({
        "common": { "app_id": ctx.app_id },
        "business": business,
        "data": {
            "audio_url": audio_url,
            "audio_src": "http",
            "audio_size": file_size,
            "format": "audio/L16;rate=16000",
            "encoding": "raw",
        }
    }))
    .unwrap_or_default();
    let (date, digest, auth) = build_ost_auth(
        ost_host,
        "POST /v2/ost/pro_create HTTP/1.1",
        &create_payload,
        &ctx.api_key,
        &ctx.api_secret,
    );
    let cr_bytes = client
        .post(format!("https://{ost_host}/v2/ost/pro_create"))
        .header("Host", ost_host)
        .header("Date", date)
        .header("Digest", digest)
        .header("Authorization", auth)
        .header("Content-Type", "application/json")
        .body(create_payload)
        .send()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-fast create: {e}")))?
        .bytes()
        .await
        .map_err(|e| AsrError::Network(format!("lfasr-fast create body: {e}")))?;

    let cr: FastCreateResp = serde_json::from_slice(&cr_bytes)
        .map_err(|e| AsrError::Protocol(format!("lfasr-fast create resp: {e}")))?;
    if cr.code != 0 {
        return Err(AsrError::Protocol(format!(
            "lfasr-fast create error {}: {}",
            cr.code, cr.message
        )));
    }
    let task_id = cr.data.task_id;

    // 3. Poll query
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(AsrError::Timeout("lfasr-fast poll timeout".to_string()));
        }
        let query_payload = serde_json::to_vec(&json!({
            "common": { "app_id": ctx.app_id },
            "business": { "task_id": task_id },
        }))
        .unwrap_or_default();
        let (date, digest, auth) = build_ost_auth(
            ost_host,
            "POST /v2/ost/query HTTP/1.1",
            &query_payload,
            &ctx.api_key,
            &ctx.api_secret,
        );
        let Ok(resp) = client
            .post(format!("https://{ost_host}/v2/ost/query"))
            .header("Host", ost_host)
            .header("Date", date)
            .header("Digest", digest)
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(query_payload)
            .send()
            .await
        else {
            continue;
        };
        let Ok(qbytes) = resp.bytes().await else {
            continue;
        };
        let Ok(q) = serde_json::from_slice::<FastQueryResp>(&qbytes) else {
            continue;
        };
        if q.code != 0 {
            return Err(AsrError::Protocol(format!(
                "lfasr-fast query error {}: {}",
                q.code, q.message
            )));
        }
        match q.data.status {
            2 => return Ok(parse_fast_result(&q.data.result)),
            -1 => return Err(AsrError::Protocol("lfasr-fast transcribe failed".to_string())),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_result_handles_lattice_json_and_plain_text_fallback() {
        let lattice = r#"{"lattice":[{"json_1best":"{\"st\":{\"rt\":[{\"ws\":[{\"cw\":[{\"w\":\"极速\"}]}]}]}}"}]}"#;
        assert_eq!(parse_fast_result(lattice), "极速");
        assert_eq!(parse_fast_result("plain text result"), "plain text result");
    }

    #[tokio::test]
    async fn close_aborts_polling_task_immediately() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (upload_replied_tx, upload_replied_rx) = tokio::sync::oneshot::channel();
        let _server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await;
            let body = r#"{"code":"000000","content":{"orderId":"ord-123"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
            let _ = upload_replied_tx.send(());
        });

        let (results_tx, _) = broadcast::channel(64);
        let client = XfyunLfasrClient {
            common: AsrCommon::default(),
            variant: LfasrVariant::Standard,
            app_id: "app".to_string(),
            api_key: "key".to_string(),
            api_secret: "secret".to_string(),
            language: "cn".to_string(),
            pd: String::new(),
            base_url_override: Some(format!("http://{addr}")),
            pcm_buf: Arc::new(Mutex::new(Vec::new())),
            last_text: Arc::new(Mutex::new(String::new())),
            results_tx,
            latch: CompletionLatch::new(),
            bg_task: BackgroundTask::new(),
        };

        client.connect().await.unwrap();
        client.send_audio(&[1, 2, 3, 4], true).await.unwrap();

        // Wait until upload finishes and background task enters the 3s/5-min poll loop
        tokio::time::timeout(Duration::from_secs(2), upload_replied_rx)
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            Arc::strong_count(&client.last_text),
            2,
            "polling task should still be alive before close()"
        );

        client.close().await.unwrap();
        tokio::time::timeout(Duration::from_millis(200), client.wait_final())
            .await
            .unwrap()
            .unwrap();

        for _ in 0..40 {
            if Arc::strong_count(&client.last_text) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            Arc::strong_count(&client.last_text),
            1,
            "close() must abort LFASR polling task so its Arc clones are dropped immediately"
        );
    }
}
