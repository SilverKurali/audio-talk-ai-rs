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
