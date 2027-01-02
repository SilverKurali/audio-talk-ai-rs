use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ata_core::{
    AsrClient, AsrCommon, AsrError, AsrResult, FieldDef, FieldType, ProviderCategory, ProviderMeta,
};
use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

use crate::util::{BackgroundTask, CompletionLatch, random_uuid_v4};
use crate::wav::{MAX_BATCH_PCM_BYTES, pcm16_to_wav, silent_test_wav, truncate_utf8};

pub const PROTOCOL_VERSION: &str = "1";

const MODE_WAV_FILE: &str = "wav_file";
const MODE_PCM_STREAM: &str = "pcm_stream";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MIN_TIMEOUT_MS: u64 = 3_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const TEST_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
const KILL_REAP_TIMEOUT: Duration = Duration::from_millis(500);
const STDERR_JOIN_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_STDERR_BYTES: usize = 512;
const STDOUT_READ_CHUNK: usize = 8192;
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandMode {
    WavFile,
    PcmStream,
}

impl CommandMode {
    fn from_str(raw: &str) -> Result<Self, AsrError> {
        match raw.trim() {
            "" | MODE_WAV_FILE => Ok(Self::WavFile),
            MODE_PCM_STREAM => Ok(Self::PcmStream),
            other => Err(AsrError::Config(format!(
                "custom-command: unsupported mode {other:?}, expected \"wav_file\" or \"pcm_stream\""
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::WavFile => MODE_WAV_FILE,
            Self::PcmStream => MODE_PCM_STREAM,
        }
    }
}

/// Tokenizes a command line using POSIX-style single/double quoting and backslash escapes
/// without invoking a shell (`sh -c`). Rejects empty commands, unclosed quotes, and trailing `\`.
pub fn split_command_line(input: &str) -> Result<Vec<String>, AsrError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_ascii_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(inner);
                }
                if !closed {
                    return Err(AsrError::Config(
                        "custom-command: unclosed single quote in command".to_string(),
                    ));
                }
            }
            '"' => {
                in_token = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => match chars.next() {
                            Some(esc @ ('"' | '\\' | '$' | '`' | '\n')) => {
                                if esc != '\n' {
                                    current.push(esc);
                                }
                            }
                            Some(other) => {
                                current.push('\\');
                                current.push(other);
                            }
                            None => {
                                return Err(AsrError::Config(
                                    "custom-command: unclosed double quote in command".to_string(),
                                ));
                            }
                        },
                        other => current.push(other),
                    }
                }
                if !closed {
                    return Err(AsrError::Config(
                        "custom-command: unclosed double quote in command".to_string(),
                    ));
                }
            }
            '\\' => {
                in_token = true;
                match chars.next() {
                    Some('\n') => {}
                    Some(esc) => current.push(esc),
                    None => {
                        return Err(AsrError::Config(
                            "custom-command: trailing backslash escape in command".to_string(),
                        ));
                    }
                }
            }
            other => {
                in_token = true;
                current.push(other);
            }
        }
    }

    if in_token {
        tokens.push(current);
    }
    if tokens.is_empty() || tokens[0].is_empty() {
        return Err(AsrError::Config(
            "custom-command: command is empty".to_string(),
        ));
    }
    Ok(tokens)
}

/// Parses newline-separated `KEY=VALUE` pairs for subprocess environment variables.
/// Ignores blank lines, `#` comments, lines missing `=`, and invalid/empty keys while
/// preserving `=` characters inside values (e.g. base64 tokens or query strings).
pub fn parse_extra_env(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        if key.is_empty()
            || key.chars().any(|c| c.is_whitespace() || c == '\0')
            || val.contains('\0')
        {
            continue;
        }
        out.push((key.to_string(), val.to_string()));
    }
    out
}

