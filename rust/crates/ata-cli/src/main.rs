mod supervisor;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ata_app::{
    AppLaunchHooks, BackendCommand, ClipboardStore, ClipboardSuppressor, run_gtk_app,
};
use ata_asr::BuiltinAsrRegistry;
use ata_core::{
    AppState, HistoryStore, default_config_path, find_config, key_file_path, load_config,
    migrate_plaintext_secrets, state_dir, stats_file_path,
};
use ata_wayland::{WaylandOutputDispatcher, WaylandRecorderFactory, run_doctor};
use clap::Parser;
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

use crate::supervisor::{BackendSupervisor, DoctorFn, make_real_starter, spawn_supervisor_loop};

#[derive(Debug, Parser)]
#[command(
    name = "koe",
    version,
    about = "Koe — Fedora Linux 44–45 GNOME Wayland voice input desktop app (Doubao Streaming ASR)"
)]
struct Cli {
    /// Start silently in the background without showing the main window
    #[arg(long)]
    background: bool,

    /// Run Fedora 44–45 Wayland GNOME environment diagnostics and exit
    #[arg(long)]
    doctor: bool,

    /// Path to config.toml
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Enable verbose debug logging to /tmp/koe.log
    #[arg(long)]
    verbose: bool,
}

struct FileLogWriter {
    file: Arc<Mutex<Option<File>>>,
}

struct FileLogWriterGuard {
    file: Arc<Mutex<Option<File>>>,
}

impl Write for FileLogWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Ok(mut guard) = self.file.lock()
            && let Some(f) = guard.as_mut()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Ok(mut guard) = self.file.lock()
            && let Some(f) = guard.as_mut()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for FileLogWriter {
    type Writer = FileLogWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        FileLogWriterGuard {
            file: Arc::clone(&self.file),
        }
    }
}

