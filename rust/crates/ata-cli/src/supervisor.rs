use std::sync::Arc;
use std::time::{Duration, Instant};

use ata_app::BackendCommand;
use ata_core::{
    AppState, AsrRegistry, AudioRecorderFactory, Combo, Config, HotkeyEvent, HotkeyEventKind,
    HotkeyRegistrar, KeyCode, Modifier, OutputDispatcher, VoiceCoordinator,
};
use ata_wayland::{DoctorReport, EvdevHotkeyBackend};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

pub type DoctorFn = Arc<dyn Fn(&Config) -> DoctorReport + Send + Sync>;
pub type StarterFn = Box<dyn FnMut(CancellationToken) -> RunningBackend + Send>;

const DEFAULT_BACKOFF_SCHEDULE: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];
const DEFAULT_HEALTHY_RESET_WINDOW: Duration = Duration::from_secs(30);
const STOP_ACTIVE_TIMEOUT: Duration = Duration::from_millis(3500);

pub struct RunningBackend {
    pub child_shutdown: CancellationToken,
    pub synthetic_tx: mpsc::Sender<HotkeyEvent>,
    pub tasks: Vec<JoinHandle<()>>,
    pub started_at: Instant,
}

impl RunningBackend {
    fn is_alive(&self) -> bool {
        !self.child_shutdown.is_cancelled() && !self.tasks.iter().any(|t| t.is_finished())
    }
}

pub struct BackendSupervisor {
    doctor_fn: DoctorFn,
    starter_fn: StarterFn,
    doctor_tx: watch::Sender<DoctorReport>,
    active: Option<RunningBackend>,
    backoff_schedule: Vec<Duration>,
    healthy_reset_window: Duration,
    consecutive_failures: usize,
    retries_exhausted: bool,
    last_started_at: Option<Instant>,
}

impl BackendSupervisor {
    pub fn new(
        doctor_fn: DoctorFn,
        starter_fn: StarterFn,
        doctor_tx: watch::Sender<DoctorReport>,
    ) -> Self {
        Self::with_backoff(
            doctor_fn,
            starter_fn,
            doctor_tx,
            DEFAULT_BACKOFF_SCHEDULE.to_vec(),
            DEFAULT_HEALTHY_RESET_WINDOW,
        )
    }

    pub fn with_backoff(
        doctor_fn: DoctorFn,
        starter_fn: StarterFn,
        doctor_tx: watch::Sender<DoctorReport>,
        backoff_schedule: Vec<Duration>,
        healthy_reset_window: Duration,
    ) -> Self {
        Self {
            doctor_fn,
            starter_fn,
            doctor_tx,
            active: None,
            backoff_schedule,
            healthy_reset_window,
            consecutive_failures: 0,
            retries_exhausted: false,
            last_started_at: None,
        }
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.active.as_ref().is_some_and(RunningBackend::is_alive)
    }

    #[cfg(test)]
    pub fn is_retries_exhausted(&self) -> bool {
        self.retries_exhausted
    }

    /// Reconciles backend state against an already-computed initial `DoctorReport`
    /// so startup avoids running synchronous doctor probes twice.
    pub async fn reconcile_initial_report(&mut self, report: DoctorReport) -> bool {
        let healthy = report.healthy();
        self.doctor_tx.send_replace(report);
        self.reconcile_health(healthy).await;
        healthy
    }

    /// Re-runs `doctor_fn` on a blocking thread pool (never blocking Tokio async workers)
    /// and starts or stops the backend accordingly.
    pub async fn recheck_and_reconcile(&mut self, cfg: &Config) -> bool {
        self.reset_backoff();
        let report = self.run_doctor_blocking(cfg).await;
        let healthy = report.healthy();
        self.doctor_tx.send_replace(report);
        self.reconcile_health(healthy).await;
        healthy
    }

