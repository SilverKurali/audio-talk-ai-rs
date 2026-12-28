mod install;
mod lock;
mod session;

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ata_asr::BuiltinAsrRegistry;
use ata_core::{
    AppState, Combo, HotkeyEvent, HotkeyRegistrar, VoiceCoordinator, default_config_path,
    find_config, key_file_path, load_config, migrate_plaintext_secrets, parse_hotkeys, state_dir,
    stats_file_path,
};
use ata_ui::{
    HistoryStore, TuiExitReason, WebUiContext, run_tui_with_shutdown, spawn_history_recorder,
    spawn_webui_server,
};
use ata_wayland::{
    EvdevHotkeyBackend, WaylandOutputDispatcher, WaylandRecorderFactory, run_doctor,
    spawn_overlay_task,
};
use clap::Parser;
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Debug, Parser)]
#[command(
    name = "audio-talk-ai",
    version,
    about = "Audio Talk AI — Fedora Linux Wayland voice input tool"
)]
struct Cli {
    /// Path to config.toml
    #[arg(long)]
    config: Option<PathBuf>,

    /// Run with terminal UI (default)
    #[arg(long, default_value_t = true)]
    tui: bool,

    /// Run without terminal UI (daemon mode)
    #[arg(long = "no-tui")]
    no_tui: bool,

    /// Run startup environment diagnostics and exit
    #[arg(long)]
    doctor: bool,

    /// Enable debug mode (in-TUI debug info / debug hotkeys in daemon mode)
    #[arg(long)]
    debug: bool,

    /// Enable verbose debug logging
    #[arg(long)]
    verbose: bool,

    /// Install audio-talk-ai to ~/.local/bin/audio-talk-ai
    #[arg(long)]
    install: bool,

    /// Start a new detachable TUI session
    #[arg(long = "d")]
    d_start: bool,

    /// Reattach to an existing detachable session
    #[arg(long = "di")]
    d_reattach: bool,

    /// List active detachable sessions
    #[arg(long)]
    list: bool,

    /// Detach and terminate a session by name or 1-based index
    #[arg(long, value_name = "NAME|INDEX")]
    detach: Option<String>,

    /// Internal: run TUI directly inside PTY session server
    #[arg(long = "tui-direct", hide = true)]
    tui_direct: bool,

    /// Internal: enable 'b' detach key in TUI
    #[arg(long = "detach-mode", hide = true)]
    detach_mode: bool,

    /// Internal: run as PTY session server bound to SOCK
    #[arg(long, value_name = "SOCK", hide = true)]
    server: Option<PathBuf>,
}

struct LogWriter {
    file: Arc<Mutex<Option<File>>>,
    also_stderr: bool,
}

struct LogWriterGuard {
    file: Arc<Mutex<Option<File>>>,
    also_stderr: bool,
}

impl Write for LogWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.also_stderr {
            let _ = io::stderr().write_all(buf);
        }
        if let Ok(mut guard) = self.file.lock()
            && let Some(f) = guard.as_mut()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.also_stderr {
            let _ = io::stderr().flush();
        }
        if let Ok(mut guard) = self.file.lock()
            && let Some(f) = guard.as_mut()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogWriter {
    type Writer = LogWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        LogWriterGuard {
            file: Arc::clone(&self.file),
            also_stderr: self.also_stderr,
        }
    }
}

