use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use ata_core::{
    AppState, AsrProviderConfig, AsrRegistry, AudioRecorderFactory, Config, VoiceConfig,
    parse_hotkey, save_config, validate_voice_hotkey,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::NaiveDate;
use rust_embed::Embed;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::history::HistoryStore;

#[derive(Embed)]
#[folder = "static/"]
struct StaticAssets;

#[derive(Clone)]
pub struct WebUiContext {
    pub state: Arc<AppState>,
    pub history: Arc<HistoryStore>,
    pub asr_registry: Arc<dyn AsrRegistry>,
    pub recorder_factory: Arc<dyn AudioRecorderFactory>,
    pub config_path: Option<PathBuf>,
    pub key_path: Option<PathBuf>,
}

#[derive(Clone)]
struct RouterState {
    ctx: WebUiContext,
    config_lock: Arc<Mutex<()>>,
}

pub fn build_webui_router(ctx: WebUiContext) -> Router {
    let state = RouterState {
        ctx,
        config_lock: Arc::new(Mutex::new(())),
    };

    Router::new()
        .route("/api/config", get(handle_get_config).put(handle_put_config))
        .route("/api/config/voice", put(handle_put_voice_config))
        .route(
            "/api/providers",
            get(handle_get_providers).post(handle_post_provider),
        )
        .route(
            "/api/providers/{name}",
            put(handle_put_provider).delete(handle_delete_provider),
        )
        .route("/api/providers-default/{name}", put(handle_set_default))
        .route(
            "/api/history",
            get(handle_get_history).delete(handle_delete_history),
        )
        .route("/api/history/export", get(handle_export_history))
        .route("/api/history/dates", get(handle_get_date_stats))
        .route("/api/status", get(handle_get_status))
        .route("/api/provider-types", get(handle_get_provider_types))
        .route("/api/devices/audio", get(handle_list_audio_devices))
        .route("/api/hotkey/validate", get(handle_validate_hotkey))
        .route("/", get(handle_index))
        .route("/{*path}", get(handle_static))
        .with_state(state)
}

pub fn spawn_history_recorder(
    state: Arc<AppState>,
    history: Arc<HistoryStore>,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.transcription_rx();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(evt) => {
                        if !evt.text.trim().is_empty() {
                            history.add(evt.text, evt.provider, evt.duration_secs, None);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(skipped, "history subscriber lagged behind transcription events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

pub fn spawn_webui_server(
    ctx: WebUiContext,
    port: u16,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let bind_addr = format!("127.0.0.1:{port}");
        let listener = match tokio::net::TcpListener::bind(&bind_addr).await {
            Ok(l) => l,
            Err(err) => {
                error!(addr = %bind_addr, error = %err, "failed to bind WebUI server");
                ctx.state
                    .push_log(format!("WebUI 启动失败 ({bind_addr}): {err}"));
                return;
            }
        };

        info!(addr = %bind_addr, "WebUI started");
        ctx.state
            .push_log(format!("WebUI 已启动: http://{bind_addr}"));
        let router = build_webui_router(ctx);
        if let Err(err) = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
        {
            error!(error = %err, "WebUI server exited with error");
        }
    })
}

fn content_type_for(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".ico") {
        "image/x-icon"
    } else {
        "application/octet-stream"
    }
}

fn serve_asset(path: &str) -> Response {
    let trimmed = path.trim_start_matches('/');
    let asset_path = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };
    match StaticAssets::get(asset_path) {
        Some(content) => {
            let mut resp = content.data.into_owned().into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(content_type_for(asset_path)),
            );
            resp
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn handle_index() -> Response {
    serve_asset("index.html")
}

async fn handle_static(AxumPath(path): AxumPath<String>) -> Response {
    serve_asset(&path)
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": msg.into() })))
}

fn persist_and_publish(ctx: &WebUiContext, cfg: Config) -> Result<(), (StatusCode, Json<Value>)> {
    save_config(&cfg, ctx.config_path.as_deref(), ctx.key_path.as_deref())
        .map_err(|err| err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    ctx.state.publish_config(cfg);
    Ok(())
}

async fn handle_get_config(State(st): State<RouterState>) -> impl IntoResponse {
    Json(st.ctx.state.current_config())
}

async fn handle_put_config(
    State(st): State<RouterState>,
    Json(cfg): Json<Config>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _guard = st.config_lock.lock().await;
    persist_and_publish(&st.ctx, cfg)?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn handle_put_voice_config(
    State(st): State<RouterState>,
    Json(vc): Json<VoiceConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _guard = st.config_lock.lock().await;
    let mut cfg = st.ctx.state.current_config();
    cfg.voice = vc;
    persist_and_publish(&st.ctx, cfg)?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn handle_get_providers(State(st): State<RouterState>) -> impl IntoResponse {
    let cfg = st.ctx.state.current_config();
    Json(cfg.resolve_asr_providers())
}

async fn handle_post_provider(
    State(st): State<RouterState>,
    Json(mut provider): Json<AsrProviderConfig>,
) -> Result<(StatusCode, Json<AsrProviderConfig>), (StatusCode, Json<Value>)> {
    if provider.name.trim().is_empty() || provider.provider_type.trim().is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "name and type required",
        ));
    }
    let _guard = st.config_lock.lock().await;
    let mut cfg = st.ctx.state.current_config();
    if cfg.asr_providers.is_empty() {
        provider.default = true;
    } else if provider.default {
        for existing in &mut cfg.asr_providers {
            existing.default = false;
        }
    }
    cfg.asr_providers.push(provider.clone());
    persist_and_publish(&st.ctx, cfg)?;
    Ok((StatusCode::CREATED, Json(provider)))
}

async fn handle_put_provider(
    State(st): State<RouterState>,
    AxumPath(name): AxumPath<String>,
    Json(mut provider): Json<AsrProviderConfig>,
) -> Result<Json<AsrProviderConfig>, (StatusCode, Json<Value>)> {
    let _guard = st.config_lock.lock().await;
    let mut cfg = st.ctx.state.current_config();
    if cfg.asr_providers.is_empty() {
        cfg.asr_providers = cfg.resolve_asr_providers();
    }
    let Some(idx) = cfg.asr_providers.iter().position(|p| p.name == name) else {
        return Err(err_json(StatusCode::NOT_FOUND, "provider not found"));
    };
    provider.name = name;
    if provider.provider_type.is_empty() {
        provider.provider_type = cfg.asr_providers[idx].provider_type.clone();
    }
    if provider.default {
        for existing in &mut cfg.asr_providers {
            existing.default = false;
        }
    }
    cfg.asr_providers[idx] = provider.clone();
    persist_and_publish(&st.ctx, cfg)?;
    Ok(Json(provider))
}

async fn handle_delete_provider(
    State(st): State<RouterState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _guard = st.config_lock.lock().await;
    let mut cfg = st.ctx.state.current_config();
    let Some(idx) = cfg.asr_providers.iter().position(|p| p.name == name) else {
        return Err(err_json(StatusCode::NOT_FOUND, "provider not found"));
    };
    cfg.asr_providers.remove(idx);
    if !cfg.asr_providers.is_empty() && !cfg.asr_providers.iter().any(|p| p.default) {
        cfg.asr_providers[0].default = true;
    }
    persist_and_publish(&st.ctx, cfg)?;
    Ok(Json(json!({ "status": "deleted" })))
}

async fn handle_set_default(
    State(st): State<RouterState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _guard = st.config_lock.lock().await;
    let mut cfg = st.ctx.state.current_config();
    if cfg.asr_providers.is_empty() {
        cfg.asr_providers = cfg.resolve_asr_providers();
    }
    let mut found = false;
    for p in &mut cfg.asr_providers {
        if p.name == name {
            p.default = true;
            found = true;
        } else {
            p.default = false;
        }
    }
    if !found {
        return Err(err_json(StatusCode::NOT_FOUND, "provider not found"));
    }
    persist_and_publish(&st.ctx, cfg)?;
    Ok(Json(json!({ "status": "ok" })))
}

#[derive(Deserialize)]
struct HistoryQuery {
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: usize,
}

async fn handle_get_history(
    State(st): State<RouterState>,
    Query(q): Query<HistoryQuery>,
) -> impl IntoResponse {
    let limit = if q.limit == 0 { 50 } else { q.limit };
    let (items, total) = st.ctx.history.list(q.offset, limit);
    let (sessions, chars, duration) = st.ctx.history.stats();
    Json(json!({
        "items": items,
        "total": total,
        "sessions": sessions,
        "chars": chars,
        "duration": duration,
    }))
}

async fn handle_get_date_stats(State(st): State<RouterState>) -> impl IntoResponse {
    Json(st.ctx.history.date_stats())
}

#[derive(Deserialize)]
struct DeleteHistoryRequest {
    #[serde(default)]
    ids: Vec<u64>,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
}

async fn handle_delete_history(
    State(st): State<RouterState>,
    Json(req): Json<DeleteHistoryRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !req.ids.is_empty() {
        let deleted = st.ctx.history.delete_by_ids(&req.ids);
        return Ok(Json(json!({ "deleted": deleted })));
    }
    if !req.from.is_empty() && !req.to.is_empty() {
        let from_date = NaiveDate::parse_from_str(&req.from, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                "invalid date format, use YYYY-MM-DD",
            )
        })?;
        let to_date = NaiveDate::parse_from_str(&req.to, "%Y-%m-%d").map_err(|_| {
            err_json(
                StatusCode::BAD_REQUEST,
                "invalid date format, use YYYY-MM-DD",
            )
        })?;
        let from = from_date
            .and_hms_opt(0, 0, 0)
            .expect("valid midnight")
            .and_utc();
        let to = to_date
            .and_hms_nano_opt(23, 59, 59, 999_999_999)
            .expect("valid end of day")
            .and_utc();
        let deleted = st.ctx.history.delete_by_date_range(from, to);
        return Ok(Json(json!({ "deleted": deleted })));
    }
    Err(err_json(
        StatusCode::BAD_REQUEST,
        "provide ids or date range",
    ))
}

#[derive(Deserialize)]
struct ExportQuery {
    #[serde(default)]
    format: String,
}

async fn handle_export_history(
    State(st): State<RouterState>,
    Query(q): Query<ExportQuery>,
) -> Response {
    let format = if q.format.is_empty() {
        "txt"
    } else {
        q.format.as_str()
    };
    let items = st.ctx.history.export_all();
    if format == "json" {
        let body = serde_json::to_vec_pretty(&items).unwrap_or_else(|_| b"[]".to_vec());
        return (
            [
                (header::CONTENT_TYPE, "application/json"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"history.json\"",
                ),
            ],
            body,
        )
            .into_response();
    }

    let all_meta = st.ctx.asr_registry.all_meta();
    let mut out = String::new();
    for item in items {
        let ts = item.created_at.format("%Y-%m-%d %H:%M:%S");
        let provider = all_meta
            .get(&item.provider)
            .filter(|m| !m.display_name.is_empty())
            .map(|m| m.display_name.as_str())
            .unwrap_or(item.provider.as_str());
        let _ = writeln!(
            out,
            "[{ts}] ({provider}) {:.1}s\n{}\n",
            item.duration_sec, item.text
        );
    }
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"history.txt\"",
            ),
        ],
        out,
    )
        .into_response()
}