    /// Handles an unexpected backend/evdev exit with bounded exponential backoff.
    /// Returns `Some(delay)` if an automatic retry should be scheduled after `delay`,
    /// or `None` if doctor is unhealthy or automatic retries are exhausted (requiring
    /// explicit manual `RecheckDoctor`).
    pub async fn handle_unexpected_exit(&mut self, reason: &str, cfg: &Config) -> Option<Duration> {
        warn!(%reason, "backend exited unexpectedly");
        self.stop_active().await;

        if let Some(started) = self.last_started_at
            && started.elapsed() >= self.healthy_reset_window
        {
            self.consecutive_failures = 0;
        }

        let report = self.run_doctor_blocking(cfg).await;
        let healthy = report.healthy();
        self.doctor_tx.send_replace(report);
        if !healthy {
            self.retries_exhausted = false;
            return None;
        }

        if self.consecutive_failures >= self.backoff_schedule.len() {
            self.retries_exhausted = true;
            error!(
                retries = self.consecutive_failures,
                "backend auto-restart retries exhausted; waiting for manual RecheckDoctor"
            );
            return None;
        }

        let delay = self.backoff_schedule[self.consecutive_failures];
        self.consecutive_failures += 1;
        Some(delay)
    }

    /// Executes a scheduled automatic retry after backoff delay unless retries were
    /// exhausted or a manual recheck already started the backend.
    pub async fn perform_scheduled_retry(&mut self, cfg: &Config) -> bool {
        if self.retries_exhausted {
            return false;
        }
        let report = self.run_doctor_blocking(cfg).await;
        let healthy = report.healthy();
        self.doctor_tx.send_replace(report);
        self.reconcile_health(healthy).await;
        healthy
    }

    fn reset_backoff(&mut self) {
        self.consecutive_failures = 0;
        self.retries_exhausted = false;
    }

    fn run_doctor_blocking(
        &self,
        cfg: &Config,
    ) -> impl std::future::Future<Output = DoctorReport> + Send + 'static {
        let doctor_fn = Arc::clone(&self.doctor_fn);
        let cfg_owned = cfg.clone();
        async move {
            match tokio::task::spawn_blocking(move || doctor_fn(&cfg_owned)).await {
                Ok(report) => report,
                Err(err) => {
                    error!(error = %err, "doctor blocking task failed");
                    DoctorReport::default()
                }
            }
        }
    }

    async fn reconcile_health(&mut self, healthy: bool) {
        if healthy {
            let needs_start = match self.active.as_ref() {
                None => true,
                Some(running) => !running.is_alive(),
            };
            if needs_start {
                self.stop_active().await;
                let child_shutdown = CancellationToken::new();
                let running = (self.starter_fn)(child_shutdown);
                self.last_started_at = Some(running.started_at);
                self.active = Some(running);
                info!("backend supervisor started evdev + voice backend");
            }
        } else {
            self.stop_active().await;
        }
    }

    pub async fn stop_active(&mut self) {
        let Some(running) = self.active.take() else {
            return;
        };
        running.child_shutdown.cancel();

        // Await all child tasks concurrently within STOP_ACTIVE_TIMEOUT, explicitly
        // aborting any stragglers so old tasks can never outlive `stop_active()`.
        let mut join_set = JoinSet::new();
        let abort_handles: Vec<tokio::task::AbortHandle> = running
            .tasks
            .iter()
            .map(JoinHandle::abort_handle)
            .collect();
        for handle in running.tasks {
            join_set.spawn(async move {
                let _ = handle.await;
            });
        }

        let joined = tokio::time::timeout(STOP_ACTIVE_TIMEOUT, async {
            while join_set.join_next().await.is_some() {}
        })
        .await;

        if joined.is_err() {
            warn!("backend stop timed out; aborting remaining child tasks");
            for ah in abort_handles {
                ah.abort();
            }
            join_set.abort_all();
        }
        info!("backend supervisor stopped active evdev + voice backend");
    }

    pub fn inject_cancel(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        self.inject_key(KeyCode::Escape)
    }

    pub fn inject_retry(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        self.inject_key(KeyCode::R)
    }

    fn inject_key(&self, key: KeyCode) -> impl std::future::Future<Output = bool> + Send + 'static {
        let tx = self.active.as_ref().and_then(|running| {
            if !running.is_alive() {
                None
            } else {
                Some(running.synthetic_tx.clone())
            }
        });
        async move {
            let Some(tx) = tx else {
                return false;
            };
            let evt = HotkeyEvent {
                combo: Combo {
                    mods: Modifier::NONE,
                    key: Some(key),
                },
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            };
            tx.send(evt).await.is_ok()
        }
    }
}

