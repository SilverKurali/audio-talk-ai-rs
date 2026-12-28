mod install;
mod lock;
mod session;

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ata_asr::BuiltinAsrRegistry;
use ata_core::{
    AppState, Combo, HotkeyEvent, HotkeyRegistrar, VoiceCoordinator, default_config_path,
    find_config, key_file_path, load_config, migrate_plaintext_secrets, parse_hotkeys, state_dir,
    stats_file_path,
};
use ata_ui::{HistoryStore, TuiExitReason, WebUiContext, run_tui, spawn_webui_server};
use ata_wayland::{
    EvdevHotkeyBackend, WaylandOutputDispatcher, WaylandRecorderFactory, run_doctor,
    spawn_overlay_task,
};
use clap::Parser;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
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
        return run_server_mode(&sock);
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

    // History store & embedded Axum WebUI server.
    let history = Arc::new(HistoryStore::new(&st_dir));
    let webui_task = if cfg.web.enabled && cfg.web.port > 0 {
        let web_ctx = WebUiContext {
            state: Arc::clone(&app_state),
            history,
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
        match run_tui(
            Arc::clone(&app_state),
            asr_registry,
            recorder_factory,
            cli.debug,
            cli.detach_mode,
            Some(resolved_config_path),
        )
        .await
        {
            Ok(TuiExitReason::Background) => {
                println!("已切换到后台模式，热键继续工作。Ctrl+C 退出。");
                wait_for_shutdown_signal().await;
                println!("\n正在退出...");
            }
            Ok(TuiExitReason::Detach) | Ok(TuiExitReason::Quit) => {}
            Err(err) => {
                eprintln!("TUI error: {err}");
                exit_code = ExitCode::FAILURE;
            }
        }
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
        if let Some(t) = webui_task {
            let _ = t.await;
        }
    })
    .await;

    exit_code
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

fn run_server_mode(sock: &Path) -> ExitCode {
    let pid_file = session::pid_path(sock);
    let _ = fs::write(&pid_file, format!("{}", std::process::id()));

    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "audio-talk-ai".to_string());
    let args = vec![exe, "--tui-direct".to_string(), "--detach-mode".to_string()];

    let res = session::run_server(sock, &args);
    session::remove_session_files(sock);
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("session server error: {err}");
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
                        .file_name()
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

fn run_detach_session(target: &str) -> ExitCode {
    let dir = match session::session_dir() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("session dir error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut sock_name = target.to_string();
    if let Ok(index) = target.parse::<usize>()
        && index >= 1
        && let Ok(sessions) = session::all_sessions()
        && let Some(found) = sessions.get(index - 1)
        && let Some(stem) = found.sock.file_stem().and_then(|s| s.to_str())
    {
        sock_name = stem.to_string();
    }

    let sock = dir.join(format!("{sock_name}.sock"));
    let _ = session::detach_session(&sock);
    if let Ok(pid_str) = fs::read_to_string(session::pid_path(&sock))
        && let Ok(pid) = pid_str.trim().parse::<i32>()
    {
        session::terminate_pid(pid);
    }
    session::remove_session_files(&sock);
    println!("detached");
    ExitCode::SUCCESS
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
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio-talk-ai.sock")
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
    session::attach(&sock, true)
}

fn print_troubleshooting(err: &str) {
    eprintln!("Error: {err}\n");
    eprintln!("Troubleshooting (Fedora Linux Wayland / GNOME):");
    eprintln!("  1. Ensure your user is in the 'input' group: sudo usermod -aG input $USER (then re-login)");
    eprintln!("  2. Verify PipeWire & clipboard tools: sudo dnf install pipewire-utils wl-clipboard");
    eprintln!("  3. For GNOME auto-submit, grant /dev/uinput access via udev rule (run `audio-talk-ai --doctor`)");
}
