use std::sync::{Mutex, Once};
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

static RUSTLS_PROVIDER_INIT: Once = Once::new();

/// Ensures a process-level `rustls` `CryptoProvider` (`ring`) is installed so `tokio-tungstenite`
/// `wss://` handshakes never panic when constructing `rustls::ClientConfig`.
pub fn ensure_rustls_crypto_provider() {
    RUSTLS_PROVIDER_INIT.call_once(|| {
        // Intentionally use `ring` (already compiled via `rustls-webpki`) instead of `aws-lc-rs`
        // to keep Fedora RPM builds free of CMake/C++ crypto toolchains and OpenSSL.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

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

pub async fn connect_ws_with_headers(
    url: &str,
    headers: &[(&str, &str)],
) -> Result<WsStream, AsrError> {
    let (stream, _) =
        connect_ws_with_headers_meta_timeout(url, headers, WS_HANDSHAKE_TIMEOUT).await?;
    Ok(stream)
}

pub async fn connect_ws_with_headers_meta(
    url: &str,
    headers: &[(&str, &str)],
) -> Result<(WsStream, Option<String>), AsrError> {
    connect_ws_with_headers_meta_timeout(url, headers, WS_HANDSHAKE_TIMEOUT).await
}

pub async fn connect_ws_with_headers_timeout(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<WsStream, AsrError> {
    let (stream, _) = connect_ws_with_headers_meta_timeout(url, headers, timeout).await?;
    Ok(stream)
}

pub async fn connect_ws_with_headers_meta_timeout(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<(WsStream, Option<String>), AsrError> {
    ensure_rustls_crypto_provider();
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
        Ok((stream, resp)) => {
            let log_id = resp
                .headers()
                .get("x-tt-logid")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            Ok((stream, log_id))
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            let status = resp.status().as_u16();
            let header_str = |key: &str| {
                resp.headers()
                    .get(key)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let api_code = header_str("x-api-status-code");
            let api_msg = header_str("x-api-message");
            let log_id = header_str("x-tt-logid");
            let body = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).trim().to_owned())
                .filter(|s| !s.is_empty());

            let mut parts = vec![format!("HTTP {status}")];
            if let Some(code) = api_code {
                parts.push(format!("code={code}"));
            }
            if let Some(msg) = api_msg {
                parts.push(msg);
            }
            if let Some(b) = body {
                parts.push(b);
            }
            if let Some(lid) = log_id {
                parts.push(format!("logid={lid}"));
            }
            let detail = parts.join(" | ");

            if status == 401 {
                Err(AsrError::Auth(format!(
                    "{detail}（请确认填写的是火山 APP ID + Access Token，而非 Secret Key；或使用新版单密钥 API Key）"
                )))
            } else if status == 403 {
                Err(AsrError::Auth(format!(
                    "{detail}（权限被拒：请核对 Resource ID 与已开通版本是否一致，豆包 2.0 小时版为 volc.seedasr.sauc.duration，1.0 为 volc.bigasr.sauc.duration）"
                )))
            } else {
                Err(AsrError::Network(format!("websocket dial: {detail}")))
            }
        }
        Err(err) => Err(AsrError::Network(format!("websocket dial: {err}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn connect_ws_surfaces_volcengine_401_and_403_headers_and_hints() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        for (status, expected_hint) in [
            ("401 Unauthorized", "APP ID + Access Token"),
            ("403 Forbidden", "volc.seedasr.sauc.duration"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let status_owned = status.to_string();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status_owned}\r\nX-Api-Status-Code: 45000010\r\nX-Api-Message: resource not granted\r\nX-Tt-Logid: log-test-123\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });

            let err = connect_ws_with_headers_meta_timeout(
                &format!("ws://{addr}/ws"),
                &[],
                Duration::from_secs(2),
            )
            .await
            .expect_err("expected auth error");
            let _ = server.await;

            match err {
                AsrError::Auth(msg) => {
                    assert!(msg.contains("logid=log-test-123"), "missing logid in {msg}");
                    assert!(
                        msg.contains("resource not granted"),
                        "missing X-Api-Message in {msg}"
                    );
                    assert!(msg.contains(expected_hint), "missing hint in {msg}");
                }
                other => panic!("expected AsrError::Auth, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn connect_ws_initializes_rustls_tls_without_panicking() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut first = [0u8; 3];
            let n = sock.read(&mut first).await.unwrap_or(0);
            (n, first)
        });

        let err = connect_ws_with_headers_meta_timeout(
            &format!("wss://{addr}/ws"),
            &[],
            Duration::from_secs(2),
        )
        .await
        .expect_err("raw TCP peer closing after ClientHello must return a clean error");

        let (n, first) = server.await.unwrap();
        assert!(
            matches!(err, AsrError::Network(_)),
            "expected AsrError::Network, got {err:?}"
        );
        assert!(
            n >= 2 && first[0] == 0x16 && first[1] == 0x03,
            "expected TLS ClientHello record (0x16 0x03...), got n={n} bytes={first:?}"
        );
    }
}