async fn handle_get_status(State(st): State<RouterState>) -> impl IntoResponse {
    let status = st.ctx.state.current_status();
    let stats = *st.ctx.state.stats_rx().borrow();
    let cpm = if stats.audio_duration_ms > 0 {
        (stats.chars as f64) / (stats.audio_duration_ms as f64 / 60_000.0)
    } else {
        0.0
    };
    Json(json!({
        "state": status.state,
        "detail": status.detail,
        "stats": {
            "sessions": stats.sessions,
            "chars": stats.chars,
            "cpm": cpm,
        }
    }))
}

async fn handle_get_provider_types(State(st): State<RouterState>) -> impl IntoResponse {
    Json(st.ctx.asr_registry.all_meta())
}

async fn handle_list_audio_devices(State(st): State<RouterState>) -> impl IntoResponse {
    let factory = Arc::clone(&st.ctx.recorder_factory);
    let result = tokio::task::spawn_blocking(move || factory.list_devices()).await;
    match result {
        Ok(Ok(devices)) => Json(json!({ "devices": devices })),
        Ok(Err(err)) => {
            warn!(error = %err, "list audio devices failed");
            Json(json!({ "devices": [], "error": err.to_string() }))
        }
        Err(err) => {
            warn!(error = %err, "list audio devices task panicked");
            Json(json!({ "devices": [], "error": err.to_string() }))
        }
    }
}