fn init_tracing(use_tui: bool, verbose: bool) {
    let log_path = PathBuf::from("/tmp/audio-talk-ai.log");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let writer = LogWriter {
        file: Arc::new(Mutex::new(file)),
        also_stderr: !use_tui,
    };
    let level = if verbose { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(!use_tui)
        .try_init();
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    // Handle internal PTY server daemon first.
    if let Some(sock) = cli.server {
        return run_server_mode(&sock).await;
    }

    // Handle session management and install commands before single-instance lock.
    if cli.list {
        return run_list_sessions();
    }
    if let Some(target) = cli.detach {
        return run_detach_session(&target);
    }
    if cli.install {
        return match install::install_self() {
            Ok(_) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("install failed: {err}");
                ExitCode::FAILURE
            }
        };
    }
    if cli.d_start {
        return match run_di_start() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        };
    }
    if cli.d_reattach {
        return match session::pick_and_attach() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("attach error: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let use_tui = if cli.tui_direct {
        true
    } else if cli.no_tui {
        false
    } else {
        cli.tui
    };

    // Resolve config path and run safe plaintext secret migration before loading.
    let resolved_config_path = cli
        .config
        .clone()
        .or_else(find_config)
        .unwrap_or_else(default_config_path);

    if cli.doctor {
        let cfg = match load_config(cli.config.as_deref(), None) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("failed to load config: {err}");
                return ExitCode::FAILURE;
            }
        };
        let report = run_doctor(&cfg, cli.config.as_deref());
        print!("{}", report.format_report());
        return if report.healthy() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    // Acquire single-instance flock for TUI / daemon runtime.
    let lock_path = lock::default_lock_path();
    let _instance_lock = match lock::InstanceLock::try_acquire(&lock_path) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            eprintln!("audio-talk-ai is already running.");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            eprintln!(
                "failed to acquire lock {}: {err}",
                lock_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    init_tracing(use_tui, cli.verbose || cli.debug);

    if resolved_config_path.exists()
        && let Err(err) = migrate_plaintext_secrets(&resolved_config_path, &key_file_path())
    {
        error!(error = %err, "failed to encrypt config secrets (config left unchanged)");
    }

    let cfg = match load_config(cli.config.as_deref(), None) {
        Ok(c) => c,
        Err(err) => {
            error!(error = %err, "failed to load config");
            if use_tui {
                eprintln!("failed to load config: {err}");
            }
            return ExitCode::FAILURE;
        }
    };

    let report = run_doctor(&cfg, cli.config.as_deref());
    if !report.healthy() {
        eprint!("{}", report.format_report());
        return ExitCode::FAILURE;
    }

    // Core shared runtime state and backends.
    let st_dir = state_dir();
    let _ = fs::create_dir_all(&st_dir);
    let app_state = AppState::new(cfg.clone(), stats_file_path());
    let asr_registry = Arc::new(BuiltinAsrRegistry::new());
    let recorder_factory = Arc::new(WaylandRecorderFactory);
    let output_dispatcher = Arc::new(WaylandOutputDispatcher);
    let shutdown = CancellationToken::new();

    // Parent-directory config hot-reload watcher.
    let _config_watcher = spawn_config_watcher(
        resolved_config_path.clone(),
        Arc::clone(&app_state),
        shutdown.clone(),
    );

    // Evdev global hotkey backend.
    let (hotkey_handle, hotkey_rx, evdev_task) = EvdevHotkeyBackend::new().start(shutdown.clone());
    let hotkey_registrar: Arc<dyn HotkeyRegistrar> = Arc::new(hotkey_handle.clone());

    // Optional debug hotkeys logging in --no-tui --debug mode.
    let voice_hotkey_rx = if cli.debug && cfg.debug.enabled && !use_tui && !cfg.debug.hotkeys.is_empty() {
        wire_debug_hotkeys(&cfg.debug.hotkeys, &hotkey_handle, hotkey_rx, shutdown.clone()).await
    } else {
        hotkey_rx
    };

    // Voice pipeline coordinator.
    let voice_coordinator = VoiceCoordinator::new(
        Arc::clone(&app_state),
        asr_registry.clone(),
        recorder_factory.clone(),
        hotkey_registrar,
        output_dispatcher,
    );
    let voice_task = tokio::spawn(voice_coordinator.run(voice_hotkey_rx, shutdown.clone()));

    // Wayland wlr-layer-shell overlay (degrades cleanly on GNOME Mutter).
    let overlay_task = spawn_overlay_task(Arc::clone(&app_state), shutdown.clone());

    // History store & unconditional transcription recorder (regardless of WebUI enabled state).
    let history = Arc::new(HistoryStore::new(&st_dir));
    let history_task = spawn_history_recorder(
        Arc::clone(&app_state),
        Arc::clone(&history),
        shutdown.clone(),
    );

    // Embedded Axum WebUI server (optional).
    let webui_task = if cfg.web.enabled && cfg.web.port > 0 {
        let web_ctx = WebUiContext {
            state: Arc::clone(&app_state),
            history: Arc::clone(&history),
            asr_registry: asr_registry.clone(),
            recorder_factory: recorder_factory.clone(),
            config_path: Some(resolved_config_path.clone()),
            key_path: None,
        };
        Some(spawn_webui_server(web_ctx, cfg.web.port, shutdown.clone()))
    } else {
        None
    };

    let mut exit_code = ExitCode::SUCCESS;
    if use_tui {
        let sigterm_shutdown = shutdown.clone();
        let sigterm_task = tokio::spawn(async move {
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = sigterm_shutdown.cancelled() => {}
                    _ = sigterm.recv() => {
                        info!("SIGTERM received in TUI mode");
                        sigterm_shutdown.cancel();
                    }
                }
            }
        });
        let sock_env = std::env::var_os("AUDIO_TALK_SOCK")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        exit_code = run_tui_loop(
            sock_env,
            shutdown.clone(),
            |tui_shutdown| {
                run_tui_with_shutdown(
                    Arc::clone(&app_state),
                    asr_registry.clone(),
                    recorder_factory.clone(),
                    cli.debug,
                    cli.detach_mode,
                    Some(resolved_config_path.clone()),
                    tui_shutdown,
                )
            },
            wait_for_shutdown_signal,
        )
        .await;
        sigterm_task.abort();
    } else {
        info!("audio-talk-ai started (Fedora Wayland) — press hotkeys, Ctrl+C to quit");
        tokio::select! {
            _ = wait_for_shutdown_signal() => {
                info!("shutdown signal received");
            }
            res = evdev_task => {
                if let Ok(Err(err)) = res {
                    error!(error = %err, "evdev hotkey backend exited with error");
                    print_troubleshooting(&err);
                    exit_code = ExitCode::FAILURE;
                }
            }
        }
    }

    shutdown.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = voice_task.await;
        let _ = overlay_task.await;
        let _ = history_task.await;
        if let Some(t) = webui_task {
            let _ = t.await;
        }
    })
    .await;

    exit_code
}