pub fn meta() -> ProviderMeta {
    ProviderMeta {
        display_name: "自定义命令（插件协议 v1）".to_string(),
        is_streaming: false,
        verification_badge: "本地子进程 · 协议 v1".to_string(),
        category: ProviderCategory::LocalAndCustom,
        console_url: String::new(),
        fields: vec![
            FieldDef {
                key: "command".to_string(),
                label: "命令（Command）".to_string(),
                help: "直接 exec 执行（不经过 sh -c），支持单双引号与 {wav} 占位符".to_string(),
                field_type: FieldType::Text,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "mode".to_string(),
                label: "模式（Mode）".to_string(),
                help: "wav_file：录完写临时 0600 WAV；pcm_stream：stdin 实时推送 PCM16LE"
                    .to_string(),
                field_type: FieldType::Select,
                default: MODE_WAV_FILE.to_string(),
                options: vec![MODE_WAV_FILE.to_string(), MODE_PCM_STREAM.to_string()],
                labels: vec![
                    "录完转写（wav_file）".to_string(),
                    "实时流式（pcm_stream）".to_string(),
                ],
                secret: false,
            },
            FieldDef {
                key: "api_key".to_string(),
                label: "API Key（可选）".to_string(),
                help: "仅通过环境变量 KOE_ASR_API_KEY 传入子进程，不会出现在命令行参数中"
                    .to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
            FieldDef {
                key: "timeout_ms".to_string(),
                label: "超时时间（毫秒）".to_string(),
                help: "默认 30000，允许范围 3000..=120000".to_string(),
                field_type: FieldType::Text,
                default: DEFAULT_TIMEOUT_MS.to_string(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: false,
            },
            FieldDef {
                key: "extra_env".to_string(),
                label: "附加环境变量（KEY=VALUE）".to_string(),
                help: "每行一条，支持 # 注释；配置文件落盘时加密存储".to_string(),
                field_type: FieldType::Secret,
                default: String::new(),
                options: Vec::new(),
                labels: Vec::new(),
                secret: true,
            },
        ],
    }
}

pub fn create(
    common: AsrCommon,
    cfg: BTreeMap<String, String>,
) -> Result<Arc<dyn AsrClient>, AsrError> {
    let resolved = ResolvedConfig::from_cfg(&cfg)?;
    let (results_tx, _) = broadcast::channel(64);
    let (eof_tx, _) = watch::channel(false);
    Ok(Arc::new(CustomCommandClient {
        common,
        cfg: resolved,
        pcm_buf: Mutex::new(Vec::new()),
        overflowed: AtomicBool::new(false),
        started: AtomicBool::new(false),
        stdin: AsyncMutex::new(None),
        active_child: Arc::new(AsyncMutex::new(None)),
        eof_tx,
        last_text: Arc::new(Mutex::new(String::new())),
        last_err: Arc::new(Mutex::new(None)),
        results_tx,
        latch: CompletionLatch::new(),
        cancel: CancellationToken::new(),
        bg_task: BackgroundTask::new(),
    }))
}

/// Runs a connectivity probe with `KOE_TEST_MODE=1` and 0.5s of 16 kHz mono silent audio.
/// Uses the configured mode (`wav_file` or `pcm_stream`) with timeout capped at 10 seconds.
pub async fn test_custom_command_connection(
    cfg: &BTreeMap<String, String>,
) -> Result<String, AsrError> {
    let resolved = ResolvedConfig::from_cfg(cfg)?;
    let probe_timeout = resolved.timeout.min(TEST_CONNECTION_TIMEOUT);
    let started = Instant::now();
    let active_child = Arc::new(AsyncMutex::new(None));
    let cancel = CancellationToken::new();
    let (results_tx, _) = broadcast::channel(16);
    let last_text = Arc::new(Mutex::new(String::new()));
    let common = AsrCommon::default();

    let res = match resolved.mode {
        CommandMode::WavFile => {
            let wav = silent_test_wav();
            run_wav_file_once(
                &resolved,
                &common,
                &wav,
                probe_timeout,
                true,
                &active_child,
                &cancel,
                &last_text,
                &results_tx,
            )
            .await
        }
        CommandMode::PcmStream => {
            let silence = vec![0u8; 16_000];
            run_pcm_stream_probe(
                &resolved,
                &common,
                &silence,
                probe_timeout,
                &active_child,
                &cancel,
                &last_text,
                &results_tx,
            )
            .await
        }
    };
    kill_and_reap(&active_child).await;
    res?;

    let latency_ms = started.elapsed().as_millis() as u64;
    Ok(format!(
        "连接成功 ({latency_ms} ms，模式：{}，命令：{})",
        resolved.mode.as_str(),
        resolved.argv[0]
    ))
}

#[derive(Clone)]
struct ResolvedConfig {
    argv: Vec<String>,
    mode: CommandMode,
    api_key: String,
    extra_env: Vec<(String, String)>,
    timeout: Duration,
    fallback_lang: String,
}

impl ResolvedConfig {
    fn from_cfg(cfg: &BTreeMap<String, String>) -> Result<Self, AsrError> {
        let raw_cmd = cfg.get("command").map(String::as_str).unwrap_or("");
        let argv = split_command_line(raw_cmd)?;
        let mode = CommandMode::from_str(cfg.get("mode").map(String::as_str).unwrap_or(""))?;
        if mode == CommandMode::PcmStream && argv[1..].iter().any(|a| a.contains("{wav}")) {
            return Err(AsrError::Config(
                "custom-command: {wav} placeholder is only supported in wav_file mode".to_string(),
            ));
        }
        let api_key = cfg
            .get("api_key")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let extra_env = cfg
            .get("extra_env")
            .map(|s| parse_extra_env(s))
            .unwrap_or_default();
        let timeout_ms = cfg
            .get("timeout_ms")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(|ms| ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS))
            .unwrap_or(DEFAULT_TIMEOUT_MS);
        let fallback_lang = cfg
            .get("lang")
            .or_else(|| cfg.get("language"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        Ok(Self {
            argv,
            mode,
            api_key,
            extra_env,
            timeout: Duration::from_millis(timeout_ms),
            fallback_lang,
        })
    }
}

struct PrivateTempWav {
    path: PathBuf,
}

impl PrivateTempWav {
    fn create(wav_bytes: &[u8]) -> Result<Self, AsrError> {
        let filename = format!(
            "koe-asr-{}-{}.wav",
            std::process::id(),
            random_uuid_v4()
        );
        let path = std::env::temp_dir().join(filename);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);

        let mut file = opts.open(&path).map_err(|e| {
            AsrError::Protocol(format!("custom-command: create temp WAV failed: {e}"))
        })?;
        // Guard immediately after creation so any write/flush error still unlinks the file.
        let guard = Self { path };
        file.write_all(wav_bytes).map_err(|e| {
            AsrError::Protocol(format!("custom-command: write temp WAV failed: {e}"))
        })?;
        file.flush().map_err(|e| {
            AsrError::Protocol(format!("custom-command: flush temp WAV failed: {e}"))
        })?;
        Ok(guard)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateTempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct LatchGuard(CompletionLatch);

impl Drop for LatchGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

fn build_command(
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    wav_path: Option<&Path>,
    test_mode: bool,
    pipe_stdin: bool,
) -> Command {
    let mut cmd = Command::new(&cfg.argv[0]);
    if let Some(path) = wav_path {
        let wav_str = path.to_string_lossy();
        for arg in &cfg.argv[1..] {
            if arg.contains("{wav}") {
                cmd.arg(arg.replace("{wav}", &wav_str));
            } else {
                cmd.arg(arg);
            }
        }
    } else {
        cmd.args(&cfg.argv[1..]);
    }

    // Apply user extra_env first so Koe's fixed protocol vars remain authoritative.
    for (k, v) in &cfg.extra_env {
        cmd.env(k, v);
    }

    let raw_lang = if !common.language.trim().is_empty() {
        common.language.trim()
    } else {
        cfg.fallback_lang.as_str()
    };
    let hotwords_json = serde_json::to_string(&common.hotwords).unwrap_or_else(|_| "[]".to_string());

    cmd.env("KOE_PROTOCOL_VERSION", PROTOCOL_VERSION)
        .env("KOE_AUDIO_FORMAT", "pcm_s16le")
        .env("KOE_SAMPLE_RATE", "16000")
        .env("KOE_CHANNELS", "1")
        .env("KOE_LANGUAGE", raw_lang)
        .env("KOE_HOTWORDS_JSON", hotwords_json)
        .env("KOE_CONTEXT_PROMPT", &common.context_prompt);

    if !cfg.api_key.is_empty() {
        cmd.env("KOE_ASR_API_KEY", &cfg.api_key);
    } else {
        cmd.env_remove("KOE_ASR_API_KEY");
    }

    if let Some(path) = wav_path {
        cmd.env("KOE_AUDIO_WAV", path);
    } else {
        cmd.env_remove("KOE_AUDIO_WAV");
    }

    if test_mode {
        cmd.env("KOE_TEST_MODE", "1");
    } else {
        cmd.env_remove("KOE_TEST_MODE");
    }

    cmd.stdin(if pipe_stdin {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    cmd
}

async fn kill_and_reap(active_child: &AsyncMutex<Option<Child>>) {
    if let Some(mut child) = active_child.lock().await.take() {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(KILL_REAP_TIMEOUT, child.wait()).await;
    }
}

fn spawn_stderr_reader(mut stderr: ChildStderr) -> JoinHandle<String> {
    tokio::spawn(async move {
        let mut captured = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if captured.len() < MAX_STDERR_BYTES {
                        let remain = MAX_STDERR_BYTES - captured.len();
                        let take = n.min(remain);
                        captured.extend_from_slice(&chunk[..take]);
                    }
                    // Continue draining remaining bytes so the child never blocks on stderr pipe.
                }
            }
        }
        format_stderr_utf8(&captured)
    })
}

fn format_stderr_utf8(bytes: &[u8]) -> String {
    let valid_end = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) => e.valid_up_to(),
    };
    let s = std::str::from_utf8(&bytes[..valid_end]).unwrap_or("");
    let flat = s.replace(['\r', '\n'], " ");
    flat.trim().to_string()
}

async fn join_stderr_bounded(handle: JoinHandle<String>) -> String {
    match tokio::time::timeout(STDERR_JOIN_TIMEOUT, handle).await {
        Ok(Ok(s)) => s,
        _ => String::new(),
    }
}

enum LineEvent {
    Empty,
    Partial(String),
    Final(String),
    Error(String),
    IgnoredJson,
    PlainText(String),
}

fn parse_protocol_line(line: &str) -> Result<LineEvent, AsrError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(LineEvent::Empty);
    }
    if !trimmed.starts_with('{') {
        return Ok(LineEvent::PlainText(trimmed.to_string()));
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|e| {
        AsrError::Protocol(format!(
            "custom-command: invalid NDJSON line ({e}): {}",
            truncate_utf8(trimmed, MAX_ERROR_SNIPPET_CHARS)
        ))
    })?;
    let Some(msg_type) = value.get("type").and_then(Value::as_str) else {
        return Err(AsrError::Protocol(format!(
            "custom-command: NDJSON line missing string \"type\": {}",
            truncate_utf8(trimmed, MAX_ERROR_SNIPPET_CHARS)
        )));
    };
    match msg_type {
        "partial" => {
            let text = extract_text_field(&value, "partial")?;
            Ok(LineEvent::Partial(text))
        }
        "final" => {
            let text = extract_text_field(&value, "final")?;
            Ok(LineEvent::Final(text))
        }
        "error" => {
            let msg = value
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| value.get("error").and_then(Value::as_str))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown plugin error".to_string());
            Ok(LineEvent::Error(truncate_utf8(&msg, MAX_ERROR_SNIPPET_CHARS)))
        }
        other => {
            debug!(event_type = other, "custom-command: ignoring unknown NDJSON event type");
            Ok(LineEvent::IgnoredJson)
        }
    }
}

