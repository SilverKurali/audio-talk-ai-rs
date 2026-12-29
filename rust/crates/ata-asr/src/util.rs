use std::sync::Mutex;
use std::time::Duration;

use ata_core::AsrError;
use rand::RngCore;
use rand::rngs::OsRng;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub const WS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub fn random_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Race-free one-shot completion latch: waiters arriving after `mark_done()`
/// return immediately instead of hanging.
#[derive(Clone)]
pub struct CompletionLatch {
    tx: watch::Sender<bool>,
}

impl CompletionLatch {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self { tx }
    }

    pub fn mark_done(&self) {
        self.tx.send_replace(true);
    }

    pub async fn wait(&self) {
        let mut rx = self.tx.subscribe();
        let _ = rx.wait_for(|&done| done).await;
    }
}

impl Default for CompletionLatch {
    fn default() -> Self {
        Self::new()
    }
}

/// Tracks a single spawned background task (batch HTTP/poll or WebSocket reader)
/// and ensures `abort()` (and `Drop`) immediately cancels any in-flight work.
#[derive(Default)]
pub struct BackgroundTask {
    inner: Mutex<BackgroundTaskInner>,
}

#[derive(Default)]
struct BackgroundTaskInner {
    closed: bool,
    handle: Option<JoinHandle<()>>,
}

impl BackgroundTask {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    pub fn set(&self, handle: JoinHandle<()>) {
        let mut guard = self.inner.lock().unwrap();
        if let Some(prev) = guard.handle.take() {
            prev.abort();
        }
        if guard.closed {
            handle.abort();
        } else {
            guard.handle = Some(handle);
        }
    }

    pub fn abort(&self) {
        let mut guard = self.inner.lock().unwrap();
        guard.closed = true;
        if let Some(handle) = guard.handle.take() {
            handle.abort();
        }
    }
}

impl Drop for BackgroundTask {
    fn drop(&mut self) {
        self.abort();
    }
}

/// Wraps raw 16 kHz mono signed 16-bit LE PCM in a 44-byte RIFF/WAVE header.
pub fn encode_wav_16k_mono_s16le(pcm: &[u8]) -> Vec<u8> {
    let sample_rate: u32 = 16_000;
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let byte_rate: u32 = sample_rate * u32::from(block_align);
    let data_size: u32 = pcm.len() as u32;

    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32.saturating_add(data_size)).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// Upsamples 16 kHz mono s16le PCM to 24 kHz using linear interpolation.
pub fn resample_16k_to_24k_s16le(pcm: &[u8]) -> Vec<u8> {
    let samples = pcm.len() / 2;
    if samples == 0 {
        return pcm.to_vec();
    }
    let out_samples = samples * 3 / 2;
    let mut out = Vec::with_capacity(out_samples * 2);
    for i in 0..out_samples {
        let src_pos = (i as f64) * 2.0 / 3.0;
        let idx = src_pos as usize;
        let frac = src_pos - (idx as f64);
        let s0 = if idx < samples {
            i16::from_le_bytes([pcm[idx * 2], pcm[idx * 2 + 1]])
        } else {
            0
        };
        let s1 = if idx + 1 < samples {
            i16::from_le_bytes([pcm[(idx + 1) * 2], pcm[(idx + 1) * 2 + 1]])
        } else {
            0
        };
        let interp = (f64::from(s0) * (1.0 - frac) + f64::from(s1) * frac)
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.extend_from_slice(&interp.to_le_bytes());
    }
    out
}

pub fn normalize_lang(lang: &str) -> String {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        return "zh".to_string();
    }
    if lower.starts_with("en") {
        return "en".to_string();
    }
    if lower.starts_with("ja") {
        return "ja".to_string();
    }
    lower.chars().take(2).collect()
}

pub fn build_http_client(timeout: Duration) -> Result<reqwest::Client, AsrError> {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| AsrError::Network(format!("build http client: {e}")))
}

pub async fn connect_ws_with_headers(
    url: &str,
    headers: &[(&str, &str)],
) -> Result<WsStream, AsrError> {
    connect_ws_with_headers_timeout(url, headers, WS_HANDSHAKE_TIMEOUT).await
}