async fn run_tui_loop<F, Fut, W, WFut>(
    sock_env: Option<PathBuf>,
    shutdown: CancellationToken,
    mut run_once: F,
    mut wait_bg_shutdown: W,
) -> ExitCode
where
    F: FnMut(CancellationToken) -> Fut,
    Fut: std::future::Future<Output = io::Result<TuiExitReason>>,
    W: FnMut() -> WFut,
    WFut: std::future::Future<Output = ()>,
{
    loop {
        match run_once(shutdown.clone()).await {
            Ok(TuiExitReason::Background) => {
                println!("已切换到后台模式，热键继续工作。Ctrl+C 退出。");
                tokio::select! {
                    _ = wait_bg_shutdown() => {}
                    _ = shutdown.cancelled() => {}
                }
                println!("\n正在退出...");
                return ExitCode::SUCCESS;
            }
            Ok(TuiExitReason::Detach) => {
                if let Some(sock) = sock_env.as_deref()
                    && !sock.as_os_str().is_empty()
                {
                    let _ = session::detach_session(sock);
                }
                if shutdown.is_cancelled() {
                    return ExitCode::SUCCESS;
                }
                continue;
            }
            Ok(TuiExitReason::Quit) => return ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("TUI error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }
}

async fn wire_debug_hotkeys(
    raw_hotkeys: &[String],
    registrar: &impl HotkeyRegistrar,
    mut raw_rx: mpsc::Receiver<HotkeyEvent>,
    shutdown: CancellationToken,
) -> mpsc::Receiver<HotkeyEvent> {
    let mut debug_combos: HashSet<Combo> = HashSet::new();
    match parse_hotkeys(raw_hotkeys) {
        Ok(combos) => {
            for combo in combos {
                if let Err(err) = registrar.register(combo).await {
                    warn!(combo = %combo, error = %err, "failed to register debug hotkey");
                } else {
                    info!(combo = %combo, "registered debug hotkey");
                    debug_combos.insert(combo);
                }
            }
        }
        Err(err) => warn!(error = %err, "failed to parse debug.hotkeys"),
    }

    let (fwd_tx, fwd_rx) = mpsc::channel(256);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                maybe_ev = raw_rx.recv() => {
                    let Some(ev) = maybe_ev else { break };
                    if debug_combos.contains(&ev.combo) {
                        info!(combo = %ev.combo, kind = ?ev.kind, "debug hotkey event");
                    }
                    if fwd_tx.send(ev).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    fwd_rx
}

fn is_config_mutation_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(_)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

fn spawn_config_watcher(
    config_path: PathBuf,
    state: Arc<AppState>,
    shutdown: CancellationToken,
) -> Option<RecommendedWatcher> {
    let watch_dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::create_dir_all(&watch_dir);

    let target_name = config_path.file_name().map(|n| n.to_os_string());
    let (tx, mut rx) = mpsc::channel::<()>(16);

    let mut watcher = match notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            if !is_config_mutation_event(&event.kind) {
                return;
            }
            let matches_target = target_name.as_ref().is_none_or(|name| {
                event
                    .paths
                    .iter()
                    .any(|p| p.file_name().is_some_and(|n| n == name))
            });
            if matches_target {
                let _ = tx.try_send(());
            }
        }
    }) {
        Ok(w) => w,
        Err(err) => {
            warn!(error = %err, "failed to initialize config watcher");
            return None;
        }
    };

    if let Err(err) = watcher.watch(&watch_dir, RecursiveMode::NonRecursive) {
        warn!(dir = %watch_dir.display(), error = %err, "failed to watch config directory");
        return None;
    }

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                Some(()) = rx.recv() => {
                    // Debounce rapid atomic write/rename events.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    while rx.try_recv().is_ok() {}
                    match load_config(Some(&config_path), None) {
                        Ok(new_cfg) => {
                            if new_cfg != state.current_config() {
                                info!(path = %config_path.display(), "config hot-reloaded");
                                state.publish_config(new_cfg);
                            }
                        }
                        Err(err) => {
                            warn!(path = %config_path.display(), error = %err, "failed to reload config");
                        }
                    }
                }
            }
        }
    });

    Some(watcher)
}