fn extract_text_field(value: &Value, event_type: &str) -> Result<String, AsrError> {
    match value.get("text") {
        Some(Value::String(s)) => Ok(s.clone()),
        None => Ok(String::new()),
        Some(_) => Err(AsrError::Protocol(format!(
            "custom-command: NDJSON \"{event_type}\" field \"text\" must be a string"
        ))),
    }
}

struct StdoutOutcome {
    saw_json: bool,
    plain_lines: Vec<String>,
}

async fn read_stdout_capped(
    mut stdout: ChildStdout,
    allow_plain_fallback: bool,
    cancel: &CancellationToken,
    last_text: &Mutex<String>,
    results_tx: &broadcast::Sender<AsrResult>,
) -> Result<StdoutOutcome, AsrError> {
    let mut total_bytes: usize = 0;
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; STDOUT_READ_CHUNK];
    let mut saw_json = false;
    let mut plain_lines = Vec::new();

    let mut process_line = |raw_bytes: &[u8]| -> Result<(), AsrError> {
        let line = String::from_utf8_lossy(raw_bytes);
        match parse_protocol_line(&line)? {
            LineEvent::Empty => {}
            LineEvent::Partial(text) => {
                saw_json = true;
                if !cancel.is_cancelled() && !text.is_empty() {
                    *last_text.lock().unwrap() = text.clone();
                    let _ = results_tx.send(AsrResult {
                        text,
                        is_final: false,
                        error: None,
                    });
                }
            }
            LineEvent::Final(text) => {
                saw_json = true;
                if !cancel.is_cancelled() {
                    let trimmed = text.trim().to_string();
                    if !trimmed.is_empty() {
                        *last_text.lock().unwrap() = trimmed.clone();
                        let _ = results_tx.send(AsrResult {
                            text: trimmed,
                            is_final: true,
                            error: None,
                        });
                    }
                }
            }
            LineEvent::Error(msg) => {
                return Err(AsrError::Protocol(format!("custom-command: {msg}")));
            }
            LineEvent::IgnoredJson => {
                saw_json = true;
            }
            LineEvent::PlainText(text) => {
                if allow_plain_fallback {
                    plain_lines.push(text);
                } else {
                    debug!(
                        line = %truncate_utf8(&text, MAX_ERROR_SNIPPET_CHARS),
                        "custom-command: ignoring non-JSON stdout line in pcm_stream mode"
                    );
                }
            }
        }
        Ok(())
    };

    loop {
        let n = stdout.read(&mut chunk).await.map_err(|e| {
            AsrError::Protocol(format!("custom-command: read stdout failed: {e}"))
        })?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n);
        if total_bytes > MAX_STDOUT_BYTES {
            return Err(AsrError::Protocol(format!(
                "custom-command: stdout exceeded {MAX_STDOUT_BYTES} byte limit"
            )));
        }
        pending.extend_from_slice(&chunk[..n]);
        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
            let trimmed_bytes = line_bytes.strip_suffix(b"\n").unwrap_or(&line_bytes);
            let trimmed_bytes = trimmed_bytes
                .strip_suffix(b"\r")
                .unwrap_or(trimmed_bytes);
            process_line(trimmed_bytes)?;
        }
    }

    if !pending.is_empty() {
        let trimmed_bytes = pending.strip_suffix(b"\r").unwrap_or(&pending);
        process_line(trimmed_bytes)?;
    }

    Ok(StdoutOutcome {
        saw_json,
        plain_lines,
    })
}