#[derive(Deserialize)]
struct ValidateHotkeyQuery {
    #[serde(default)]
    s: String,
}

async fn handle_validate_hotkey(Query(q): Query<ValidateHotkeyQuery>) -> impl IntoResponse {
    let trimmed = q.s.trim();
    if trimmed.is_empty() {
        return Json(json!({ "ok": false, "reason": "empty hotkey" }));
    }
    let combo = match parse_hotkey(trimmed) {
        Ok(c) => c,
        Err(err) => return Json(json!({ "ok": false, "reason": err.to_string() })),
    };
    if let Err(err) = validate_voice_hotkey(combo) {
        return Json(json!({ "ok": false, "reason": err.to_string() }));
    }
    Json(json!({ "ok": true, "combo": combo.to_string() }))
}

#[cfg(test)]
mod tests {
    use ata_asr::BuiltinAsrRegistry;
    use ata_core::{AsrProviderConfig, AudioRecorder, Config};
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tempfile::tempdir;
    use tower::ServiceExt;

    use super::*;

    struct StubRecorderFactory;
    impl AudioRecorderFactory for StubRecorderFactory {
        fn start(&self, _device: Option<&str>, _gain: i32) -> std::io::Result<Box<dyn AudioRecorder>> {
            Err(std::io::Error::other("stub"))
        }
        fn list_devices(&self) -> std::io::Result<Vec<String>> {
            Ok(vec!["pw-default".to_string()])
        }
    }