async fn wait_for_shutdown_signal() {
    let mut sigterm = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            if let Some(s) = sigterm.as_mut() {
                s.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

async fn run_server_mode(sock: &Path) -> ExitCode {
    let pid_file = session::pid_path(sock);
    let _ = fs::write(&pid_file, format!("{}", std::process::id()));

    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "audio-talk-ai".to_string());
    let args = vec![exe, "--tui-direct".to_string(), "--detach-mode".to_string()];

    let server_shutdown = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&server_shutdown);
    let signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        signal_flag.store(true, Ordering::SeqCst);
    });

    let sock_buf = sock.to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        session::run_server_with_shutdown(&sock_buf, &args, server_shutdown)
    })
    .await;
    signal_task.abort();
    session::remove_session_files(sock);
    match res {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(err)) => {
            eprintln!("session server error: {err}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("session server panicked: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_list_sessions() -> ExitCode {
    match session::all_sessions() {
        Ok(sessions) if sessions.is_empty() => {
            println!("no active sessions");
            ExitCode::SUCCESS
        }
        Ok(sessions) => {
            for (idx, s) in sessions.iter().enumerate() {
                let name = if s.meta.name.is_empty() {
                    s.sock
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .unwrap_or("session")
                } else {
                    s.meta.name.as_str()
                };
                println!("  [{}] {:<32}  {}", idx + 1, name, s.meta.pwd);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("list error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn detach_session_in(dir: &Path, target: &str) -> io::Result<()> {
    let target = target.trim();
    if target.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session target cannot be empty",
        ));
    }

    let sock = if let Ok(index) = target.parse::<usize>()
        && index >= 1
    {
        let sessions = session::list_sessions_in(dir)?;
        if let Some(found) = sessions.get(index - 1) {
            found.sock.clone()
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("session index {index} not found"),
            ));
        }
    } else {
        let normalized = target.strip_suffix(".sock").unwrap_or(target);
        if normalized.is_empty() || normalized.contains('/') || normalized.contains("..") {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("session not found: {target}"),
            ));
        }
        let direct = dir.join(format!("{normalized}.sock"));
        if direct.exists() || session::pid_path(&direct).exists() {
            direct
        } else {
            let sessions = session::list_sessions_in(dir)?;
            if let Some(found) = sessions.into_iter().find(|s| {
                let meta_norm = s.meta.name.strip_suffix(".sock").unwrap_or(&s.meta.name);
                s.meta.name == target || meta_norm == normalized
            }) {
                found.sock
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("session not found: {target}"),
                ));
            }
        }
    };

    if !sock.exists() && !session::pid_path(&sock).exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("session not found: {target}"),
        ));
    }

    let _ = session::detach_session(&sock);
    if let Ok(pid_str) = fs::read_to_string(session::pid_path(&sock))
        && let Ok(pid) = pid_str.trim().parse::<i32>()
    {
        session::terminate_pid(pid);
    }
    session::remove_session_files(&sock);
    Ok(())
}