fn init_file_tracing(verbose: bool) {
    let log_path = PathBuf::from("/tmp/koe.log");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let writer = FileLogWriter {
        file: Arc::new(Mutex::new(file)),
    };
    let level = if verbose { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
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

fn spawn_history_subscriber(
    state: Arc<AppState>,
    history: Arc<HistoryStore>,
    history_changed_tx: watch::Sender<u64>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut rx = state.transcription_rx();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(evt) => {
                        if evt.text.trim().is_empty() {
                            continue;
                        }
                        let store = Arc::clone(&history);
                        let text = evt.text;
                        let provider = evt.provider;
                        let duration = evt.duration_secs;
                        let _ = tokio::task::spawn_blocking(move || {
                            store.add(text, provider, duration, None);
                        })
                        .await;
                        history_changed_tx.send_modify(|seq| {
                            *seq = seq.saturating_add(1);
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(skipped, "history subscriber lagged");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

struct PrimaryResources {
    runtime: tokio::runtime::Runtime,
    shutdown: CancellationToken,
    config_watcher: Option<RecommendedWatcher>,
    supervisor_task: JoinHandle<()>,
    history_task: JoinHandle<()>,
    signal_task: JoinHandle<()>,
}

impl PrimaryResources {
    fn teardown(self) {
        self.shutdown.cancel();
        self.runtime.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(4), async {
                let _ = self.supervisor_task.await;
                let _ = self.history_task.await;
                self.signal_task.abort();
            })
            .await;
        });
        drop(self.config_watcher);
        self.runtime.shutdown_timeout(Duration::from_secs(2));
    }
}

fn initialize_primary_backend(
    resolved_config_path: PathBuf,
    verbose: bool,
) -> Result<(AppLaunchHooks, PrimaryResources), String> {
    init_file_tracing(verbose);

    if resolved_config_path.exists()
        && let Err(err) = migrate_plaintext_secrets(&resolved_config_path, &key_file_path())
    {
        error!(error = %err, "failed to encrypt config secrets (config left unchanged)");
    }

    let cfg = load_config(Some(&resolved_config_path), None).map_err(|err| {
        error!(error = %err, "failed to load config");
        format!("failed to load config: {err}")
    })?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            error!(error = %err, "failed to initialize Tokio runtime");
            format!("failed to initialize Tokio runtime: {err}")
        })?;

    let st_dir = state_dir();
    let _ = fs::create_dir_all(&st_dir);
    let app_state = AppState::new(cfg.clone(), stats_file_path());
    let history = Arc::new(HistoryStore::new(&st_dir));
    app_state.seed_recent_transcriptions(
        history
            .export_all()
            .into_iter()
            .take(20)
            .map(|entry| entry.text),
    );
    let clipboard_dir = st_dir.join("clipboard");
    let clipboard_store = Arc::new(
        ClipboardStore::open(&clipboard_dir, cfg.clipboard.clamped_max_items()).map_err(|err| {
            error!(path = %clipboard_dir.display(), error = %err, "failed to open clipboard store");
            format!("failed to open clipboard store: {err}")
        })?,
    );
    let clipboard_suppressor = Arc::new(ClipboardSuppressor::new());
    let asr_registry = Arc::new(BuiltinAsrRegistry::new());
    let recorder_factory = Arc::new(WaylandRecorderFactory);
    let output_dispatcher = Arc::new(
        WaylandOutputDispatcher::with_clipboard_suppressor(Arc::clone(&clipboard_suppressor))
            .with_history(clipboard_store.clone()),
    );
    let shutdown = CancellationToken::new();

    // Run doctor once with the exact resolved config path; reused as supervisor initial report.
    let initial_report = run_doctor(&cfg, Some(&resolved_config_path));
    let (doctor_tx, doctor_rx) = watch::channel(initial_report.clone());
    let (history_changed_tx, history_changed_rx) = watch::channel(0u64);
    let (backend_cmd_tx, backend_cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
    let (exit_tx, exit_rx) = mpsc::unbounded_channel::<String>();

    let doctor_cfg_path = resolved_config_path.clone();
    let doctor_fn: DoctorFn = Arc::new(move |c| run_doctor(c, Some(&doctor_cfg_path)));

    let starter_fn = make_real_starter(
        Arc::clone(&app_state),
        asr_registry,
        recorder_factory.clone(),
        output_dispatcher,
        exit_tx,
    );
    let supervisor = BackendSupervisor::new(doctor_fn, starter_fn, doctor_tx);

    let (config_watcher, supervisor_task, history_task, signal_task) = {
        let _guard = rt.enter();

        let signal_shutdown = shutdown.clone();
        let signal_task = tokio::spawn(async move {
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = signal_shutdown.cancelled() => {}
                _ = tokio::signal::ctrl_c() => {
                    info!("SIGINT received; shutting down Koe");
                    signal_shutdown.cancel();
                }
                _ = async {
                    if let Some(s) = sigterm.as_mut() {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    info!("SIGTERM received; shutting down Koe");
                    signal_shutdown.cancel();
                }
            }
        });

        let config_watcher = spawn_config_watcher(
            resolved_config_path.clone(),
            Arc::clone(&app_state),
            shutdown.clone(),
        );
        let history_task = spawn_history_subscriber(
            Arc::clone(&app_state),
            Arc::clone(&history),
            history_changed_tx,
            shutdown.clone(),
        );
        let supervisor_task = spawn_supervisor_loop(
            supervisor,
            initial_report,
            Arc::clone(&app_state),
            backend_cmd_rx,
            exit_rx,
            shutdown.clone(),
        );

        (config_watcher, supervisor_task, history_task, signal_task)
    };

    let hooks = AppLaunchHooks {
        state: app_state,
        history,
        clipboard_store,
        clipboard_suppressor,
        recorder_factory,
        doctor_rx,
        history_changed_rx,
        config_path: resolved_config_path,
        key_path: None,
        backend_cmd_tx,
        shutdown: shutdown.clone(),
        tokio_handle: rt.handle().clone(),
    };

    let resources = PrimaryResources {
        runtime: rt,
        shutdown,
        config_watcher,
        supervisor_task,
        history_task,
        signal_task,
    };

    Ok((hooks, resources))
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let resolved_config_path = cli
        .config
        .clone()
        .or_else(find_config)
        .unwrap_or_else(default_config_path);

    // --doctor runs headless before any GTK/Libadwaita initialization.
    if cli.doctor {
        let cfg = match load_config(Some(&resolved_config_path), None) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("failed to load config: {err}");
                return ExitCode::FAILURE;
            }
        };
        let report = run_doctor(&cfg, Some(&resolved_config_path));
        print!("{}", report.format_report());
        return if report.healthy() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    // Defer all backend/runtime/migration initialization until GTK4 confirms this
    // process is the primary `org.silverkurali.Koe` instance.
    let resources_slot: Arc<Mutex<Option<PrimaryResources>>> = Arc::new(Mutex::new(None));
    let resources_for_init = Arc::clone(&resources_slot);
    let verbose = cli.verbose;

    let exit_status = run_gtk_app(
        move || {
            let (hooks, resources) = initialize_primary_backend(resolved_config_path, verbose)?;
            *resources_for_init.lock().unwrap_or_else(|e| e.into_inner()) = Some(resources);
            Ok(hooks)
        },
        cli.background,
    );

    if let Some(resources) = resources_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        resources.teardown();
    }

    ExitCode::from(exit_status.clamp(0, 255) as u8)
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

        let mut initial_cfg = Config::default();
        initial_cfg.voice.push_to_talk = "F8".to_string();
        let state = AppState::new(initial_cfg, dir.path().join("stats.json"));
        let mut cfg_rx = state.config_rx();
        let shutdown = CancellationToken::new();

        let _watcher = spawn_config_watcher(cfg_path.clone(), Arc::clone(&state), shutdown.clone())
            .expect("config watcher should initialize");

        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = fs::read(&cfg_path).unwrap();

        tokio::time::sleep(Duration::from_millis(350)).await;
        assert_eq!(
            state.current_config().voice.push_to_talk,
            "F8",
            "read-only open of config.toml must not trigger config hot-reload"
        );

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
    fn cli_accepts_only_lean_desktop_flags() {
        let parsed = Cli::try_parse_from([
            "koe",
            "--background",
            "--doctor",
            "--config",
            "/tmp/koe.toml",
            "--verbose",
        ])
        .unwrap();
        assert!(parsed.background);
        assert!(parsed.doctor);
        assert_eq!(parsed.config, Some(PathBuf::from("/tmp/koe.toml")));
        assert!(parsed.verbose);

        for legacy in ["--no-tui", "--tui", "--d", "--di", "--list", "--install", "--debug"] {
            assert!(
                Cli::try_parse_from(["koe", legacy]).is_err(),
                "legacy flag {legacy} must be rejected"
            );
        }
    }
}