pub async fn connect_ws_with_headers_timeout(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<WsStream, AsrError> {
    let mut req = url
        .into_client_request()
        .map_err(|e| AsrError::Config(format!("invalid websocket url {url:?}: {e}")))?;
    for &(name, value) in headers {
        let hname = HeaderName::from_bytes(name.as_bytes())
            .map_err(|e| AsrError::Config(format!("invalid header name {name:?}: {e}")))?;
        let hval = HeaderValue::from_str(value)
            .map_err(|e| AsrError::Config(format!("invalid header value for {name:?}: {e}")))?;
        req.headers_mut().insert(hname, hval);
    }

    let connect_res = tokio::time::timeout(timeout, connect_async(req))
        .await
        .map_err(|_| {
            AsrError::Timeout(format!(
                "websocket handshake timed out after {timeout:?}"
            ))
        })?;

    match connect_res {
        Ok((stream, _resp)) => Ok(stream),
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            let status = resp.status();
            let body = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            if status.as_u16() == 401 || status.as_u16() == 403 {
                Err(AsrError::Auth(format!("HTTP {} {}", status.as_u16(), body)))
            } else {
                Err(AsrError::Network(format!(
                    "websocket dial: HTTP {} {}",
                    status.as_u16(),
                    body
                )))
            }
        }
        Err(err) => Err(AsrError::Network(format!("websocket dial: {err}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_encoder_writes_valid_44_byte_riff_header() {
        let pcm = vec![0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06];
        let wav = encode_wav_16k_mono_s16le(&pcm);
        assert_eq!(wav.len(), 44 + pcm.len());
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            36 + pcm.len() as u32
        );
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            pcm.len() as u32
        );
        assert_eq!(&wav[44..], &pcm);
    }

    #[test]
    fn resample_16k_to_24k_scales_sample_count_by_1_5x() {
        let mut pcm = Vec::with_capacity(320);
        for i in 0..160i16 {
            pcm.extend_from_slice(&(i * 100).to_le_bytes());
        }
        let out = resample_16k_to_24k_s16le(&pcm);
        assert_eq!(out.len(), 480);
        let first = i16::from_le_bytes([out[0], out[1]]);
        assert_eq!(first, 0);
        let second = i16::from_le_bytes([out[2], out[3]]);
        assert!((65..=67).contains(&second), "got {second}");
    }

    #[test]
    fn normalize_lang_handles_multibyte_utf8_without_panicking() {
        assert_eq!(normalize_lang("zh-CN"), "zh");
        assert_eq!(normalize_lang("EN-us"), "en");
        assert_eq!(normalize_lang("ja-JP"), "ja");
        assert_eq!(normalize_lang("fr-FR"), "fr");
        assert_eq!(normalize_lang("中文"), "中文");
        assert_eq!(normalize_lang("한국어"), "한국");
        assert_eq!(normalize_lang("a中"), "a中");
        assert_eq!(normalize_lang("k"), "k");
        assert_eq!(normalize_lang(""), "");
    }

    #[tokio::test]
    async fn completion_latch_wait_after_mark_done_returns_immediately() {
        let latch = CompletionLatch::new();
        latch.mark_done();
        tokio::time::timeout(Duration::from_millis(100), latch.wait())
            .await
            .expect("wait() after mark_done() with zero prior subscribers must not hang");
    }

    #[tokio::test]
    async fn connect_ws_times_out_on_blackholed_endpoint() {
        use tokio::net::TcpListener;

        assert_eq!(WS_HANDSHAKE_TIMEOUT, Duration::from_secs(10));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _blackhole = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });

        let err = connect_ws_with_headers_timeout(
            &format!("ws://{addr}/ws"),
            &[],
            Duration::from_millis(80),
        )
        .await
        .expect_err("blackholed WS endpoint must time out");

        assert!(
            matches!(err, AsrError::Timeout(_)),
            "expected AsrError::Timeout, got {err:?}"
        );
    }
}