fn format_exit_error(status: ExitStatus, stderr: &str) -> AsrError {
    let status_desc = match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "signal termination".to_string(),
    };
    if stderr.is_empty() {
        AsrError::Protocol(format!("custom-command exited with {status_desc}"))
    } else {
        AsrError::Protocol(format!(
            "custom-command exited with {status_desc}: {stderr}"
        ))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_wav_file_once(
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    wav_bytes: &[u8],
    timeout: Duration,
    test_mode: bool,
    active_child: &AsyncMutex<Option<Child>>,
    cancel: &CancellationToken,
    last_text: &Mutex<String>,
    results_tx: &broadcast::Sender<AsrResult>,
) -> Result<(), AsrError> {
    let temp_wav = PrivateTempWav::create(wav_bytes)?;
    let mut cmd = build_command(cfg, common, Some(temp_wav.path()), test_mode, false);
    let mut child = cmd.spawn().map_err(|e| {
        AsrError::Config(format!(
            "custom-command: failed to spawn {:?}: {e}",
            cfg.argv[0]
        ))
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stdout".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stderr".to_string()))?;
    *active_child.lock().await = Some(child);

    let stderr_handle = spawn_stderr_reader(stderr);

    let work = async {
        let outcome = read_stdout_capped(stdout, true, cancel, last_text, results_tx).await?;
        let status = match active_child.lock().await.take() {
            Some(mut c) => Some(c.wait().await.map_err(|e| {
                AsrError::Protocol(format!("custom-command: wait failed: {e}"))
            })?),
            None => None,
        };
        Ok::<_, AsrError>((outcome, status))
    };

    let res = tokio::time::timeout(timeout, work).await;
    match res {
        Ok(Ok((outcome, Some(status)))) => {
            let stderr_text = join_stderr_bounded(stderr_handle).await;
            if !status.success() {
                return Err(format_exit_error(status, &stderr_text));
            }
            if !outcome.saw_json && !cancel.is_cancelled() {
                let text = outcome.plain_lines.join("\n").trim().to_string();
                if !text.is_empty() {
                    *last_text.lock().unwrap() = text.clone();
                    let _ = results_tx.send(AsrResult {
                        text,
                        is_final: true,
                        error: None,
                    });
                }
            }
            Ok(())
        }
        Ok(Ok((_, None))) => {
            stderr_handle.abort();
            Err(AsrError::Closed)
        }
        Ok(Err(err)) => {
            kill_and_reap(active_child).await;
            stderr_handle.abort();
            Err(err)
        }
        Err(_) => {
            kill_and_reap(active_child).await;
            stderr_handle.abort();
            Err(AsrError::Timeout(format!(
                "custom-command timed out after {} ms",
                timeout.as_millis()
            )))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_pcm_stream_probe(
    cfg: &ResolvedConfig,
    common: &AsrCommon,
    silence_pcm: &[u8],
    timeout: Duration,
    active_child: &AsyncMutex<Option<Child>>,
    cancel: &CancellationToken,
    last_text: &Mutex<String>,
    results_tx: &broadcast::Sender<AsrResult>,
) -> Result<(), AsrError> {
    let mut cmd = build_command(cfg, common, None, true, true);
    let mut child = cmd.spawn().map_err(|e| {
        AsrError::Config(format!(
            "custom-command: failed to spawn {:?}: {e}",
            cfg.argv[0]
        ))
    })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stdin".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stdout".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stderr".to_string()))?;
    *active_child.lock().await = Some(child);

    let stderr_handle = spawn_stderr_reader(stderr);

    let work = async {
        // Ignore BrokenPipe if the plugin exits immediately after inspecting KOE_TEST_MODE=1.
        let _ = stdin.write_all(silence_pcm).await;
        drop(stdin);
        let _outcome = read_stdout_capped(stdout, false, cancel, last_text, results_tx).await?;
        let status = match active_child.lock().await.take() {
            Some(mut c) => Some(c.wait().await.map_err(|e| {
                AsrError::Protocol(format!("custom-command: wait failed: {e}"))
            })?),
            None => None,
        };
        Ok::<_, AsrError>(status)
    };

    match tokio::time::timeout(timeout, work).await {
        Ok(Ok(Some(status))) => {
            let stderr_text = join_stderr_bounded(stderr_handle).await;
            if status.success() {
                Ok(())
            } else {
                Err(format_exit_error(status, &stderr_text))
            }
        }
        Ok(Ok(None)) => {
            stderr_handle.abort();
            Err(AsrError::Closed)
        }
        Ok(Err(err)) => {
            kill_and_reap(active_child).await;
            stderr_handle.abort();
            Err(err)
        }
        Err(_) => {
            kill_and_reap(active_child).await;
            stderr_handle.abort();
            Err(AsrError::Timeout(format!(
                "custom-command timed out after {} ms",
                timeout.as_millis()
            )))
        }
    }
}

struct CustomCommandClient {
    common: AsrCommon,
    cfg: ResolvedConfig,
    pcm_buf: Mutex<Vec<u8>>,
    overflowed: AtomicBool,
    started: AtomicBool,
    stdin: AsyncMutex<Option<ChildStdin>>,
    active_child: Arc<AsyncMutex<Option<Child>>>,
    eof_tx: watch::Sender<bool>,
    last_text: Arc<Mutex<String>>,
    last_err: Arc<Mutex<Option<AsrError>>>,
    results_tx: broadcast::Sender<AsrResult>,
    latch: CompletionLatch,
    cancel: CancellationToken,
    bg_task: BackgroundTask,
}

impl CustomCommandClient {
    async fn connect_pcm_stream(&self) -> Result<(), AsrError> {
        let mut cmd = build_command(&self.cfg, &self.common, None, false, true);
        let mut child = cmd.spawn().map_err(|e| {
            AsrError::Config(format!(
                "custom-command: failed to spawn {:?}: {e}",
                self.cfg.argv[0]
            ))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stdin".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stdout".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AsrError::Protocol("custom-command: missing piped stderr".to_string()))?;

        *self.stdin.lock().await = Some(stdin);
        *self.active_child.lock().await = Some(child);

        let stderr_handle = spawn_stderr_reader(stderr);
        let active_child = self.active_child.clone();
        let mut eof_rx = self.eof_tx.subscribe();
        let post_eof_timeout = self.cfg.timeout;
        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch);
            let wait_post_eof_timeout = async {
                let _ = eof_rx.wait_for(|&done| done).await;
                tokio::time::sleep(post_eof_timeout).await;
            };

            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    kill_and_reap(&active_child).await;
                    stderr_handle.abort();
                    return;
                }
                _ = wait_post_eof_timeout => {
                    kill_and_reap(&active_child).await;
                    stderr_handle.abort();
                    let err = AsrError::Timeout(format!(
                        "custom-command timed out after {} ms waiting for stream final",
                        post_eof_timeout.as_millis()
                    ));
                    *last_err.lock().unwrap() = Some(err.clone());
                    let _ = results_tx.send(AsrResult {
                        text: String::new(),
                        is_final: true,
                        error: Some(err.to_string()),
                    });
                    return;
                }
                res = async {
                    read_stdout_capped(stdout, false, &cancel, &last_text, &results_tx).await?;
                    let status = match active_child.lock().await.take() {
                        Some(mut c) => Some(c.wait().await.map_err(|e| {
                            AsrError::Protocol(format!("custom-command: wait failed: {e}"))
                        })?),
                        None => None,
                    };
                    Ok::<_, AsrError>(status)
                } => res,
            };

            match outcome {
                Ok(Some(status)) => {
                    let stderr_text = join_stderr_bounded(stderr_handle).await;
                    if !status.success() && !cancel.is_cancelled() {
                        let err = format_exit_error(status, &stderr_text);
                        *last_err.lock().unwrap() = Some(err.clone());
                        let _ = results_tx.send(AsrResult {
                            text: String::new(),
                            is_final: true,
                            error: Some(err.to_string()),
                        });
                    }
                }
                Ok(None) => {
                    stderr_handle.abort();
                }
                Err(err) => {
                    kill_and_reap(&active_child).await;
                    stderr_handle.abort();
                    if !cancel.is_cancelled() {
                        *last_err.lock().unwrap() = Some(err.clone());
                        let _ = results_tx.send(AsrResult {
                            text: String::new(),
                            is_final: true,
                            error: Some(err.to_string()),
                        });
                    }
                }
            }
        });
        self.bg_task.set(handle);
        Ok(())
    }

    async fn send_wav_file_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        let overflow_err = {
            let mut buf = self.pcm_buf.lock().unwrap();
            if self.overflowed.load(Ordering::SeqCst)
                || buf.len().saturating_add(pcm.len()) > MAX_BATCH_PCM_BYTES
            {
                self.overflowed.store(true, Ordering::SeqCst);
                buf.clear();
                Some(AsrError::Protocol(format!(
                    "custom-command: audio payload exceeds max batch size ({MAX_BATCH_PCM_BYTES} bytes)"
                )))
            } else {
                buf.extend_from_slice(pcm);
                None
            }
        };

        if !is_last {
            return match overflow_err {
                Some(err) => Err(err),
                None => Ok(()),
            };
        }

        if self.started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let pcm_all = std::mem::take(&mut *self.pcm_buf.lock().unwrap());
        if let Some(err) = overflow_err {
            *self.last_err.lock().unwrap() = Some(err.clone());
            let _ = self.results_tx.send(AsrResult {
                text: String::new(),
                is_final: true,
                error: Some(err.to_string()),
            });
            self.latch.mark_done();
            return Err(err);
        }

        if pcm_all.is_empty() {
            self.latch.mark_done();
            return Ok(());
        }

        // Spawn subprocess execution so `send_audio(..., true)` returns promptly.
        let cfg = self.cfg.clone();
        let common = self.common.clone();
        let active_child = self.active_child.clone();
        let last_text = self.last_text.clone();
        let last_err = self.last_err.clone();
        let results_tx = self.results_tx.clone();
        let latch = self.latch.clone();
        let cancel = self.cancel.clone();

        let handle = tokio::spawn(async move {
            let _latch_guard = LatchGuard(latch);
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    kill_and_reap(&active_child).await;
                    debug!("custom-command wav_file execution canceled");
                    None
                }
                res = async {
                    let wav = {
                        let w = pcm16_to_wav(&pcm_all, 16_000, 1)?;
                        drop(pcm_all);
                        w
                    };
                    run_wav_file_once(
                        &cfg,
                        &common,
                        &wav,
                        cfg.timeout,
                        false,
                        &active_child,
                        &cancel,
                        &last_text,
                        &results_tx,
                    )
                    .await
                } => Some(res),
            };

            if let Some(Err(err)) = outcome
                && !cancel.is_cancelled()
            {
                *last_err.lock().unwrap() = Some(err.clone());
                let _ = results_tx.send(AsrResult {
                    text: String::new(),
                    is_final: true,
                    error: Some(err.to_string()),
                });
            }
        });
        self.bg_task.set(handle);
        Ok(())
    }

    async fn send_pcm_stream_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        let mut guard = self.stdin.lock().await;
        if !pcm.is_empty() {
            let Some(stdin) = guard.as_mut() else {
                return Err(AsrError::Closed);
            };
            stdin.write_all(pcm).await.map_err(|e| {
                AsrError::Protocol(format!("custom-command: write PCM to stdin failed: {e}"))
            })?;
            stdin.flush().await.map_err(|e| {
                AsrError::Protocol(format!("custom-command: flush PCM stdin failed: {e}"))
            })?;
        }
        if is_last {
            drop(guard.take());
            self.eof_tx.send_replace(true);
        }
        Ok(())
    }
}