    fn make_test_ctx(dir: &tempfile::TempDir, cfg: Config) -> WebUiContext {
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let history = Arc::new(HistoryStore::new(dir.path()));
        WebUiContext {
            state,
            history,
            asr_registry: Arc::new(BuiltinAsrRegistry::new()),
            recorder_factory: Arc::new(StubRecorderFactory),
            config_path: Some(dir.path().join("config.toml")),
            key_path: Some(dir.path().join("key")),
        }
    }

    #[tokio::test]
    async fn put_voice_config_preserves_existing_asr_providers() {
        let dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "p1".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-keep".to_string(),
            ..Default::default()
        });
        let ctx = make_test_ctx(&dir, cfg);
        let mut cfg_rx = ctx.state.config_rx();
        let app = build_webui_router(ctx.clone());

        let body = serde_json::json!({
            "enabled": true,
            "mode": "hold",
            "push_to_talk": "F8",
            "device": "",
            "gain": 2,
            "stop_delay_ms": 300,
            "language": "zh-CN",
            "auto_submit": false,
            "app_key": "",
            "access_key": "",
            "resource_id": "",
            "hotwords": ["Fedora"]
        });

        let resp = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/config/voice")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Broadcast updated config preserves asr_providers
        cfg_rx.changed().await.unwrap();
        let updated = cfg_rx.borrow().clone();
        assert_eq!(updated.voice.mode, "hold");
        assert_eq!(updated.voice.push_to_talk, "F8");
        assert_eq!(updated.asr_providers.len(), 1);
        assert_eq!(updated.asr_providers[0].api_key, "sk-keep");

        // On-disk config is encrypted and reloads cleanly
        let raw = ata_core::load_config_raw(ctx.config_path.as_deref()).unwrap();
        assert!(!ata_core::has_plaintext_secrets(&raw));
    }

    #[tokio::test]
    async fn delete_default_provider_promotes_first_remaining() {
        let dir = tempdir().unwrap();
        let ctx = make_test_ctx(&dir, Config::default());
        let app = build_webui_router(ctx.clone());

        for (name, ptype) in [("first", "openai-whisper"), ("second", "doubao")] {
            let payload = serde_json::json!({
                "name": name,
                "type": ptype,
                "api_key": "k"
            });
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/providers")
                        .header("content-type", "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
        }

        let resp = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/providers/first")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let cur = ctx.state.current_config();
        assert_eq!(cur.asr_providers.len(), 1);
        assert_eq!(cur.asr_providers[0].name, "second");
        assert!(cur.asr_providers[0].default);
    }

    #[tokio::test]
    async fn delete_history_invalid_date_returns_400_without_modifying_store() {
        let dir = tempdir().unwrap();
        let ctx = make_test_ctx(&dir, Config::default());
        ctx.history.add("保留记录".to_string(), "doubao".to_string(), 1.2, None);
        let app = build_webui_router(ctx.clone());

        let resp = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/history")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"from":"bad","to":"2026-01-01"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(ctx.history.list(0, 10).1, 1);
    }

    #[tokio::test]
    async fn validate_hotkey_and_provider_types_and_export_endpoints() {
        let dir = tempdir().unwrap();
        let ctx = make_test_ctx(&dir, Config::default());
        ctx.history.add("导出测试".to_string(), "doubao".to_string(), 1.0, None);
        let app = build_webui_router(ctx);

        // Hotkey validation: text key rejected, F9 accepted
        let r_bad = app
            .clone()
            .oneshot(Request::builder().uri("/api/hotkey/validate?s=A").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_bad.status(), StatusCode::OK);
        let v_bad: serde_json::Value =
            serde_json::from_slice(&to_bytes(r_bad.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v_bad["ok"], false);

        let r_ok = app
            .clone()
            .oneshot(Request::builder().uri("/api/hotkey/validate?s=F9").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let v_ok: serde_json::Value =
            serde_json::from_slice(&to_bytes(r_ok.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v_ok["ok"], true);
        assert_eq!(v_ok["combo"], "F9");

        // All 12 provider types
        let r_types = app
            .clone()
            .oneshot(Request::builder().uri("/api/provider-types").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let v_types: serde_json::Value =
            serde_json::from_slice(&to_bytes(r_types.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v_types.as_object().unwrap().len(), 12);

        // Export txt & json Content-Disposition headers
        for (fmt, fname) in [("txt", "history.txt"), ("json", "history.json")] {
            let r_exp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/history/export?format={fmt}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_exp.status(), StatusCode::OK);
            let cd = r_exp
                .headers()
                .get("content-disposition")
                .unwrap()
                .to_str()
                .unwrap();
            assert!(cd.contains("attachment") && cd.contains(fname), "got {cd}");
        }

        // Static SPA root serves index.html
        let r_idx = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_idx.status(), StatusCode::OK);
        let ct = r_idx
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.contains("text/html"), "got {ct}");
    }

    #[tokio::test]
    async fn index_html_excludes_macos_option_command_preset() {
        let dir = tempdir().unwrap();
        let ctx = make_test_ctx(&dir, Config::default());
        let app = build_webui_router(ctx);

        let resp = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8(
            to_bytes(resp.into_body(), 256 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(body.contains("Alt+Super"), "expected Linux Alt+Super preset");
        assert!(
            !body.contains("Option+Command"),
            "macOS Option+Command preset should be removed"
        );
        assert!(
            !body.contains("(macOS)"),
            "macOS label should be removed from index.html"
        );
    }

    #[tokio::test]
    async fn spawn_history_recorder_persists_without_webui_and_webui_does_not_duplicate() {
        let dir = tempdir().unwrap();
        let ctx = make_test_ctx(&dir, Config::default());
        let shutdown = CancellationToken::new();

        // 1. Recorder alone (WebUI disabled) persists non-empty transcriptions and skips blank ones.
        let rec_task = spawn_history_recorder(
            Arc::clone(&ctx.state),
            Arc::clone(&ctx.history),
            shutdown.clone(),
        );
        ctx.state.emit_transcription(ata_core::TranscriptionEvent {
            text: "   ".to_string(),
            provider: "doubao".to_string(),
            duration_secs: 0.5,
        });
        ctx.state.emit_transcription(ata_core::TranscriptionEvent {
            text: "离线历史记录".to_string(),
            provider: "doubao".to_string(),
            duration_secs: 1.5,
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while ctx.history.list(0, 10).1 < 1 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("history recorder did not record first event");
        assert_eq!(ctx.history.list(0, 10).1, 1);

        // Persisted to disk even without WebUI running.
        let reloaded = HistoryStore::new(dir.path());
        let (items, total) = reloaded.list(0, 10);
        assert_eq!(total, 1);
        assert_eq!(items[0].text, "离线历史记录");

        // 2. Starting WebUI alongside recorder must NOT duplicate entries.
        let web_task = spawn_webui_server(ctx.clone(), 0, shutdown.clone());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        ctx.state.emit_transcription(ata_core::TranscriptionEvent {
            text: "开启WebUI后的记录".to_string(),
            provider: "openai-whisper".to_string(),
            duration_secs: 2.0,
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while ctx.history.list(0, 10).1 < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("history recorder did not record second event");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert_eq!(
            ctx.history.list(0, 10).1,
            2,
            "spawn_webui_server must not duplicate transcription history"
        );

        shutdown.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let _ = rec_task.await;
            let _ = web_task.await;
        })
        .await
        .expect("tasks did not shut down cleanly");
    }
}