pub fn make_real_starter(
    state: Arc<AppState>,
    asr_registry: Arc<dyn AsrRegistry>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
    output_dispatcher: Arc<dyn OutputDispatcher>,
    exit_tx: mpsc::UnboundedSender<String>,
) -> StarterFn {
    Box::new(move |child_shutdown: CancellationToken| {
        let started_at = Instant::now();
        let (hotkey_handle, mut evdev_rx, evdev_task) =
            EvdevHotkeyBackend::new().start(child_shutdown.clone());
        let hotkey_registrar: Arc<dyn HotkeyRegistrar> = Arc::new(hotkey_handle);

        let (synthetic_tx, mut synthetic_rx) = mpsc::channel::<HotkeyEvent>(32);
        let (merged_tx, merged_rx) = mpsc::channel::<HotkeyEvent>(64);

        let merge_cancel = child_shutdown.clone();
        let merge_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = merge_cancel.cancelled() => break,
                    maybe_evt = evdev_rx.recv() => {
                        match maybe_evt {
                            Some(evt) => {
                                if merged_tx.send(evt).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    maybe_syn = synthetic_rx.recv() => {
                        match maybe_syn {
                            Some(evt) => {
                                if merged_tx.send(evt).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        });

        let voice_coordinator = VoiceCoordinator::new(
            Arc::clone(&state),
            Arc::clone(&asr_registry),
            Arc::clone(&recorder_factory),
            hotkey_registrar,
            Arc::clone(&output_dispatcher),
        );
        let voice_task = tokio::spawn(voice_coordinator.run(merged_rx, child_shutdown.clone()));

        let monitor_state = Arc::clone(&state);
        let monitor_cancel = child_shutdown.clone();
        let monitor_exit_tx = exit_tx.clone();
        let monitor_task = tokio::spawn(async move {
            match evdev_task.await {
                Ok(Ok(())) if !monitor_cancel.is_cancelled() => {
                    warn!("evdev hotkey backend exited unexpectedly (all devices closed)");
                    monitor_state.push_log("⚠️ 全局热键监听意外退出（所有键盘设备已断开）".to_string());
                    monitor_cancel.cancel();
                    let _ = monitor_exit_tx.send("all keyboard devices closed".to_string());
                }
                Ok(Ok(())) => {}
                Ok(Err(err)) if !monitor_cancel.is_cancelled() => {
                    error!(error = %err, "evdev hotkey backend exited with error");
                    monitor_state.push_log(format!("❌ 全局热键监听异常：{err}"));
                    monitor_cancel.cancel();
                    let _ = monitor_exit_tx.send(err);
                }
                Ok(Err(_)) => {}
                Err(err) if !monitor_cancel.is_cancelled() => {
                    warn!(error = %err, "evdev hotkey task panicked/aborted");
                    monitor_state.push_log(format!("❌ 全局热键监听任务异常：{err}"));
                    monitor_cancel.cancel();
                    let _ = monitor_exit_tx.send(format!("evdev task join error: {err}"));
                }
                Err(_) => {}
            }
        });

        RunningBackend {
            child_shutdown,
            synthetic_tx,
            tasks: vec![merge_task, voice_task, monitor_task],
            started_at,
        }
    })
}

pub fn spawn_supervisor_loop(
    mut supervisor: BackendSupervisor,
    initial_report: DoctorReport,
    state: Arc<AppState>,
    mut backend_cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    mut exit_rx: mpsc::UnboundedReceiver<String>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut config_rx = state.config_rx();
        let _ = config_rx.borrow_and_update();
        let _ = supervisor.reconcile_initial_report(initial_report).await;

        let mut pending_retry_at: Option<tokio::time::Instant> = None;

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    supervisor.stop_active().await;
                    break;
                }
                _ = async {
                    match pending_retry_at {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    pending_retry_at = None;
                    let cfg = state.current_config();
                    let _ = supervisor.perform_scheduled_retry(&cfg).await;
                }
                maybe_reason = exit_rx.recv() => {
                    let Some(reason) = maybe_reason else {
                        continue;
                    };
                    let cfg = state.current_config();
                    if let Some(delay) = supervisor.handle_unexpected_exit(&reason, &cfg).await {
                        pending_retry_at = Some(tokio::time::Instant::now() + delay);
                    } else {
                        pending_retry_at = None;
                        if supervisor.retries_exhausted {
                            state.push_log(
                                "⚠️ 全局热键后端连续重启失败，已暂停自动重试；请在“环境诊断”中点击“重新检查”手动恢复。"
                                    .to_string(),
                            );
                        }
                    }
                }
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    pending_retry_at = None;
                    let cfg = config_rx.borrow_and_update().clone();
                    let _ = supervisor.recheck_and_reconcile(&cfg).await;
                }
                maybe_cmd = backend_cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        supervisor.stop_active().await;
                        break;
                    };
                    match cmd {
                        BackendCommand::RecheckDoctor => {
                            pending_retry_at = None;
                            let cfg = state.current_config();
                            let _ = supervisor.recheck_and_reconcile(&cfg).await;
                        }
                        BackendCommand::CancelRecording => {
                            let _ = supervisor.inject_cancel().await;
                        }
                        BackendCommand::RetryRecording => {
                            let _ = supervisor.inject_retry().await;
                        }
                        BackendCommand::Quit => {
                            shutdown.cancel();
                            supervisor.stop_active().await;
                            break;
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use ata_core::{Combo, HotkeyEventKind, KeyCode, Modifier};
    use ata_wayland::{Check, Severity};

    use super::*;

    fn make_report(healthy: bool) -> DoctorReport {
        DoctorReport {
            info: Vec::new(),
            checks: vec![Check {
                name: "evdev".to_string(),
                ok: healthy,
                severity: Severity::Required,
                detail: if healthy { "ok" } else { "missing" }.to_string(),
                notes: Vec::new(),
                fix: String::new(),
            }],
        }
    }

    #[tokio::test]
    async fn gates_backend_when_doctor_unhealthy_and_recovers_live_on_recheck() {
        let healthy_flag = Arc::new(AtomicBool::new(false));
        let start_count = Arc::new(AtomicUsize::new(0));
        let last_token = Arc::new(std::sync::Mutex::new(None::<CancellationToken>));
        let last_rx = Arc::new(std::sync::Mutex::new(None::<mpsc::Receiver<HotkeyEvent>>));

        let doctor_flag = Arc::clone(&healthy_flag);
        let doctor_fn: DoctorFn = Arc::new(move |_| make_report(doctor_flag.load(Ordering::SeqCst)));

        let starts_c = Arc::clone(&start_count);
        let token_c = Arc::clone(&last_token);
        let rx_c = Arc::clone(&last_rx);
        let starter_fn: StarterFn = Box::new(move |child_shutdown| {
            starts_c.fetch_add(1, Ordering::SeqCst);
            *token_c.lock().unwrap() = Some(child_shutdown.clone());
            let (tx, rx) = mpsc::channel(16);
            *rx_c.lock().unwrap() = Some(rx);
            RunningBackend {
                child_shutdown,
                synthetic_tx: tx,
                tasks: Vec::new(),
                started_at: Instant::now(),
            }
        });

        let (doctor_tx, doctor_rx) = watch::channel(make_report(false));
        let mut sup = BackendSupervisor::new(doctor_fn, starter_fn, doctor_tx);
        let cfg = Config::default();

        // 1. Starts unhealthy -> backend stays gated (starter count == 0), synthetic actions no-op safely.
        assert!(!sup.recheck_and_reconcile(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 0);
        assert!(!sup.is_running());
        assert!(!doctor_rx.borrow().healthy());
        assert!(!sup.inject_cancel().await);
        assert!(!sup.inject_retry().await);

        // 2. Flip doctor healthy -> recheck starts backend live in-process!
        healthy_flag.store(true, Ordering::SeqCst);
        assert!(sup.recheck_and_reconcile(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 1);
        assert!(sup.is_running());
        assert!(doctor_rx.borrow().healthy());

        // Calling recheck again while still healthy must NOT restart backend unnecessarily.
        assert!(sup.recheck_and_reconcile(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 1);

        // 3. Synthetic Cancel / Retry inject Escape / R into active backend.
        assert!(sup.inject_cancel().await);
        assert!(sup.inject_retry().await);
        let mut rx = last_rx.lock().unwrap().take().unwrap();
        let ev1 = rx.recv().await.unwrap();
        let ev2 = rx.recv().await.unwrap();
        assert_eq!(
            ev1.combo,
            Combo {
                mods: Modifier::NONE,
                key: Some(KeyCode::Escape)
            }
        );
        assert_eq!(ev1.kind, HotkeyEventKind::KeyDown);
        assert_eq!(
            ev2.combo,
            Combo {
                mods: Modifier::NONE,
                key: Some(KeyCode::R)
            }
        );
        assert_eq!(ev2.kind, HotkeyEventKind::KeyDown);

        // 4. Flip doctor unhealthy -> recheck cancels child token and stops backend cleanly!
        let child_tok = last_token.lock().unwrap().clone().unwrap();
        assert!(!child_tok.is_cancelled());
        healthy_flag.store(false, Ordering::SeqCst);
        assert!(!sup.recheck_and_reconcile(&cfg).await);
        assert!(child_tok.is_cancelled());
        assert!(!sup.is_running());
        assert!(!doctor_rx.borrow().healthy());
    }

    #[tokio::test]
    async fn backend_exit_backoff_caps_retries_and_manual_recheck_resets() {
        let start_count = Arc::new(AtomicUsize::new(0));
        let doctor_fn: DoctorFn = Arc::new(|_| make_report(true));

        let starts_c = Arc::clone(&start_count);
        let starter_fn: StarterFn = Box::new(move |child_shutdown| {
            starts_c.fetch_add(1, Ordering::SeqCst);
            let (tx, _rx) = mpsc::channel(4);
            RunningBackend {
                child_shutdown,
                synthetic_tx: tx,
                tasks: Vec::new(),
                started_at: Instant::now(),
            }
        });

        let (doctor_tx, _doctor_rx) = watch::channel(make_report(true));
        let mut sup = BackendSupervisor::with_backoff(
            doctor_fn,
            starter_fn,
            doctor_tx,
            vec![
                Duration::from_millis(10),
                Duration::from_millis(20),
                Duration::from_millis(40),
            ],
            Duration::from_secs(60),
        );
        let cfg = Config::default();

        assert!(sup.reconcile_initial_report(make_report(true)).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 1);

        // 3 consecutive unexpected exits yield escalating backoff delays and restart cleanly.
        assert_eq!(
            sup.handle_unexpected_exit("err 1", &cfg).await,
            Some(Duration::from_millis(10))
        );
        assert!(sup.perform_scheduled_retry(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 2);

        assert_eq!(
            sup.handle_unexpected_exit("err 2", &cfg).await,
            Some(Duration::from_millis(20))
        );
        assert!(sup.perform_scheduled_retry(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 3);

        assert_eq!(
            sup.handle_unexpected_exit("err 3", &cfg).await,
            Some(Duration::from_millis(40))
        );
        assert!(sup.perform_scheduled_retry(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 4);

        // 4th consecutive exit exhausts automatic retries -> returns None (no spin loop!).
        assert_eq!(sup.handle_unexpected_exit("err 4", &cfg).await, None);
        assert!(sup.is_retries_exhausted());
        assert!(!sup.is_running());
        assert!(!sup.perform_scheduled_retry(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 4);

        // Explicit manual RecheckDoctor resets the failure budget and starts the backend again!
        assert!(sup.recheck_and_reconcile(&cfg).await);
        assert!(!sup.is_retries_exhausted());
        assert!(sup.is_running());
        assert_eq!(start_count.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn finished_child_task_is_detected_and_restarted_on_recheck() {
        let start_count = Arc::new(AtomicUsize::new(0));
        let doctor_fn: DoctorFn = Arc::new(|_| make_report(true));

        let starts_c = Arc::clone(&start_count);
        let starter_fn: StarterFn = Box::new(move |child_shutdown| {
            let n = starts_c.fetch_add(1, Ordering::SeqCst);
            let (tx, _rx) = mpsc::channel(4);
            let task = if n == 0 {
                // First instance's child task exits immediately without cancelling child_shutdown.
                tokio::spawn(async {})
            } else {
                let stop = child_shutdown.clone();
                tokio::spawn(async move {
                    stop.cancelled().await;
                })
            };
            RunningBackend {
                child_shutdown,
                synthetic_tx: tx,
                tasks: vec![task],
                started_at: Instant::now(),
            }
        });

        let (doctor_tx, _doctor_rx) = watch::channel(make_report(true));
        let mut sup = BackendSupervisor::new(doctor_fn, starter_fn, doctor_tx);
        let cfg = Config::default();

        assert!(sup.reconcile_initial_report(make_report(true)).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 1);

        // Wait for the dead child task to finish.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!sup.is_running(), "finished child task must mark backend not alive");

        // Recheck detects the finished task and starts a fresh backend!
        assert!(sup.recheck_and_reconcile(&cfg).await);
        assert_eq!(start_count.load(Ordering::SeqCst), 2);
        assert!(sup.is_running());

        sup.stop_active().await;
    }
}