#[async_trait]
impl AsrClient for CustomCommandClient {
    async fn connect(&self) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        info!(
            mode = self.cfg.mode.as_str(),
            program = %self.cfg.argv[0],
            "custom-command ASR client starting"
        );
        match self.cfg.mode {
            CommandMode::WavFile => Ok(()),
            CommandMode::PcmStream => self.connect_pcm_stream().await,
        }
    }

    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
        if self.cancel.is_cancelled() {
            return Err(AsrError::Closed);
        }
        match self.cfg.mode {
            CommandMode::WavFile => self.send_wav_file_audio(pcm, is_last).await,
            CommandMode::PcmStream => self.send_pcm_stream_audio(pcm, is_last).await,
        }
    }

    fn results(&self) -> broadcast::Receiver<AsrResult> {
        self.results_tx.subscribe()
    }

    async fn wait_final(&self) -> Result<(), AsrError> {
        self.latch.wait().await;
        if let Some(err) = self.last_err.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }

    fn last_text(&self) -> String {
        self.last_text.lock().unwrap().clone()
    }

    async fn close(&self) -> Result<(), AsrError> {
        self.cancel.cancel();
        drop(self.stdin.lock().await.take());
        self.bg_task.abort();
        kill_and_reap(&self.active_child).await;
        self.pcm_buf.lock().unwrap().clear();
        self.latch.mark_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use super::*;
    use crate::util::random_uuid_v4;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("koe-cc-test-{label}-{}", random_uuid_v4()));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn write_script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, body).expect("write script");
            let mut perms = fs::metadata(&path).expect("stat script").permissions();
            perms.set_mode(0o700);
            fs::set_permissions(&path, perms).expect("chmod script");
            path
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn split_command_line_handles_quoted_paths_spaces_and_rejects_unclosed_quote() {
        let tokens = split_command_line(r#""/home/my user/asr.py" --flag "a b" {wav}"#)
            .expect("valid double-quoted command");
        assert_eq!(
            tokens,
            vec!["/home/my user/asr.py", "--flag", "a b", "{wav}"]
        );

        let single = split_command_line("'/opt/my dir/asr.sh' --out 'x $HOME y' --file={wav}")
            .expect("valid single-quoted command");
        assert_eq!(
            single,
            vec!["/opt/my dir/asr.sh", "--out", "x $HOME y", "--file={wav}"]
        );

        let escaped = split_command_line(r#"python3 my\ script.py --msg "hi \"koe\" \\""#)
            .expect("valid escaped command");
        assert_eq!(
            escaped,
            vec!["python3", "my script.py", "--msg", r#"hi "koe" \"#]
        );

        // Shell metacharacters must stay literal tokens (no `sh -c`).
        let literal_semi = split_command_line("echo hello;id").expect("literal semicolon token");
        assert_eq!(literal_semi, vec!["echo", "hello;id"]);

        assert!(matches!(
            split_command_line(r#""/unclosed/path arg"#),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            split_command_line("'/unclosed/single"),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            split_command_line("   "),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            split_command_line(r#"python3 trailing\"#),
            Err(AsrError::Config(_))
        ));
    }

    #[test]
    fn parse_extra_env_skips_comments_blanks_and_invalid_lines() {
        let raw = r#"
            # leading comment
            
            FOO=bar
              BAZ = qux=123==  
            INVALID_LINE_WITHOUT_EQ
            =missing_key
            BAD KEY=nope
            EMPTY_VAL=
            # trailing comment
            ENDPOINT=https://example.com/v1?a=1&b=2
        "#;
        let parsed = parse_extra_env(raw);
        assert_eq!(
            parsed,
            vec![
                ("FOO".to_string(), "bar".to_string()),
                ("BAZ".to_string(), "qux=123==".to_string()),
                ("EMPTY_VAL".to_string(), "".to_string()),
                (
                    "ENDPOINT".to_string(),
                    "https://example.com/v1?a=1&b=2".to_string()
                ),
            ]
        );
    }

    #[tokio::test]
    async fn wav_file_mode_ndjson_and_plaintext_fallback_and_secret_env() {
        let tmp = TempDirGuard::new("wav");
        let report_path = tmp.path("report.json");
        let script = tmp.write_script(
            "my asr plugin.py",
            r#"#!/usr/bin/env python3
import json, os, stat, sys

wav_env = os.environ.get("KOE_AUDIO_WAV", "")
wav_arg = sys.argv[1] if len(sys.argv) > 1 else ""
mode = stat.S_IMODE(os.stat(wav_env).st_mode)
with open(wav_env, "rb") as f:
    header = f.read(12)
info = {
    "proto": os.environ.get("KOE_PROTOCOL_VERSION"),
    "fmt": os.environ.get("KOE_AUDIO_FORMAT"),
    "sr": os.environ.get("KOE_SAMPLE_RATE"),
    "ch": os.environ.get("KOE_CHANNELS"),
    "lang": os.environ.get("KOE_LANGUAGE"),
    "hotwords": json.loads(os.environ.get("KOE_HOTWORDS_JSON", "[]")),
    "ctx": os.environ.get("KOE_CONTEXT_PROMPT"),
    "api_key": os.environ.get("KOE_ASR_API_KEY"),
    "custom": os.environ.get("CUSTOM_TOKEN"),
    "test_mode": os.environ.get("KOE_TEST_MODE"),
    "wav_env": wav_env,
    "wav_arg": wav_arg,
    "wav_mode": oct(mode),
    "is_riff_wave": header[:4] == b"RIFF" and header[8:12] == b"WAVE",
    "argv": sys.argv[1:],
}
with open(os.environ["REPORT_PATH"], "w", encoding="utf-8") as out:
    json.dump(info, out)

out_style = os.environ.get("OUT_STYLE", "ndjson")
if out_style == "ndjson":
    print(json.dumps({"type": "partial", "text": "正在识别"}), flush=True)
    print(json.dumps({"type": "final", "text": "你好，世界"}), flush=True)
elif out_style == "plain":
    print("  纯文本回退结果  ", flush=True)
elif out_style == "test":
    print(json.dumps({"type": "final", "text": ""}), flush=True)
"#,
        );

        let quoted_script = format!("\"{}\"", script.display());
        let mut cfg = BTreeMap::new();
        cfg.insert("command".to_string(), format!("{quoted_script} {{wav}}"));
        cfg.insert("mode".to_string(), "wav_file".to_string());
        cfg.insert("api_key".to_string(), "secret-env-only-key".to_string());
        cfg.insert(
            "extra_env".to_string(),
            format!(
                "# comment\nCUSTOM_TOKEN=abc=def==\nREPORT_PATH={}\nOUT_STYLE=ndjson\n",
                report_path.display()
            ),
        );

        let common = AsrCommon {
            language: "zh-CN".to_string(),
            hotwords: vec!["Koe".to_string(), "Wayland".to_string()],
            context_prompt: "code editor".to_string(),
            ..Default::default()
        };

        let client = create(common, cfg.clone()).expect("create wav_file client");
        let mut rx = client.results();
        client.connect().await.expect("connect");

        let pcm = vec![0u8; 3200];
        client.send_audio(&pcm[..1600], false).await.expect("chunk 1");
        tokio::time::timeout(Duration::from_secs(1), client.send_audio(&pcm[1600..], true))
            .await
            .expect("send_audio(is_last=true) must not block")
            .expect("chunk 2");

        client.wait_final().await.expect("wait_final");
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert_eq!(events.len(), 2, "expected partial + final, got {events:?}");
        assert!(!events[0].is_final);
        assert_eq!(events[0].text, "正在识别");
        assert!(events[1].is_final);
        assert_eq!(events[1].text, "你好，世界");
        assert_eq!(client.last_text(), "你好，世界");

        let report: Value =
            serde_json::from_str(&fs::read_to_string(&report_path).expect("read report"))
                .expect("parse report");
        assert_eq!(report["proto"], "1");
        assert_eq!(report["fmt"], "pcm_s16le");
        assert_eq!(report["sr"], "16000");
        assert_eq!(report["ch"], "1");
        assert_eq!(report["lang"], "zh-CN");
        assert_eq!(report["hotwords"], serde_json::json!(["Koe", "Wayland"]));
        assert_eq!(report["ctx"], "code editor");
        assert_eq!(report["api_key"], "secret-env-only-key");
        assert_eq!(report["custom"], "abc=def==");
        assert!(report["test_mode"].is_null());
        assert_eq!(report["wav_mode"], "0o600");
        assert_eq!(report["is_riff_wave"], true);
        let wav_path = report["wav_env"].as_str().expect("wav_env string");
        assert_eq!(report["wav_arg"], wav_path);
        assert!(
            !report["argv"].to_string().contains("secret-env-only-key"),
            "api_key must never appear in argv"
        );
        assert!(
            !PathBuf::from(wav_path).exists(),
            "temp WAV file {wav_path} must be removed after completion"
        );
        client.close().await.expect("close");

        // Plain-text fallback when stdout has no JSON messages and exit code is 0.
        let mut plain_cfg = cfg.clone();
        plain_cfg.insert(
            "extra_env".to_string(),
            format!(
                "CUSTOM_TOKEN=plain\nREPORT_PATH={}\nOUT_STYLE=plain\n",
                report_path.display()
            ),
        );
        let plain_client = create(AsrCommon::default(), plain_cfg).expect("create plain client");
        plain_client.connect().await.expect("connect plain");
        plain_client
            .send_audio(&pcm, true)
            .await
            .expect("send plain");
        plain_client.wait_final().await.expect("wait plain");
        assert_eq!(plain_client.last_text(), "纯文本回退结果");
        plain_client.close().await.expect("close plain");

        // KOE_TEST_MODE=1 probe check.
        let mut test_cfg = cfg;
        test_cfg.insert(
            "extra_env".to_string(),
            format!(
                "CUSTOM_TOKEN=probe\nREPORT_PATH={}\nOUT_STYLE=test\n",
                report_path.display()
            ),
        );
        let summary = test_custom_command_connection(&test_cfg)
            .await
            .expect("test connection");
        assert!(summary.contains("连接成功"), "unexpected summary: {summary}");
        let probe_report: Value =
            serde_json::from_str(&fs::read_to_string(&report_path).expect("read probe report"))
                .expect("parse probe report");
        assert_eq!(probe_report["test_mode"], "1");
        let probe_wav = probe_report["wav_env"].as_str().expect("probe wav path");
        assert!(!PathBuf::from(probe_wav).exists());
    }

    #[tokio::test]
    async fn pcm_stream_mode_emits_live_partial_and_final_ndjson() {
        let tmp = TempDirGuard::new("stream");
        let script = tmp.write_script(
            "stream.py",
            r#"#!/usr/bin/env python3
import json, os, sys

assert os.environ.get("KOE_PROTOCOL_VERSION") == "1"
assert "KOE_AUDIO_WAV" not in os.environ

total = 0
partial_sent = False
while True:
    chunk = sys.stdin.buffer.read(640)
    if not chunk:
        break
    total += len(chunk)
    if not partial_sent and total >= 640:
        partial_sent = True
        print(json.dumps({"type": "partial", "text": "正在说"}), flush=True)

print(json.dumps({"type": "final", "text": f"共收到 {total} 字节"}), flush=True)
"#,
        );

        let mut cfg = BTreeMap::new();
        cfg.insert("command".to_string(), format!("\"{}\"", script.display()));
        cfg.insert("mode".to_string(), "pcm_stream".to_string());

        let client = create(AsrCommon::default(), cfg).expect("create pcm_stream client");
        let mut rx = client.results();
        client.connect().await.expect("connect");

        let chunk = vec![7u8; 640];
        client.send_audio(&chunk, false).await.expect("chunk 1");

        // Partial must arrive live BEFORE stdin is closed!
        let live_partial = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("live partial timed out")
            .expect("live partial recv");
        assert!(!live_partial.is_final);
        assert_eq!(live_partial.text, "正在说");

        client.send_audio(&chunk, true).await.expect("chunk 2 final");
        client.wait_final().await.expect("wait_final");

        let final_ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("final timed out")
            .expect("final recv");
        assert!(final_ev.is_final);
        assert_eq!(final_ev.text, "共收到 1280 字节");
        assert_eq!(client.last_text(), "共收到 1280 字节");

        client.close().await.expect("close");
    }

    #[tokio::test]
    async fn oversized_stdout_over_1mib_fails_cleanly_and_close_kills_hanging_child() {
        let tmp = TempDirGuard::new("limits");
        let flood_script = tmp.write_script(
            "flood.py",
            r#"#!/usr/bin/env python3
import sys
sys.stdout.write("A" * (1024 * 1024 + 4096))
sys.stdout.flush()
"#,
        );

        let mut flood_cfg = BTreeMap::new();
        flood_cfg.insert(
            "command".to_string(),
            format!("\"{}\"", flood_script.display()),
        );
        flood_cfg.insert("mode".to_string(), "wav_file".to_string());

        let flood_client = create(AsrCommon::default(), flood_cfg).expect("create flood client");
        flood_client.connect().await.expect("connect flood");
        flood_client
            .send_audio(&[0u8; 640], true)
            .await
            .expect("send flood");
        let err = flood_client
            .wait_final()
            .await
            .expect_err("oversized stdout must fail");
        assert!(
            matches!(err, AsrError::Protocol(_)),
            "expected AsrError::Protocol, got {err:?}"
        );
        flood_client.close().await.expect("close flood");

        // Hanging child killed promptly by close().
        let pid_file = tmp.path("sleep.pid");
        let hang_script = tmp.write_script(
            "hang.sh",
            &format!(
                "#!/usr/bin/env sh\necho $$ > \"{}\"\nexec sleep 30\n",
                pid_file.display()
            ),
        );

        let mut hang_cfg = BTreeMap::new();
        hang_cfg.insert(
            "command".to_string(),
            format!("\"{}\"", hang_script.display()),
        );
        hang_cfg.insert("mode".to_string(), "pcm_stream".to_string());

        let hang_client = create(AsrCommon::default(), hang_cfg).expect("create hang client");
        hang_client.connect().await.expect("connect hang");

        // Wait until child wrote its PID file.
        let pid: u32 = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(text) = fs::read_to_string(&pid_file)
                    && let Ok(p) = text.trim().parse::<u32>()
                {
                    return p;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("child PID file written");

        let started = Instant::now();
        tokio::time::timeout(Duration::from_secs(2), hang_client.close())
            .await
            .expect("close() must kill hanging child promptly")
            .expect("close ok");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "close() took too long: {:?}",
            started.elapsed()
        );

        // Verify process is actually gone (reaped, not running or zombie).
        let proc_dir = PathBuf::from(format!("/proc/{pid}"));
        let gone = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let stat_path = proc_dir.join("stat");
                match fs::read_to_string(&stat_path) {
                    Err(_) => return true,
                    Ok(stat) if stat.contains(") Z ") => return true,
                    Ok(_) => tokio::time::sleep(Duration::from_millis(15)).await,
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(gone, "hanging child pid {pid} is still alive after close()");
    }
}