fn run_detach_session(target: &str) -> ExitCode {
    let dir = match session::session_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("session dir error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match detach_session_in(&dir, target) {
        Ok(()) => {
            println!("detached");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("detach error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_di_start() -> io::Result<()> {
    let dir = session::session_dir()?;
    fs::create_dir_all(&dir)?;

    if let Ok(sessions) = session::all_sessions() {
        for s in &sessions {
            if let Ok(pid_str) = fs::read_to_string(session::pid_path(&s.sock))
                && let Ok(pid) = pid_str.trim().parse::<i32>()
                && session::process_alive(pid)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "会话已在运行中，使用 audio-talk-ai --di 恢复",
                ));
            }
            session::remove_session_files(&s.sock);
        }
    }

    let exe = std::env::current_exe()?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let sock = session::unique_socket_path(&dir, "audio-talk-ai");
    let mut meta = session::SessionMeta {
        name: sock
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("audio-talk-ai")
            .to_string(),
        command: vec![
            exe.display().to_string(),
            "--tui-direct".to_string(),
            "--detach-mode".to_string(),
        ],
        ..Default::default()
    };
    session::write_meta(&sock, &mut meta)?;

    let mut cmd = Command::new(&exe);
    cmd.arg("--server")
        .arg(&sock)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid()` is async-signal-safe and detaches the daemon from the calling terminal.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let _child = cmd.spawn()?;

    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if session::is_socket(&sock) {
            break;
        }
    }
    if !session::is_socket(&sock) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "session server did not start",
        ));
    }

    println!("  detach: Ctrl+] or b");
    println!("  reattach: audio-talk-ai --di");
    session::attach(&sock, session::DEFAULT_INTERCEPT_B_DETACH)
}

fn print_troubleshooting(err: &str) {
    eprintln!("Error: {err}\n");
    eprintln!("Troubleshooting (Fedora Linux Wayland / GNOME):");
    eprintln!("  1. Ensure your user is in the 'input' group: sudo usermod -aG input $USER (then re-login)");
    eprintln!("  2. Verify PipeWire & clipboard tools: sudo dnf install pipewire-utils wl-clipboard");
    eprintln!("  3. For GNOME auto-submit, grant /dev/uinput access via udev rule (run `audio-talk-ai --doctor`)");
}

#[cfg(test)]
mod tests {
    use ata_core::{Config, save_config};
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn config_watcher_ignores_read_only_open_and_reloads_on_write() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let mut disk_cfg = Config::default();
        disk_cfg.voice.push_to_talk = "F9".to_string();
        save_config(&disk_cfg, Some(&cfg_path), None).unwrap();

        // Start AppState with a DIFFERENT hotkey (F8) than disk (F9).
        let mut initial_cfg = Config::default();
        initial_cfg.voice.push_to_talk = "F8".to_string();
        let state = AppState::new(initial_cfg, dir.path().join("stats.json"));
        let mut cfg_rx = state.config_rx();
        let shutdown = CancellationToken::new();

        let _watcher = spawn_config_watcher(cfg_path.clone(), Arc::clone(&state), shutdown.clone())
            .expect("config watcher should initialize");

        // Give inotify a moment to arm, then perform a read-only open/read (emits IN_OPEN).
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = fs::read(&cfg_path).unwrap();

        // Wait well past the 150ms debounce: a read-only open must NOT trigger a reload.
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            state.current_config().voice.push_to_talk,
            "F8",
            "read-only open of config.toml must not trigger config hot-reload"
        );

        // Actual mutation of config.toml MUST trigger hot-reload.
        let mut updated_cfg = Config::default();
        updated_cfg.voice.push_to_talk = "F10".to_string();
        save_config(&updated_cfg, Some(&cfg_path), None).unwrap();

        tokio::time::timeout(Duration::from_secs(2), cfg_rx.changed())
            .await
            .expect("timed out waiting for config hot-reload on write")
            .unwrap();
        assert_eq!(state.current_config().voice.push_to_talk, "F10");

        shutdown.cancel();
    }

    #[test]
    fn config_mutation_event_filter_rejects_reads_and_accepts_writes() {
        use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, ModifyKind, RemoveKind};

        assert!(!is_config_mutation_event(&EventKind::Access(
            AccessKind::Open(AccessMode::Any)
        )));
        assert!(!is_config_mutation_event(&EventKind::Access(
            AccessKind::Close(AccessMode::Read)
        )));
        assert!(!is_config_mutation_event(&EventKind::Remove(
            RemoveKind::File
        )));

        assert!(is_config_mutation_event(&EventKind::Create(
            CreateKind::File
        )));
        assert!(is_config_mutation_event(&EventKind::Modify(
            ModifyKind::Data(DataChange::Content)
        )));
        assert!(is_config_mutation_event(&EventKind::Access(
            AccessKind::Close(AccessMode::Write)
        )));
    }

    #[test]
    fn detach_session_in_normalizes_sock_suffix_handles_index_and_errors_on_missing() {
        use std::os::unix::net::UnixListener;

        let dir = tempdir().unwrap();

        // 1. Session targeted by full filename WITH `.sock` suffix (as printed by --list)
        let sock1 = dir.path().join("audio-talk-ai-111-222.sock");
        let listener1 = UnixListener::bind(&sock1).unwrap();
        listener1.set_nonblocking(false).unwrap();
        let mut meta1 = session::SessionMeta {
            name: "audio-talk-ai-111-222.sock".to_string(),
            ..Default::default()
        };
        session::write_meta(&sock1, &mut meta1).unwrap();
        let recv_thread = std::thread::spawn(move || {
            let (mut stream, _) = listener1.accept().unwrap();
            session::read_frame(&mut stream).unwrap()
        });

        detach_session_in(dir.path(), "audio-talk-ai-111-222.sock").unwrap();
        let (typ, payload) = recv_thread.join().unwrap();
        assert_eq!(typ, session::FRAME_DETACH_ALL);
        assert!(payload.is_empty());
        assert!(!sock1.exists());
        assert!(!session::meta_path(&sock1).exists());

        // 2. Session targeted by stem WITHOUT `.sock` suffix
        let sock2 = dir.path().join("audio-talk-ai-333-444.sock");
        let _listener2 = UnixListener::bind(&sock2).unwrap();
        detach_session_in(dir.path(), "audio-talk-ai-333-444").unwrap();
        assert!(!sock2.exists());

        // 3. Session targeted by 1-based index
        let sock3 = dir.path().join("audio-talk-ai-555-666.sock");
        let _listener3 = UnixListener::bind(&sock3).unwrap();
        detach_session_in(dir.path(), "1").unwrap();
        assert!(!sock3.exists());

        // 4. Non-existent name and out-of-range index return NotFound error
        let err_name = detach_session_in(dir.path(), "no-such-session.sock").unwrap_err();
        assert_eq!(err_name.kind(), io::ErrorKind::NotFound);
        let err_idx = detach_session_in(dir.path(), "99").unwrap_err();
        assert_eq!(err_idx.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn run_tui_loop_detaches_without_stopping_daemon_and_reopens_until_quit() {
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempdir().unwrap();
        let sock = dir.path().join("tui-detach.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let recv_thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            session::read_frame(&mut stream).unwrap()
        });

        let shutdown = CancellationToken::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);

        let code = run_tui_loop(
            Some(sock.clone()),
            shutdown.clone(),
            move |token| {
                let n = calls_c.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert!(
                        !token.is_cancelled(),
                        "shutdown token must stay active across Detach"
                    );
                    if n == 0 {
                        Ok(TuiExitReason::Detach)
                    } else {
                        Ok(TuiExitReason::Quit)
                    }
                }
            },
            || async {},
        )
        .await;

        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "TUI must re-open inside PTY after Detach until Quit"
        );
        assert!(!shutdown.is_cancelled());
        let (typ, _) = recv_thread.join().unwrap();
        assert_eq!(typ, session::FRAME_DETACH_ALL);
    }

    #[tokio::test]
    async fn run_tui_loop_background_waits_for_signal_and_err_returns_failure() {
        let shutdown = CancellationToken::new();
        let waited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waited_c = Arc::clone(&waited);
        let code = run_tui_loop(
            None,
            shutdown.clone(),
            |_| async { Ok(TuiExitReason::Background) },
            move || {
                let w = Arc::clone(&waited_c);
                async move {
                    w.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            },
        )
        .await;
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(waited.load(std::sync::atomic::Ordering::SeqCst));

        let err_code = run_tui_loop(
            None,
            shutdown,
            |_| async { Err(io::Error::other("tty failure")) },
            || async {},
        )
        .await;
        assert_eq!(err_code, ExitCode::FAILURE);
    }
}
