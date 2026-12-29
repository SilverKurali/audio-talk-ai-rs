use std::sync::Arc;
use std::time::{Duration, Instant};

use ata_app::BackendCommand;
use ata_core::{
    AppState, AsrRegistry, AudioRecorderFactory, Combo, Config, HotkeyEvent, HotkeyEventKind,
    HotkeyRegistrar, KeyCode, Modifier, OutputDispatcher, VoiceCoordinator,
};
use ata_wayland::{DoctorReport, EvdevHotkeyBackend};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

pub type DoctorFn = Box<dyn Fn(&Config) -> DoctorReport + Send + Sync>;
pub type StarterFn = Box<dyn FnMut(CancellationToken) -> RunningBackend + Send>;

pub struct RunningBackend {
    pub child_shutdown: CancellationToken,
    pub synthetic_tx: mpsc::Sender<HotkeyEvent>,
    pub tasks: Vec<JoinHandle<()>>,
}

pub struct BackendSupervisor {
    doctor_fn: DoctorFn,
    starter_fn: StarterFn,
    doctor_tx: watch::Sender<DoctorReport>,
    active: Option<RunningBackend>,
}

impl BackendSupervisor {
    pub fn new(
        doctor_fn: DoctorFn,
        starter_fn: StarterFn,
        doctor_tx: watch::Sender<DoctorReport>,
    ) -> Self {
        Self {
            doctor_fn,
            starter_fn,
            doctor_tx,
            active: None,
        }
    }

    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.active.is_some()
    }

    pub async fn recheck_and_reconcile(&mut self, cfg: &Config) -> bool {
        let report = (self.doctor_fn)(cfg);
        let healthy = report.healthy();
        self.doctor_tx.send_replace(report);

        if healthy {
            let needs_start = match self.active.as_ref() {
                None => true,
                Some(running) => running.child_shutdown.is_cancelled(),
            };
            if needs_start {
                self.stop_active().await;
                let child_shutdown = CancellationToken::new();
                let running = (self.starter_fn)(child_shutdown);
                self.active = Some(running);
                info!("backend supervisor started evdev + voice backend");
            }
        } else {
            self.stop_active().await;
        }
        healthy
    }

    pub async fn stop_active(&mut self) {
        let Some(running) = self.active.take() else {
            return;
        };
        running.child_shutdown.cancel();
        let tasks = running.tasks;
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            for handle in tasks {
                let _ = handle.await;
            }
        })
        .await;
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
            if running.child_shutdown.is_cancelled() {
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
    recheck_tx: mpsc::UnboundedSender<BackendCommand>,
) -> StarterFn {
    Box::new(move |child_shutdown: CancellationToken| {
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
        let monitor_cmd_tx = recheck_tx.clone();
        let monitor_task = tokio::spawn(async move {
            match evdev_task.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) if !monitor_cancel.is_cancelled() => {
                    error!(error = %err, "evdev hotkey backend exited with error");
                    monitor_state.push_log(format!("❌ 全局热键监听异常：{err}"));
                    monitor_cancel.cancel();
                    let _ = monitor_cmd_tx.send(BackendCommand::RecheckDoctor);
                }
                Ok(Err(_)) => {}
                Err(err) if !monitor_cancel.is_cancelled() => {
                    warn!(error = %err, "evdev hotkey task panicked/aborted");
                    monitor_cancel.cancel();
                    let _ = monitor_cmd_tx.send(BackendCommand::RecheckDoctor);
                }
                Err(_) => {}
            }
        });

        RunningBackend {
            child_shutdown,
            synthetic_tx,
            tasks: vec![merge_task, voice_task, monitor_task],
        }
    })
}

pub fn spawn_supervisor_loop(
    mut supervisor: BackendSupervisor,
    state: Arc<AppState>,
    mut backend_cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut config_rx = state.config_rx();
        let initial_cfg = config_rx.borrow_and_update().clone();
        let _ = supervisor.recheck_and_reconcile(&initial_cfg).await;

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    supervisor.stop_active().await;
                    break;
                }
                changed = config_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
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
                            let cfg = state.current_config();
                            let _ = supervisor.recheck_and_reconcile(&cfg).await;
                        }
                        BackendCommand::CancelRecording => {
                            let _ = supervisor.inject_cancel().await;
                        }
                        BackendCommand::RetryRecording => {
                            let _ = supervisor.inject_retry().await;
                        }
                        BackendCommand::ReloadConfig(new_cfg) => {
                            let _ = supervisor.recheck_and_reconcile(&new_cfg).await;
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
        let doctor_fn: DoctorFn = Box::new(move |_| make_report(doctor_flag.load(Ordering::SeqCst)));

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
}
