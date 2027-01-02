use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::config::{AsrProviderConfig, Config, TextReplacement};
use crate::hotkey::{
    Combo, HotkeyEvent, HotkeyEventKind, KeyCode, Modifier, parse_hotkey, validate_voice_hotkey,
};
use crate::state::{AppState, TranscriptionEvent, VoiceState};
use crate::voice_clip::{Draft, PreviewOptions};
use crate::voice_commands::CommandSet;
use crate::{
    AsrClient, AsrCommon, AsrError, AsrRegistry, AudioRecorder, AudioRecorderFactory,
    HotkeyRegistrar, OutputDispatcher,
};

const CANCEL_COMBO: Combo = Combo {
    mods: Modifier::NONE,
    key: Some(KeyCode::Escape),
};

const RETRY_COMBO: Combo = Combo {
    mods: Modifier::NONE,
    key: Some(KeyCode::R),
};

const MAX_PRE_CONNECT_AUDIO_BYTES: usize = 512 * 1024;
const MAX_FAILOVER_AUDIO_BYTES: usize = 16 * 1024 * 1024;
const FAILOVER_STREAM_CHUNK_BYTES: usize = 6400;
const ASR_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

struct AudioPumpOutput {
    remaining: Vec<u8>,
    recorded_pcm: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct VoiceTimeouts {
    pub send_final: Duration,
    pub wait_final: Duration,
    pub wait_final_batch: Duration,
    pub close_client: Duration,
    pub error_hold: Duration,
}

impl Default for VoiceTimeouts {
    fn default() -> Self {
        Self {
            send_final: Duration::from_secs(3),
            wait_final: Duration::from_secs(15),
            wait_final_batch: Duration::from_secs(35),
            close_client: Duration::from_secs(2),
            error_hold: Duration::from_secs(10),
        }
    }
}

#[derive(Default)]
struct SessionLedger {
    finishing: HashMap<u64, CancellationToken>,
    claimed: HashSet<u64>,
}

impl SessionLedger {
    fn track_finish(&mut self, session_id: u64, cancel: &CancellationToken) {
        self.finishing.insert(session_id, cancel.clone());
    }

    fn cancel_all_finishing(&self) -> bool {
        for cancel in self.finishing.values() {
            cancel.cancel();
        }
        !self.finishing.is_empty()
    }

    fn is_canceled(&self, session_id: u64) -> bool {
        self.finishing
            .get(&session_id)
            .is_some_and(CancellationToken::is_cancelled)
    }

    fn claim_output(&mut self, session_id: u64) -> bool {
        !self.is_canceled(session_id) && self.claimed.insert(session_id)
    }

    fn finish_done(&mut self, session_id: u64) -> bool {
        self.claimed.remove(&session_id);
        self.finishing
            .remove(&session_id)
            .is_some_and(|t| t.is_cancelled())
    }

    fn active_pending_count(&self) -> usize {
        self.finishing
            .values()
            .filter(|token| !token.is_cancelled())
            .count()
    }
}

struct Route {
    project: crate::project::Scope,
    target: crate::forms::Target,
}

struct ActiveSession {
    route: Route,
    commands: Arc<CommandSet>,
    session_id: u64,
    session_gen: u64,
    started_at: Instant,
    provider_name: String,
    common: AsrCommon,
    is_streaming: bool,
    auto_submit: bool,
    stopped_us: Option<u64>,
    user_stopped: bool,
    stopping: bool,
    stop_at: Option<Instant>,
    stop_timer: Option<JoinHandle<()>>,
    asr_client: Option<Arc<dyn AsrClient>>,
    session_cancel: CancellationToken,
    audio_stop: CancellationToken,
    asr_tx: Option<oneshot::Sender<Arc<dyn AsrClient>>>,
    audio_pump: JoinHandle<std::io::Result<AudioPumpOutput>>,
}

struct DetachedSession {
    route: Route,
    commands: Arc<CommandSet>,
    session_id: u64,
    started_at: Instant,
    provider_name: String,
    common: AsrCommon,
    is_streaming: bool,
    auto_submit: bool,
    stopped_us: Option<u64>,
    user_stopped: bool,
    asr_client: Option<Arc<dyn AsrClient>>,
    session_cancel: CancellationToken,
    audio_stop: CancellationToken,
    audio_pump: JoinHandle<std::io::Result<AudioPumpOutput>>,
}

enum InternalEvent {
    AsrConnected {
        session_id: u64,
        session_gen: u64,
        client: Arc<dyn AsrClient>,
    },
    AsrConnectFailed {
        session_id: u64,
        session_gen: u64,
        detail: String,
        was_canceled: bool,
    },
    StopDelayFired {
        session_gen: u64,
    },
    ErrorExpired {
        error_gen: u64,
    },
    FinishCompleted {
        session_id: u64,
        timeout_error: Option<String>,
        clear_error: bool,
    },
}

pub struct VoiceCoordinator {
    state: Arc<AppState>,
    asr_registry: Arc<dyn AsrRegistry>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
    hotkey_registrar: Arc<dyn HotkeyRegistrar>,
    output_dispatcher: Arc<dyn OutputDispatcher>,
    timeouts: VoiceTimeouts,

    cfg: Config,
    voice_combo: Option<Combo>,
    mode: String,
    auto_submit: bool,
    stop_delay_ms: u64,

    active: Option<ActiveSession>,
    hold_released: bool,
    stop_after_connect: bool,
    next_session_id: u64,
    next_session_gen: u64,

    last_error: Option<String>,
    error_until: Option<Instant>,
    error_gen: u64,
    error_timer: Option<JoinHandle<()>>,

    cancel_registered: bool,
    retry_registered: bool,
    ledger: Arc<Mutex<SessionLedger>>,
    partial_guard: Arc<Mutex<u64>>,
}

impl VoiceCoordinator {
    pub fn new(
        state: Arc<AppState>,
        asr_registry: Arc<dyn AsrRegistry>,
        recorder_factory: Arc<dyn AudioRecorderFactory>,
        hotkey_registrar: Arc<dyn HotkeyRegistrar>,
        output_dispatcher: Arc<dyn OutputDispatcher>,
    ) -> Self {
        Self::with_timeouts(
            state,
            asr_registry,
            recorder_factory,
            hotkey_registrar,
            output_dispatcher,
            VoiceTimeouts::default(),
        )
    }

    pub fn with_timeouts(
        state: Arc<AppState>,
        asr_registry: Arc<dyn AsrRegistry>,
        recorder_factory: Arc<dyn AudioRecorderFactory>,
        hotkey_registrar: Arc<dyn HotkeyRegistrar>,
        output_dispatcher: Arc<dyn OutputDispatcher>,
        timeouts: VoiceTimeouts,
    ) -> Self {
        let cfg = state.current_config();
        Self {
            state,
            asr_registry,
            recorder_factory,
            hotkey_registrar,
            output_dispatcher,
            timeouts,
            cfg,
            voice_combo: None,
            mode: "toggle".to_string(),
            auto_submit: true,
            stop_delay_ms: 0,
            active: None,
            hold_released: false,
            stop_after_connect: false,
            next_session_id: 0,
            next_session_gen: 0,
            last_error: None,
            error_until: None,
            error_gen: 0,
            error_timer: None,
            cancel_registered: false,
            retry_registered: false,
            ledger: Arc::new(Mutex::new(SessionLedger::default())),
            partial_guard: Arc::new(Mutex::new(0)),
        }
    }

    pub async fn run(
        mut self,
        mut hotkey_rx: mpsc::Receiver<HotkeyEvent>,
        shutdown: CancellationToken,
    ) {
        let (internal_tx, mut internal_rx) = mpsc::unbounded_channel();
        let mut config_rx = self.state.config_rx();

        let initial_cfg = config_rx.borrow_and_update().clone();
        self.apply_config(initial_cfg).await;
        self.publish_status().await;

        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    self.shutdown_cleanup().await;
                    break;
                }
                // The question may be replaced or hidden at any point. Stop
                // just this capture; unrelated pending dictations may finish.
                _ = async {
                    if let Some(active) = &self.active {
                        active.session_cancel.cancelled().await;
                    }
                }, if self.active.is_some() => {
                    if let Some(session) = self.detach_active() {
                        self.clear_partial_if_session(session.session_id);
                        self.discard_recording(session);
                        self.publish_status().await;
                    }
                }
                changed = config_rx.changed() => {
                    if changed.is_ok() {
                        let new_cfg = config_rx.borrow_and_update().clone();
                        self.apply_config(new_cfg).await;
                    }
                }
                maybe_evt = hotkey_rx.recv() => {
                    match maybe_evt {
                        Some(evt) => self.handle_hotkey(evt, &internal_tx).await,
                        None => {
                            self.shutdown_cleanup().await;
                            break;
                        }
                    }
                }
                maybe_internal = internal_rx.recv() => {
                    if let Some(ievt) = maybe_internal {
                        self.handle_internal(ievt, &internal_tx).await;
                    }
                }
            }
        }
    }

    async fn apply_config(&mut self, cfg: Config) {
        let vc = &cfg.voice;
        if !vc.enabled {
            self.cancel_recording().await;
            if let Some(old) = self.voice_combo.take() {
                let _ = self.hotkey_registrar.unregister(old).await;
            }
            self.sync_transient_hotkeys(false, false).await;
            self.cfg = cfg;
            info!("voice disabled via config");
            return;
        }

        let combo = match parse_hotkey(&vc.push_to_talk) {
            Ok(c) => match validate_voice_hotkey(c) {
                Ok(()) => c,
                Err(err) => {
                    warn!("invalid voice hotkey {:?}: {err}", vc.push_to_talk);
                    self.state
                        .push_log(format!("⚠️ 无效语音热键 {:?}: {err}", vc.push_to_talk));
                    self.cfg = cfg;
                    return;
                }
            },
            Err(err) => {
                warn!("parse voice hotkey {:?}: {err}", vc.push_to_talk);
                self.state
                    .push_log(format!("⚠️ 解析热键失败 {:?}: {err}", vc.push_to_talk));
                self.cfg = cfg;
                return;
            }
        };

        let mode = if vc.mode.trim().is_empty() {
            "hold".to_string()
        } else {
            vc.mode.clone()
        };
        let stop_delay_ms = vc.stop_delay_ms.max(0) as u64;
        let same_combo = self.voice_combo == Some(combo);

        self.mode = mode;
        self.auto_submit = vc.auto_submit;
        self.stop_delay_ms = stop_delay_ms;
        self.cfg = cfg;

        if !same_combo {
            if let Some(old) = self.voice_combo.take() {
                let _ = self.hotkey_registrar.unregister(old).await;
            }
            if let Err(err) = self.hotkey_registrar.register(combo).await {
                warn!("register voice hotkey {combo} failed: {err}");
                self.state
                    .push_log(format!("❌ 注册语音热键 {combo} 失败: {err}"));
            } else {
                self.voice_combo = Some(combo);
                self.state.push_log(format!("⌨️ 语音热键已生效：{combo}"));
                info!(%combo, mode = %self.mode, "voice hotkey registered");
            }
        }
    }

    async fn handle_hotkey(
        &mut self,
        evt: HotkeyEvent,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        if evt.combo == CANCEL_COMBO && self.cancel_registered {
            if evt.kind == HotkeyEventKind::KeyDown {
                self.cancel_recording().await;
            }
            return;
        }

        if evt.combo == RETRY_COMBO && self.retry_registered {
            if evt.kind == HotkeyEventKind::KeyDown {
                self.retry_last_error(internal_tx).await;
            }
            return;
        }

        if Some(evt.combo) != self.voice_combo {
            return;
        }

        debug!(combo = %evt.combo, kind = %evt.kind, mode = %self.mode, "handling voice hotkey");

        // Record only the stop boundary, never read clipboard contents while recording.
        let hold = self.mode == "hold";
        if let Some(active) = self.active.as_mut()
            && !active.stopping
        {
            if hold && evt.kind == HotkeyEventKind::KeyDown {
                active.stopped_us = None;
            } else if (hold && evt.kind == HotkeyEventKind::KeyUp)
                || (!hold && evt.kind == HotkeyEventKind::KeyDown)
            {
                active.stopped_us.get_or_insert_with(now_us);
            }
        }

        match self.mode.as_str() {
            "hold" => match evt.kind {
                HotkeyEventKind::KeyDown => {
                    self.hold_released = false;
                    if let Some(active) = &self.active {
                        if active.stopping {
                            self.cancel_stop_delay().await;
                        }
                    } else {
                        self.start_recording(internal_tx).await;
                    }
                }
                HotkeyEventKind::KeyUp => {
                    self.hold_released = true;
                    let ready_to_stop = self
                        .active
                        .as_ref()
                        .is_some_and(|a| a.asr_client.is_some() && !a.stopping);
                    if ready_to_stop {
                        self.start_stop_delay(internal_tx).await;
                    }
                }
            },
            _ => {
                // toggle mode (default)
                if evt.kind != HotkeyEventKind::KeyDown {
                    return;
                }
                match &self.active {
                    None => self.start_recording(internal_tx).await,
                    Some(active) if active.stopping => {
                        self.restart_recording(internal_tx).await;
                    }
                    Some(active) if active.asr_client.is_some() => {
                        self.start_stop_delay(internal_tx).await;
                    }
                    Some(_) => {
                        self.stop_after_connect = true;
                    }
                }
            }
        }
    }

    async fn handle_internal(
        &mut self,
        ievt: InternalEvent,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        match ievt {
            InternalEvent::AsrConnected {
                session_id,
                session_gen,
                client,
            } => {
                let matches = self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.session_id == session_id && a.session_gen == session_gen);
                if !matches {
                    let close_timeout = self.timeouts.close_client;
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(close_timeout, client.close()).await;
                    });
                    return;
                }

                if let Some(active) = &mut self.active {
                    active.asr_client = Some(client.clone());
                    if let Some(tx) = active.asr_tx.take() {
                        let _ = tx.send(client.clone());
                    }
                }
                self.state.push_log("✅ ASR 已连接".to_string());
                self.publish_status().await;

                // Spawn result listener for logs and live partial transcript preview.
                let active = self.active.as_ref().unwrap();
                let commands = active.commands.clone();
                let form_answer = active.route.target.in_form();
                let mut res_rx = client.results();
                let state = self.state.clone();
                let partial_guard = self.partial_guard.clone();
                tokio::spawn(async move {
                    loop {
                        match res_rx.recv().await {
                            Ok(res) => {
                                if let Some(err) = res.error {
                                    if form_answer {
                                        state.push_log("❌ 填表语音识别出错".to_string());
                                    } else {
                                        state.push_log(format!("❌ ASR 错误: {err}"));
                                    }
                                } else if !res.text.is_empty() {
                                    // Streaming finals may be fragments of a private
                                    // note. Keep copyable diagnostics free of content.
                                    if res.is_final && !form_answer {
                                        let parsed =
                                            Draft::parse_with(&res.text, str::to_owned, &commands);
                                        let event = if parsed.hold {
                                            "🎤 收到纸条口令"
                                        } else if parsed.task.is_some() {
                                            "🎤 收到本机任务口令"
                                        } else {
                                            "🎤 已收到识别结果"
                                        };
                                        state.push_log(event.to_string());
                                    }
                                    let guard = partial_guard.lock().unwrap();
                                    if *guard == session_id {
                                        state.set_partial_text(res.text);
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                debug!(skipped, "ASR result log listener lagged");
                                continue;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                });

                let should_stop_now = (self.mode == "hold" && self.hold_released)
                    || self.stop_after_connect;
                self.stop_after_connect = false;
                if should_stop_now {
                    self.start_stop_delay(internal_tx).await;
                }
            }
            InternalEvent::AsrConnectFailed {
                session_id,
                session_gen,
                detail,
                was_canceled,
            } => {
                let matches = self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.session_id == session_id && a.session_gen == session_gen);
                if !matches {
                    return;
                }
                if let Some(detached) = self.detach_active() {
                    if !was_canceled
                        && let Some(backup_cfg) = self.cfg.resolve_backup_asr_provider()
                    {
                        self.spawn_connect_failover(
                            detached,
                            detail,
                            backup_cfg,
                            internal_tx.clone(),
                        )
                        .await;
                        return;
                    }
                    detached.audio_stop.cancel();
                    tokio::spawn(async move {
                        let _ = detached.audio_pump.await;
                    });
                }
                if !was_canceled {
                    self.state.push_log(format!("❌ {detail}"));
                    self.publish_error(detail, session_id, internal_tx).await;
                } else {
                    self.clear_partial_if_session(session_id);
                    self.publish_status().await;
                }
            }
            InternalEvent::StopDelayFired { session_gen } => {
                let matches = self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.session_gen == session_gen && a.stopping);
                if !matches {
                    return;
                }
                if let Some(detached) = self.detach_active() {
                    self.spawn_finish(detached, internal_tx.clone()).await;
                }
            }
            InternalEvent::ErrorExpired { error_gen } => {
                if self.error_gen == error_gen && self.last_error.is_some() {
                    self.clear_error();
                    self.publish_status().await;
                }
            }
            InternalEvent::FinishCompleted {
                session_id,
                timeout_error,
                clear_error,
            } => {
                let was_canceled = self.ledger.lock().unwrap().finish_done(session_id);
                self.clear_partial_if_session(session_id);
                if !was_canceled
                    && let Some(err_detail) = timeout_error
                {
                    self.state.push_log(format!("⚠️ {err_detail}"));
                    if self.active.is_some() {
                        self.publish_status().await;
                    } else {
                        self.publish_error(err_detail, session_id, internal_tx)
                            .await;
                    }
                } else {
                    if !was_canceled && clear_error {
                        self.clear_error();
                    }
                    self.publish_status().await;
                }
            }
        }
    }

    fn is_provider_streaming(&self, provider_cfg: &AsrProviderConfig) -> bool {
        is_provider_streaming(self.asr_registry.as_ref(), provider_cfg)
    }

    async fn start_recording(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        if self.active.is_some() {
            return;
        }
        let Some(provider_cfg) = self.cfg.resolve_active_asr_provider() else {
            self.next_session_id += 1;
            let sid = self.next_session_id;
            self.state.push_log("❌ 未配置语音引擎 (ASR)".to_string());
            self.publish_error("未配置语音引擎 (ASR)".to_string(), sid, internal_tx)
                .await;
            return;
        };
        let is_streaming = self.is_provider_streaming(&provider_cfg);
        // A clear or edit while waiting on the recorder or the Shell must
        // invalidate this session's learning, even before the project is known.
        let epoch = self.state.memory_epoch();
        let (target, session_cancel) = self.state.desk.recording_target();

        let device = if self.cfg.voice.device.is_empty() {
            None
        } else {
            Some(self.cfg.voice.device.as_str())
        };
        let recorder = match self.recorder_factory.start(device, self.cfg.voice.gain) {
            Ok(rec) => rec,
            Err(err) => {
                self.next_session_id += 1;
                let sid = self.next_session_id;
                let msg = format!("录音启动失败: {}", short_error(&err.to_string()));
                self.state.push_log(format!("❌ {msg}"));
                self.publish_error(msg, sid, internal_tx).await;
                return;
            }
        };

        let backend = recorder.backend_name().to_string();
        self.state.push_log(format!(
            "🎤 开始录音... (后端: {backend}, ASR: {})",
            provider_cfg.name
        ));

        self.clear_error();
        self.stop_after_connect = false;
        self.next_session_id += 1;
        self.next_session_gen += 1;
        let session_id = self.next_session_id;
        let session_gen = self.next_session_gen;
        self.begin_partial_session(session_id);

        let audio_stop = session_cancel.child_token();
        let (asr_tx, asr_rx) = oneshot::channel();
        let record_failover = self.cfg.resolve_backup_asr_provider().is_some();
        let audio_pump = tokio::spawn(run_audio_pump(
            recorder,
            asr_rx,
            audio_stop.clone(),
            session_cancel.clone(),
            record_failover,
        ));

        let voice = &self.cfg.voice;
        let hint = if !target.in_form()
            && voice.enabled
            && voice.resay
            && voice.project_memory
            && voice.pinned_project.trim().is_empty()
        {
            tokio::time::timeout(
                Duration::from_millis(85),
                self.output_dispatcher.project_hint(),
            )
            .await
            .unwrap_or_default()
        } else {
            Default::default()
        };
        let project = if target.in_form() {
            Default::default()
        } else {
            self.state.start_project(voice, hint, epoch)
        };
        let recent_turns = self
            .cfg
            .voice
            .recent_context_turns
            .clamp(0, crate::MAX_RECENT_CONTEXT_TURNS) as usize;
        let common = AsrCommon {
            language: if self.cfg.voice.language.is_empty() {
                "zh-CN".to_string()
            } else {
                self.cfg.voice.language.clone()
            },
            hotwords: self.cfg.voice.hotwords.clone(),
            enable_ddc: self.cfg.voice.enable_ddc,
            context_prompt: self.cfg.voice.context_prompt.clone(),
            recent_context: if recent_turns > 0 && project.name.is_empty() && !target.in_form() {
                self.state.recent_transcriptions(recent_turns)
            } else {
                Vec::new()
            },
        };

        self.active = Some(ActiveSession {
            route: Route { project, target },
            commands: Arc::new(self.cfg.voice.commands.active().into_owned()),
            session_id,
            session_gen,
            started_at: Instant::now(),
            provider_name: provider_cfg.name.clone(),
            common: common.clone(),
            is_streaming,
            auto_submit: self.auto_submit,
            stopped_us: None,
            user_stopped: false,
            stopping: false,
            stop_at: None,
            stop_timer: None,
            asr_client: None,
            session_cancel: session_cancel.clone(),
            audio_stop,
            asr_tx: Some(asr_tx),
            audio_pump,
        });
        self.publish_status().await;

        let registry = self.asr_registry.clone();
        let tx = internal_tx.clone();
        tokio::spawn(async move {
            struct ConnectCompletionGuard {
                tx: mpsc::UnboundedSender<InternalEvent>,
                session_id: u64,
                session_gen: u64,
                session_cancel: CancellationToken,
                sent: bool,
            }

            impl Drop for ConnectCompletionGuard {
                fn drop(&mut self) {
                    if !self.sent {
                        let _ = self.tx.send(InternalEvent::AsrConnectFailed {
                            session_id: self.session_id,
                            session_gen: self.session_gen,
                            detail: "ASR 连接任务异常中止，请查看 /tmp/koe.log".to_string(),
                            was_canceled: self.session_cancel.is_cancelled(),
                        });
                    }
                }
            }

            let mut guard = ConnectCompletionGuard {
                tx: tx.clone(),
                session_id,
                session_gen,
                session_cancel: session_cancel.clone(),
                sent: false,
            };

            let client = match registry.create(
                &provider_cfg.provider_type,
                common,
                provider_cfg.to_cfg_map(),
            ) {
                Ok(c) => c,
                Err(err) => {
                    guard.sent = true;
                    let _ = tx.send(InternalEvent::AsrConnectFailed {
                        session_id,
                        session_gen,
                        detail: format!("ASR 创建失败: {}", short_error(&err.to_string())),
                        was_canceled: session_cancel.is_cancelled(),
                    });
                    return;
                }
            };

            let connect_res = tokio::select! {
                biased;
                _ = session_cancel.cancelled() => {
                    guard.sent = true;
                    let _ = tx.send(InternalEvent::AsrConnectFailed {
                        session_id,
                        session_gen,
                        detail: "canceled".to_string(),
                        was_canceled: true,
                    });
                    return;
                }
                res = tokio::time::timeout(ASR_CONNECT_TIMEOUT, client.connect()) => match res {
                    Ok(inner) => inner,
                    Err(_) => Err(crate::AsrError::Timeout("ASR 连接超时".to_string())),
                },
            };

            guard.sent = true;
            match connect_res {
                Ok(()) => {
                    let _ = tx.send(InternalEvent::AsrConnected {
                        session_id,
                        session_gen,
                        client,
                    });
                }
                Err(err) => {
                    let _ = tx.send(InternalEvent::AsrConnectFailed {
                        session_id,
                        session_gen,
                        detail: format!(
                            "ASR 连接失败: {}",
                            asr_connect_error_detail(&err.to_string())
                        ),
                        was_canceled: session_cancel.is_cancelled(),
                    });
                }
            }
        });
    }

    async fn start_stop_delay(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.stopping {
            return;
        }
        self.hold_released = false;
        active.stopping = true;
        active.user_stopped = true;
        let delay = Duration::from_millis(self.stop_delay_ms);
        active.stop_at = Some(Instant::now() + delay);

        let session_gen = active.session_gen;
        let tx = internal_tx.clone();
        let timer = tokio::spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let _ = tx.send(InternalEvent::StopDelayFired { session_gen });
        });
        active.stop_timer = Some(timer);

        self.state
            .push_log(format!("🎤 即将停止... ({}ms 缓冲)", self.stop_delay_ms));
        self.publish_status().await;
    }

    async fn cancel_stop_delay(&mut self) {
        if let Some(active) = &mut self.active {
            if let Some(timer) = active.stop_timer.take() {
                timer.abort();
            }
            if active.stopping {
                self.state.push_log("🎤 继续录音".to_string());
            }
            active.stopping = false;
            active.user_stopped = false;
            active.stopped_us = None;
            active.stop_at = None;
        }
        self.hold_released = false;
        self.publish_status().await;
    }

    async fn restart_recording(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        if let Some(detached) = self.detach_active() {
            self.spawn_finish(detached, internal_tx.clone()).await;
        }
        self.start_recording(internal_tx).await;
    }

    async fn cancel_recording(&mut self) {
        let detached = self.detach_active();
        let had_error = self.last_error.is_some();
        let had_pending = self.ledger.lock().unwrap().cancel_all_finishing();
        self.clear_error();
        self.clear_partial_any();
        self.publish_status().await;

        if let Some(session) = detached {
            self.discard_recording(session);
        } else if had_pending {
            self.state.push_log("🎤 已取消等待识别结果".to_string());
        } else if had_error {
            self.state.push_log("⚠️ 已关闭错误状态".to_string());
        }
    }

    fn discard_recording(&self, session: DetachedSession) {
        session.session_cancel.cancel();
        let close_timeout = self.timeouts.close_client;
        tokio::spawn(async move {
            let _ = session.audio_pump.await;
            if let Some(client) = session.asr_client {
                let _ = tokio::time::timeout(close_timeout, client.close()).await;
            }
        });
        self.state.push_log("🎤 已取消本次录音".to_string());
    }

    async fn retry_last_error(&mut self, internal_tx: &mpsc::UnboundedSender<InternalEvent>) {
        let pending = self.ledger.lock().unwrap().active_pending_count();
        if self.active.is_some() || pending > 0 || self.last_error.is_none() {
            return;
        }
        if let Some(until) = self.error_until
            && Instant::now() >= until
        {
            self.clear_error();
            self.publish_status().await;
            return;
        }
        self.clear_error();
        self.publish_status().await;
        self.start_recording(internal_tx).await;
    }

    fn detach_active(&mut self) -> Option<DetachedSession> {
        let mut active = self.active.take()?;
        if let Some(timer) = active.stop_timer.take() {
            timer.abort();
        }
        self.hold_released = false;
        self.stop_after_connect = false;
        Some(DetachedSession {
            route: active.route,
            commands: active.commands,
            session_id: active.session_id,
            started_at: active.started_at,
            provider_name: active.provider_name,
            common: active.common,
            is_streaming: active.is_streaming,
            auto_submit: active.auto_submit,
            stopped_us: active.stopped_us,
            user_stopped: active.user_stopped,
            asr_client: active.asr_client,
            session_cancel: active.session_cancel,
            audio_stop: active.audio_stop,
            audio_pump: active.audio_pump,
        })
    }

    async fn spawn_connect_failover(
        &mut self,
        session: DetachedSession,
        primary_detail: String,
        backup_cfg: AsrProviderConfig,
        internal_tx: mpsc::UnboundedSender<InternalEvent>,
    ) {
        self.ledger
            .lock()
            .unwrap()
            .track_finish(session.session_id, &session.session_cancel);
        self.publish_status().await;

        let ctx = FailoverContext {
            route: session.route,
            commands: session.commands,
            state: self.state.clone(),
            registry: self.asr_registry.clone(),
            output: self.output_dispatcher.clone(),
            ledger: self.ledger.clone(),
            cancel: session.session_cancel,
            timeouts: self.timeouts,
            tidy_text: self.cfg.voice.tidy_text,
            hotwords: self.cfg.voice.hotwords.clone(),
            replacements: self.cfg.voice.replacements.clone(),
            common: session.common,
            primary_name: session.provider_name,
            backup_cfg,
            session_id: session.session_id,
            started_at: session.started_at,
            stopped_us: session.stopped_us,
            auto_submit: session.auto_submit,
        };

        tokio::spawn(async move {
            session.audio_stop.cancel();
            let recorded_pcm = match session.audio_pump.await {
                Ok(Ok(out)) => out.recorded_pcm,
                Ok(Err(err)) => {
                    warn!("recorder stop error during connect failover: {err}");
                    Vec::new()
                }
                Err(err) => {
                    warn!("audio pump join error during connect failover: {err}");
                    Vec::new()
                }
            };

            let (timeout_error, clear_error) = if ctx.ledger.lock().unwrap().is_canceled(ctx.session_id)
            {
                (None, false)
            } else if recorded_pcm.is_empty() {
                (Some(primary_detail), false)
            } else {
                match run_backup_failover(ctx, &primary_detail, recorded_pcm).await {
                    Ok(()) => (None, true),
                    Err(combined) => (Some(combined), false),
                }
            };

            let _ = internal_tx.send(InternalEvent::FinishCompleted {
                session_id: session.session_id,
                timeout_error,
                clear_error,
            });
        });
    }

    async fn spawn_finish(
        &mut self,
        session: DetachedSession,
        internal_tx: mpsc::UnboundedSender<InternalEvent>,
    ) {
        self.ledger
            .lock()
            .unwrap()
            .track_finish(session.session_id, &session.session_cancel);
        self.publish_status().await;

        let state = self.state.clone();
        let registry = self.asr_registry.clone();
        let output = self.output_dispatcher.clone();
        let ledger = self.ledger.clone();
        let timeouts = self.timeouts;
        let tidy_text = self.cfg.voice.tidy_text;
        let hotwords = self.cfg.voice.hotwords.clone();
        let replacements = self.cfg.voice.replacements.clone();
        let backup_cfg = self.cfg.resolve_backup_asr_provider();

        tokio::spawn(async move {
            state.push_log("🎤 停止录音".to_string());
            if session.asr_client.is_none() {
                session.session_cancel.cancel();
            }
            session.audio_stop.cancel();

            debug!(session_id = session.session_id, "finish: stopping recorder");
            let AudioPumpOutput {
                remaining,
                recorded_pcm,
            } = match session.audio_pump.await {
                Ok(Ok(out)) => out,
                Ok(Err(err)) => {
                    warn!("recorder stop error: {err}");
                    AudioPumpOutput {
                        remaining: Vec::new(),
                        recorded_pcm: Vec::new(),
                    }
                }
                Err(err) => {
                    warn!("audio pump join error: {err}");
                    AudioPumpOutput {
                        remaining: Vec::new(),
                        recorded_pcm: Vec::new(),
                    }
                }
            };
            debug!(
                session_id = session.session_id,
                remaining_bytes = remaining.len(),
                recorded_bytes = recorded_pcm.len(),
                "finish: recorder stopped"
            );

            let mut timeout_error = None;
            let mut clear_error = false;
            if let Some(client) = session.asr_client {
                let mut primary_failure: Option<String> = None;
                let mut skip_wait_final = false;
                let mut received_final = false;
                debug!(
                    session_id = session.session_id,
                    bytes = remaining.len(),
                    "finish: sending final audio"
                );
                if !ledger.lock().unwrap().is_canceled(session.session_id) {
                    tokio::select! {
                        biased;
                        _ = session.session_cancel.cancelled() => {
                            debug!(session_id = session.session_id, "finish: canceled while sending final audio");
                        }
                        send_res = tokio::time::timeout(
                            timeouts.send_final,
                            client.send_audio(&remaining, true),
                        ) => {
                            match send_res {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    warn!("send final audio failed: {err}");
                                    if backup_cfg.is_some()
                                        || matches!(
                                            err,
                                            AsrError::Network(_)
                                                | AsrError::Closed
                                                | AsrError::Timeout(_)
                                        )
                                    {
                                        skip_wait_final = true;
                                    }
                                    primary_failure = Some(short_error(&err.to_string()));
                                }
                                Err(_) => {
                                    warn!("send final audio timed out");
                                    let msg = format!(
                                        "发送尾帧超时 (>{}s)",
                                        timeouts.send_final.as_secs()
                                    );
                                    timeout_error = Some(msg.clone());
                                    primary_failure = Some(msg);
                                    skip_wait_final = true;
                                }
                            }
                        }
                    }
                }

                let wait_timeout = if session.is_streaming {
                    timeouts.wait_final
                } else {
                    timeouts.wait_final_batch
                };
                if skip_wait_final {
                    debug!(
                        session_id = session.session_id,
                        "finish: skipping wait_final after send_final failure"
                    );
                } else {
                    debug!(
                        session_id = session.session_id,
                        is_streaming = session.is_streaming,
                        wait_timeout_secs = wait_timeout.as_secs(),
                        "finish: waiting ASR final"
                    );
                    if !ledger.lock().unwrap().is_canceled(session.session_id) {
                        tokio::select! {
                            biased;
                            _ = session.session_cancel.cancelled() => {
                                debug!(session_id = session.session_id, "finish: canceled while waiting ASR final");
                            }
                            wait_res = tokio::time::timeout(wait_timeout, client.wait_final()) => {
                                match wait_res {
                                    Ok(Ok(())) => {
                                        received_final = true;
                                        debug!(session_id = session.session_id, "finish: ASR final received");
                                    }
                                    Ok(Err(err)) => {
                                        debug!(session_id = session.session_id, "finish: ASR ended with {err}");
                                        if primary_failure.is_none() {
                                            primary_failure = Some(short_error(&err.to_string()));
                                        }
                                    }
                                    Err(_) => {
                                        if !ledger.lock().unwrap().is_canceled(session.session_id) {
                                            let msg = format!(
                                                "识别超时: 等待 ASR final 超过 {}s",
                                                wait_timeout.as_secs()
                                            );
                                            timeout_error = Some(msg.clone());
                                            primary_failure = Some(msg);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let is_canceled = ledger.lock().unwrap().is_canceled(session.session_id);
                let (text, evidence) = if is_canceled {
                    Default::default()
                } else {
                    let raw_text = client.last_text();
                    prepare_with_commands(
                        &state,
                        &session.commands,
                        &session.route,
                        &raw_text,
                        received_final,
                        tidy_text,
                        &hotwords,
                        &replacements,
                    )
                };

                debug!(
                    session_id = session.session_id,
                    "finish: closing ASR client"
                );
                match tokio::time::timeout(timeouts.close_client, client.close()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => debug!("close ASR client error: {err}"),
                    Err(_) => warn!("close ASR client timed out"),
                }

                if !is_canceled && session.user_stopped {
                    if !text.is_empty() {
                        deliver_transcription(
                            &state,
                            &output,
                            &ledger,
                            session.session_id,
                            session.started_at,
                            &session.provider_name,
                            session.auto_submit,
                            session.stopped_us,
                            text,
                            evidence,
                        );
                    } else if let Some(backup_cfg) = backup_cfg
                        && let Some(primary_reason) = primary_failure
                        && !recorded_pcm.is_empty()
                    {
                        let ctx = FailoverContext {
                            route: session.route,
                            commands: session.commands,
                            state: state.clone(),
                            registry,
                            output,
                            ledger: ledger.clone(),
                            cancel: session.session_cancel.clone(),
                            timeouts,
                            tidy_text,
                            hotwords,
                            replacements,
                            common: session.common,
                            primary_name: session.provider_name,
                            backup_cfg,
                            session_id: session.session_id,
                            started_at: session.started_at,
                            stopped_us: session.stopped_us,
                            auto_submit: session.auto_submit,
                        };
                        match run_backup_failover(ctx, &primary_reason, recorded_pcm).await {
                            Ok(()) => {
                                timeout_error = None;
                                clear_error = true;
                            }
                            Err(combined) => {
                                timeout_error = Some(combined);
                            }
                        }
                    }
                }
            }

            let _ = internal_tx.send(InternalEvent::FinishCompleted {
                session_id: session.session_id,
                timeout_error,
                clear_error,
            });
        });
    }

    async fn publish_error(
        &mut self,
        detail: String,
        session_id: u64,
        internal_tx: &mpsc::UnboundedSender<InternalEvent>,
    ) {
        if let Some(old) = self.error_timer.take() {
            old.abort();
        }
        self.error_gen += 1;
        let error_gen = self.error_gen;
        let hold = self.timeouts.error_hold;
        let until = Instant::now() + hold;
        self.last_error = Some(detail.clone());
        self.error_until = Some(until);

        let tx = internal_tx.clone();
        self.error_timer = Some(tokio::spawn(async move {
            tokio::time::sleep(hold).await;
            let _ = tx.send(InternalEvent::ErrorExpired { error_gen });
        }));

        self.clear_partial_any();
        let pending = self.ledger.lock().unwrap().active_pending_count();
        self.state.update_status(|s| {
            s.state = VoiceState::Error;
            s.detail = detail;
            s.recording = false;
            s.stopping = false;
            s.stop_at = None;
            s.error_until = Some(until);
            s.session_id = session_id;
            s.pending_finishes = pending;
        });
        self.sync_transient_hotkeys(true, true).await;
    }

    fn clear_error(&mut self) {
        if let Some(timer) = self.error_timer.take() {
            timer.abort();
        }
        self.last_error = None;
        self.error_until = None;
    }

    async fn publish_status(&mut self) {
        let pending = self.ledger.lock().unwrap().active_pending_count();
        let now = Instant::now();
        let error_active = self
            .last_error
            .is_some()
            && self.error_until.is_some_and(|until| now < until);

        let (state, detail, recording, stopping, stop_at, session_id) = match &self.active {
            Some(active) if active.stopping => (
                VoiceState::StoppingDelayed,
                "等待停止延迟".to_string(),
                true,
                true,
                active.stop_at,
                active.session_id,
            ),
            Some(active) if active.asr_client.is_none() => (
                VoiceState::Connecting,
                "录音中，正在连接 ASR".to_string(),
                true,
                false,
                None,
                active.session_id,
            ),
            Some(active) => (
                VoiceState::Recording,
                "录音中".to_string(),
                true,
                false,
                None,
                active.session_id,
            ),
            None if pending > 0 => (
                VoiceState::Stopping,
                "正在停止并等待识别结果".to_string(),
                false,
                true,
                None,
                self.next_session_id,
            ),
            None if error_active => (
                VoiceState::Error,
                self.last_error.clone().unwrap_or_default(),
                false,
                false,
                None,
                self.next_session_id,
            ),
            None => (
                VoiceState::Idle,
                "等待热键".to_string(),
                false,
                false,
                None,
                self.next_session_id,
            ),
        };

        let error_until = self.error_until;
        self.state.update_status(|s| {
            s.state = state;
            s.detail = detail;
            s.recording = recording;
            s.stopping = stopping;
            s.stop_at = stop_at;
            s.error_until = error_until;
            s.session_id = session_id;
            s.pending_finishes = pending;
        });

        let need_cancel = state != VoiceState::Idle;
        let need_retry = state == VoiceState::Error;
        self.sync_transient_hotkeys(need_cancel, need_retry).await;
    }

    async fn sync_transient_hotkeys(&mut self, need_cancel: bool, need_retry: bool) {
        if need_cancel && !self.cancel_registered {
            if self.hotkey_registrar.register(CANCEL_COMBO).await.is_ok() {
                self.cancel_registered = true;
            }
        } else if !need_cancel && self.cancel_registered {
            let _ = self.hotkey_registrar.unregister(CANCEL_COMBO).await;
            self.cancel_registered = false;
        }

        if need_retry && !self.retry_registered {
            if self.hotkey_registrar.register(RETRY_COMBO).await.is_ok() {
                self.retry_registered = true;
            }
        } else if !need_retry && self.retry_registered {
            let _ = self.hotkey_registrar.unregister(RETRY_COMBO).await;
            self.retry_registered = false;
        }
    }

    fn begin_partial_session(&self, session_id: u64) {
        let mut guard = self.partial_guard.lock().unwrap();
        *guard = session_id;
        self.state.set_partial_text(String::new());
    }

    fn clear_partial_if_session(&self, session_id: u64) {
        let mut guard = self.partial_guard.lock().unwrap();
        if *guard == session_id {
            *guard = 0;
            self.state.set_partial_text(String::new());
        }
    }

    fn clear_partial_any(&self) {
        let mut guard = self.partial_guard.lock().unwrap();
        *guard = 0;
        self.state.set_partial_text(String::new());
    }

    async fn shutdown_cleanup(&mut self) {
        self.clear_error();
        self.clear_partial_any();
        self.ledger.lock().unwrap().cancel_all_finishing();
        if let Some(session) = self.detach_active() {
            session.session_cancel.cancel();
            session.audio_stop.cancel();
            let _ = session.audio_pump.await;
            if let Some(client) = session.asr_client {
                let _ = tokio::time::timeout(self.timeouts.close_client, client.close()).await;
            }
        }
        self.sync_transient_hotkeys(false, false).await;
        if let Some(combo) = self.voice_combo.take() {
            let _ = self.hotkey_registrar.unregister(combo).await;
        }
    }
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[allow(clippy::too_many_arguments)]
fn prepare_with_commands(
    state: &AppState,
    commands: &CommandSet,
    route: &Route,
    raw: &str,
    received_final: bool,
    tidy: bool,
    words: &[String],
    rules: &[TextReplacement],
) -> (Draft, crate::resay::Evidence) {
    if !state.desk.current(route.target) {
        return Default::default();
    }
    if route.target.in_form() {
        if !received_final || raw.trim().is_empty() {
            return Default::default();
        }
        let (answer, literal) = commands.answer(raw);
        return (
            Draft::answer(answer, literal, route.target),
            Default::default(),
        );
    }
    let project = &route.project;
    // On a failed wait_final some engines retain a provisional hypothesis.
    // Keep the existing recovery path, without acting on commands or learning.
    if !received_final {
        let mut draft = format_with_commands(raw, tidy, words, rules, commands);
        draft.target = route.target;
        if draft.task.is_some()
            || draft.requires_shell()
            || crate::rewind::correct_times_with(raw, commands).1.is_some()
            || state.resay_in(raw, commands, project).hint().is_some()
        {
            return Default::default();
        }
        let mut evidence = crate::resay::Evidence::default();
        evidence.restrict(project, false);
        return (draft, evidence);
    }
    let mut corrected = state.resay_in(raw, commands, project);
    let mut draft = format_with_commands(&corrected.text, tidy, words, rules, commands);
    draft.target = route.target;
    corrected
        .evidence
        .restrict(project, !draft.requires_shell() && draft.task.is_none());
    corrected.evidence.retain_delivered(
        &corrected.text,
        draft.parts.first().map(String::as_str).unwrap_or_default(),
    );
    (draft, corrected.evidence)
}

fn format_with_commands(
    raw_text: &str,
    tidy_text: bool,
    hotwords: &[String],
    replacements: &[TextReplacement],
    commands: &CommandSet,
) -> Draft {
    let (spoken_text, _) = crate::rewind::correct_times_with(raw_text, commands);
    let format = |spoken: &str| {
        let text = if tidy_text {
            crate::tidy_transcription(spoken, hotwords)
        } else {
            spoken.to_string()
        };
        if replacements.is_empty() {
            text
        } else {
            crate::apply_text_replacements(&text, replacements)
        }
    };
    Draft::parse_with(&spoken_text, format, commands)
}

#[allow(clippy::too_many_arguments)]
fn deliver_transcription(
    state: &Arc<AppState>,
    output: &Arc<dyn OutputDispatcher>,
    ledger: &Arc<Mutex<SessionLedger>>,
    session_id: u64,
    started_at: Instant,
    provider_name: &str,
    auto_submit: bool,
    stopped_us: Option<u64>,
    draft: Draft,
    evidence: crate::resay::Evidence,
) {
    if !draft.is_empty()
        && state.desk.current(draft.target)
        && ledger.lock().unwrap().claim_output(session_id)
    {
        if let Some(task) = draft.task {
            if stopped_us.is_some()
                && !state.desk.deliver(crate::forms::Request {
                    task,
                    text: draft.history(),
                    target: draft.target,
                })
            {
                state.push_log("本机草稿页面不可用，未向原窗口发送文字。".into());
            }
            return;
        }
        let local_only = evidence.local_only();
        if draft.requires_shell() {
            let Some(stopped_us) = stopped_us else {
                // The primary connection may have failed before the user stopped.
                return;
            };
            let cfg = state.current_config();
            let options = PreviewOptions {
                stopped_us,
                auto_submit,
                history_enabled: cfg.clipboard.enabled,
                top: cfg.app.capsule_position == "top-center",
            };
            let state = state.clone();
            let output = output.clone();
            let provider = provider_name.to_owned();
            let elapsed = started_at.elapsed();
            tokio::spawn(async move {
                match output.submit_preview(&draft, options).await {
                    // A held thought belongs only to this Shell session, never
                    // to the transcription history or the next ASR context.
                    Ok(true) if draft.hold => state.push_log("已暂存灵感纸条".into()),
                    Ok(false) | Err(_) if draft.hold => {
                        state.push_log("未暂存纸条，请检查桌面扩展或纸条容量".into())
                    }
                    Ok(true) => {
                        let text = draft.history();
                        state.record_transcription_stats(&draft.parts.concat(), elapsed);
                        state.emit_transcription(TranscriptionEvent {
                            local_only,
                            text,
                            provider,
                            duration_secs: elapsed.as_secs_f64(),
                        });
                    }
                    Ok(false) => state.push_log("已取消剪贴板预览".into()),
                    Err(_) => {
                        state.push_log("未能交付剪贴板预览，请检查 Koe 桌面扩展和目标窗口".into())
                    }
                }
            });
            return;
        }
        let text = draft.history();
        let elapsed = started_at.elapsed();
        state.record_transcription_stats(&text, elapsed);
        state.emit_transcription(TranscriptionEvent {
            local_only,
            text: text.clone(),
            provider: provider_name.to_string(),
            duration_secs: elapsed.as_secs_f64(),
        });

        let out = output.clone();
        let st = state.clone();
        tokio::spawn(async move {
            if auto_submit {
                match out.paste_autotype(&text).await {
                    Ok(()) => {
                        st.accept_resay(evidence);
                        st.push_log("📋 已复制到剪贴板".to_string());
                        st.push_log("✅ 已上屏".to_string());
                    }
                    Err(err) => {
                        st.push_log(format!("❌ 上屏失败: {err}"));
                    }
                }
            } else {
                match out.copy_clipboard(&text).await {
                    Ok(()) => {
                        st.accept_resay(evidence);
                        st.push_log("📋 已复制到剪贴板".to_string());
                    }
                    Err(err) => st.push_log(format!("❌ 复制到剪贴板失败: {err}")),
                }
            }
        });
    }
}

struct FailoverContext {
    route: Route,
    commands: Arc<CommandSet>,
    state: Arc<AppState>,
    registry: Arc<dyn AsrRegistry>,
    output: Arc<dyn OutputDispatcher>,
    ledger: Arc<Mutex<SessionLedger>>,
    cancel: CancellationToken,
    timeouts: VoiceTimeouts,
    tidy_text: bool,
    hotwords: Vec<String>,
    replacements: Vec<TextReplacement>,
    common: AsrCommon,
    primary_name: String,
    backup_cfg: AsrProviderConfig,
    session_id: u64,
    started_at: Instant,
    stopped_us: Option<u64>,
    auto_submit: bool,
}

fn is_provider_streaming(registry: &dyn AsrRegistry, provider_cfg: &AsrProviderConfig) -> bool {
    if provider_cfg.provider_type == "custom-command" {
        return provider_cfg.mode.trim() == "pcm_stream";
    }
    registry
        .all_meta()
        .get(&provider_cfg.provider_type)
        .is_none_or(|meta| meta.is_streaming)
}

async fn run_backup_failover(
    ctx: FailoverContext,
    primary_reason: &str,
    mut recorded_pcm: Vec<u8>,
) -> Result<(), String> {
    if ctx.ledger.lock().unwrap().is_canceled(ctx.session_id) {
        return Ok(());
    }
    let backup_name = ctx.backup_cfg.name.clone();
    let combined_err = |backup_reason: &str| {
        format!(
            "主引擎 ({}) 失败：{}；备用引擎 ({}) 也失败：{}",
            ctx.primary_name,
            short_error(primary_reason),
            backup_name,
            short_error(backup_reason)
        )
    };

    if recorded_pcm.len() % 2 == 1 {
        recorded_pcm.pop();
    }
    if recorded_pcm.is_empty() {
        return Err(combined_err("已录音频为空"));
    }

    let backup_is_streaming = is_provider_streaming(ctx.registry.as_ref(), &ctx.backup_cfg);

    ctx.state.push_log(format!(
        "主引擎 ({}) 失败，正在用已录音频自动回退到备用引擎 ({})...",
        ctx.primary_name, backup_name
    ));

    let backup_client = match ctx.registry.create(
        &ctx.backup_cfg.provider_type,
        ctx.common,
        ctx.backup_cfg.to_cfg_map(),
    ) {
        Ok(c) => c,
        Err(err) => return Err(combined_err(&format!("创建失败: {err}"))),
    };

    let close_backup = |client: Arc<dyn AsrClient>| async move {
        match tokio::time::timeout(ctx.timeouts.close_client, client.close()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => debug!("close backup ASR client error: {err}"),
            Err(_) => warn!("close backup ASR client timed out"),
        }
    };

    let connect_outcome = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => {
            close_backup(backup_client).await;
            return Ok(());
        }
        res = tokio::time::timeout(ASR_CONNECT_TIMEOUT, backup_client.connect()) => match res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(format!("连接失败: {}", asr_connect_error_detail(&err.to_string()))),
            Err(_) => Err("连接超时".to_string()),
        },
    };
    if let Err(reason) = connect_outcome {
        close_backup(backup_client).await;
        return Err(combined_err(&reason));
    }

    let send_outcome = if backup_is_streaming {
        let overall_timeout = ctx.timeouts.wait_final_batch.max(ctx.timeouts.send_final);
        let deadline = tokio::time::Instant::now() + overall_timeout;
        let chunks: Vec<&[u8]> = recorded_pcm.chunks(FAILOVER_STREAM_CHUNK_BYTES).collect();
        let last_idx = chunks.len().saturating_sub(1);
        let mut outcome = Ok(());
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                outcome = Err(format!("发送音频总超时 (>{}s)", overall_timeout.as_secs()));
                break;
            }
            let chunk_timeout = ctx.timeouts.send_final.min(remaining);
            let is_last = idx == last_idx;
            let res = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => {
                    close_backup(backup_client).await;
                    return Ok(());
                }
                res = tokio::time::timeout(chunk_timeout, backup_client.send_audio(chunk, is_last)) => match res {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(err)) => Err(format!("发送音频失败: {err}")),
                    Err(_) => Err(format!("发送音频超时 (>{}s)", chunk_timeout.as_secs())),
                },
            };
            if let Err(reason) = res {
                outcome = Err(reason);
                break;
            }
        }
        outcome
    } else {
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                close_backup(backup_client).await;
                return Ok(());
            }
            res = tokio::time::timeout(ctx.timeouts.send_final, backup_client.send_audio(&recorded_pcm, true)) => match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(format!("发送音频失败: {err}")),
                Err(_) => Err(format!("发送音频超时 (>{}s)", ctx.timeouts.send_final.as_secs())),
            },
        }
    };
    if let Err(reason) = send_outcome {
        close_backup(backup_client).await;
        return Err(combined_err(&reason));
    }

    let wait_outcome = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => {
            close_backup(backup_client).await;
            return Ok(());
        }
        res = tokio::time::timeout(ctx.timeouts.wait_final_batch, backup_client.wait_final()) => match res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(format!("识别失败: {err}")),
            Err(_) => Err(format!("识别超时 (>{}s)", ctx.timeouts.wait_final_batch.as_secs())),
        },
    };
    if let Err(reason) = wait_outcome {
        close_backup(backup_client).await;
        return Err(combined_err(&reason));
    }

    if ctx.ledger.lock().unwrap().is_canceled(ctx.session_id) {
        close_backup(backup_client).await;
        return Ok(());
    }

    let raw_text = backup_client.last_text();
    let (text, evidence) = prepare_with_commands(
        &ctx.state,
        &ctx.commands,
        &ctx.route,
        &raw_text,
        true,
        ctx.tidy_text,
        &ctx.hotwords,
        &ctx.replacements,
    );
    close_backup(backup_client).await;

    if text.is_empty() {
        return Err(combined_err("返回空结果"));
    }

    deliver_transcription(
        &ctx.state,
        &ctx.output,
        &ctx.ledger,
        ctx.session_id,
        ctx.started_at,
        &backup_name,
        ctx.auto_submit,
        ctx.stopped_us,
        text,
        evidence,
    );
    Ok(())
}

fn append_bounded_pcm16(buf: &mut Vec<u8>, chunk: &[u8]) {
    let avail = MAX_FAILOVER_AUDIO_BYTES.saturating_sub(buf.len()) & !1;
    if avail > 0 && !chunk.is_empty() {
        let take = chunk.len().min(avail);
        buf.extend_from_slice(&chunk[..take]);
    }
}

async fn run_audio_pump(
    mut recorder: Box<dyn AudioRecorder>,
    mut asr_rx: oneshot::Receiver<Arc<dyn AsrClient>>,
    stop: CancellationToken,
    cancel: CancellationToken,
    record_failover: bool,
) -> std::io::Result<AudioPumpOutput> {
    let mut client: Option<Arc<dyn AsrClient>> = None;
    let mut pre_connect_buf: Vec<u8> = Vec::new();
    let mut recorded_pcm: Vec<u8> = Vec::new();
    let mut chunk_buf = vec![0u8; 6400];

    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => {
                break;
            }
            Ok(c) = &mut asr_rx, if client.is_none() => {
                if !pre_connect_buf.is_empty() {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        sent = c.send_audio(&pre_connect_buf, false) => {
                            if let Err(err) = sent {
                                warn!("flush pre-connect audio failed: {err}");
                            }
                        }
                    }
                    pre_connect_buf.clear();
                }
                client = Some(c);
            }
            read_res = recorder.read_chunk(&mut chunk_buf) => {
                match read_res {
                    Ok(0) => {
                        debug!("audio recorder reached EOF");
                        break;
                    }
                    Ok(n) => {
                        if record_failover {
                            append_bounded_pcm16(&mut recorded_pcm, &chunk_buf[..n]);
                        }
                        if let Some(c) = &client {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => break,
                                sent = c.send_audio(&chunk_buf[..n], false) => {
                                    if let Err(err) = sent {
                                        debug!("stream audio send error: {err}");
                                    }
                                }
                            }
                        } else if pre_connect_buf.len() + n <= MAX_PRE_CONNECT_AUDIO_BYTES {
                            pre_connect_buf.extend_from_slice(&chunk_buf[..n]);
                        }
                    }
                    Err(err) => {
                        error!("read audio error: {err}");
                        break;
                    }
                }
            }
        }
    }

    let mut remaining = recorder.stop().await?;
    if record_failover {
        append_bounded_pcm16(&mut recorded_pcm, &remaining);
    }
    if !pre_connect_buf.is_empty() {
        pre_connect_buf.extend_from_slice(&remaining);
        remaining = pre_connect_buf;
    }
    Ok(AudioPumpOutput {
        remaining,
        recorded_pcm,
    })
}

fn short_error(msg: &str) -> String {
    let clean = msg.trim().replace('\n', " ");
    if clean.is_empty() {
        return "未知错误".to_string();
    }
    if clean.chars().count() <= 120 {
        clean
    } else {
        let prefix: String = clean.chars().take(120).collect();
        format!("{prefix}...")
    }
}

fn asr_connect_error_detail(msg: &str) -> String {
    if msg.contains("HTTP 401") || msg.contains("HTTP 403") {
        return "认证失败，请检查凭据配置。".to_string();
    }
    short_error(msg)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use async_trait::async_trait;
    use tempfile::tempdir;
    use tokio::sync::{Notify, broadcast};

    use super::*;
    use crate::config::{AsrProviderConfig, Config};
    use crate::hotkey::{Combo, HotkeyEventKind, KeyCode, Modifier, parse_hotkey};
    use crate::state::VoiceState;
    use crate::{AsrClient, AsrCommon, AsrError, AsrResult, AudioRecorder, ProviderMeta};

    struct MockRecorder {
        chunks: VecDeque<Vec<u8>>,
        remaining: Vec<u8>,
    }

    #[async_trait]
    impl AudioRecorder for MockRecorder {
        fn backend_name(&self) -> &str {
            "mock"
        }

        async fn read_chunk(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if let Some(chunk) = self.chunks.pop_front() {
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                return Ok(n);
            }
            std::future::pending().await
        }

        async fn stop(self: Box<Self>) -> std::io::Result<Vec<u8>> {
            Ok(self.remaining)
        }
    }

    struct MockRecorderFactory {
        fail_next: AtomicUsize,
        starts: AtomicUsize,
    }

    impl MockRecorderFactory {
        fn new(fail_count: usize) -> Self {
            Self {
                fail_next: AtomicUsize::new(fail_count),
                starts: AtomicUsize::new(0),
            }
        }
    }

    impl AudioRecorderFactory for MockRecorderFactory {
        fn start(&self, _device: Option<&str>, _gain: i32) -> std::io::Result<Box<dyn AudioRecorder>> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            let prev = self.fail_next.load(Ordering::SeqCst);
            if prev > 0
                && self
                    .fail_next
                    .compare_exchange(prev, prev - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                return Err(std::io::Error::other("device busy"));
            }
            Ok(Box::new(MockRecorder {
                chunks: VecDeque::from([vec![1, 2, 3, 4]]),
                remaining: vec![5, 6],
            }))
        }

        fn list_devices(&self) -> std::io::Result<Vec<String>> {
            Ok(vec!["mock-mic".to_string()])
        }
    }

    struct MockAsrClient {
        connect_delay: Duration,
        final_delay: Duration,
        final_text: String,
        text_store: Mutex<String>,
        final_notify: Notify,
        results_tx: broadcast::Sender<AsrResult>,
    }

    impl MockAsrClient {
        fn new(connect_delay: Duration, final_delay: Duration, text: &str) -> Arc<Self> {
            let (results_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                connect_delay,
                final_delay,
                final_text: text.to_string(),
                text_store: Mutex::new(String::new()),
                final_notify: Notify::new(),
                results_tx,
            })
        }
    }

    #[async_trait]
    impl AsrClient for MockAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            if !self.connect_delay.is_zero() {
                tokio::time::sleep(self.connect_delay).await;
            }
            Ok(())
        }

        async fn send_audio(&self, _pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
            if is_last {
                let text = self.final_text.clone();
                let delay = self.final_delay;
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                *self.text_store.lock().unwrap() = text.clone();
                let _ = self.results_tx.send(AsrResult {
                    text,
                    is_final: true,
                    error: None,
                });
                self.final_notify.notify_waiters();
            }
            Ok(())
        }

        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }

        async fn wait_final(&self) -> Result<(), AsrError> {
            if !self.text_store.lock().unwrap().is_empty() {
                return Ok(());
            }
            self.final_notify.notified().await;
            Ok(())
        }

        fn last_text(&self) -> String {
            self.text_store.lock().unwrap().clone()
        }

        async fn close(&self) -> Result<(), AsrError> {
            Ok(())
        }
    }

    struct MockAsrRegistry {
        clients: Mutex<VecDeque<Arc<dyn AsrClient>>>,
    }

    impl MockAsrRegistry {
        fn with_clients(clients: Vec<Arc<dyn AsrClient>>) -> Self {
            Self {
                clients: Mutex::new(VecDeque::from(clients)),
            }
        }
    }

    impl AsrRegistry for MockAsrRegistry {
        fn provider_types(&self) -> Vec<String> {
            vec!["mock".to_string()]
        }

        fn all_meta(&self) -> BTreeMap<String, ProviderMeta> {
            BTreeMap::new()
        }

        fn create(
            &self,
            _provider_type: &str,
            _common: AsrCommon,
            _cfg: BTreeMap<String, String>,
        ) -> Result<Arc<dyn AsrClient>, AsrError> {
            self.clients
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| AsrError::Config("no mock client left".to_string()))
        }
    }

    #[derive(Default)]
    struct MockHotkeyRegistrar {
        registered: Mutex<Vec<Combo>>,
        unregistered: Mutex<Vec<Combo>>,
    }

    #[async_trait]
    impl HotkeyRegistrar for MockHotkeyRegistrar {
        async fn register(&self, combo: Combo) -> Result<(), String> {
            self.registered.lock().unwrap().push(combo);
            Ok(())
        }

        async fn unregister(&self, combo: Combo) -> Result<(), String> {
            self.unregistered.lock().unwrap().push(combo);
            Ok(())
        }
    }

    #[derive(Default)]
    struct MockOutputDispatcher {
        project: Mutex<(String, String)>,
        forget_during_hint: Option<Arc<AppState>>,
        accept_preview: bool,
        fail_output: bool,
        preview_calls: AtomicUsize,
        pasted: Mutex<Vec<String>>,
        copied: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl OutputDispatcher for MockOutputDispatcher {
        async fn project_hint(&self) -> (String, String) {
            if let Some(state) = &self.forget_during_hint {
                state.clear_resay();
            }
            self.project.lock().unwrap().clone()
        }

        async fn submit_preview(
            &self,
            _draft: &Draft,
            _options: PreviewOptions,
        ) -> Result<bool, String> {
            self.preview_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.accept_preview)
        }

        async fn copy_clipboard(&self, text: &str) -> Result<(), String> {
            if self.fail_output {
                return Err("clipboard unavailable".into());
            }
            self.copied.lock().unwrap().push(text.to_string());
            Ok(())
        }

        async fn paste_autotype(&self, text: &str) -> Result<(), String> {
            if self.fail_output {
                return Err("no paste target".into());
            }
            self.pasted.lock().unwrap().push(text.to_string());
            Ok(())
        }
    }

    fn base_config(mode: &str, stop_delay_ms: i32) -> Config {
        let mut cfg = Config::default();
        cfg.voice.mode = mode.to_string();
        cfg.voice.push_to_talk = "F9".to_string();
        cfg.voice.stop_delay_ms = stop_delay_ms;
        cfg.voice.auto_submit = true;
        cfg.asr_providers.push(AsrProviderConfig {
            name: "mock-asr".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            ..Default::default()
        });
        cfg
    }

    async fn wait_for_state(state: &AppState, expected: VoiceState, timeout: Duration) {
        let mut rx = state.status_rx();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if rx.borrow().state == expected {
                return;
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "timed out waiting for state {expected:?}, got {:?}",
                rx.borrow().state
            );
            tokio::time::timeout(rem, rx.changed())
                .await
                .unwrap()
                .unwrap();
        }
    }

    fn prepare_transcription(
        state: &AppState,
        raw: &str,
        final_result: bool,
        tidy: bool,
        words: &[String],
        rules: &[TextReplacement],
    ) -> (Draft, crate::resay::Evidence) {
        prepare_with_commands(
            state,
            &state.commands(),
            &Route {
                project: state.project_scope(),
                target: state.desk.target(),
            },
            raw,
            final_result,
            tidy,
            words,
            rules,
        )
    }

    fn format_transcription(
        raw: &str,
        tidy: bool,
        words: &[String],
        rules: &[TextReplacement],
    ) -> Draft {
        format_with_commands(
            raw,
            tidy,
            words,
            rules,
            &crate::voice_commands::VoiceCommands::default().active(),
        )
    }

    #[test]
    fn command_custom_words_reach_final_drafts_and_partial_safety() {
        let dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.voice.commands.nickname = "小白".into();
        cfg.voice.commands.rewind = "重来一次".into();
        cfg.voice.commands.literal = "按原话".into();
        cfg.voice.commands.hold = "记个事".into();
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        for (raw, expected) in [
            (
                "三点见，重来一次，四点，资料，小白叼过来。",
                "四点见，资料〔剪贴板内容〕。",
            ),
            (
                "小白带上这段，检查微蓝Wayland。",
                "检查 Wayland。\n〔选中内容〕",
            ),
            ("按原话，重来一次，四点。", "重来一次，四点。"),
            ("按原话，切换到微蓝，Wayland。", "切换到微蓝，Wayland。"),
            ("三点见，倒带，四点。", "三点见，倒带，四点。"),
            ("按原话，记个事。", "记个事。"),
            ("猫猫，叼过来。", "猫猫，叼过来。"),
        ] {
            let (draft, _) = prepare_transcription(&state, raw, true, true, &[], &[]);
            assert_eq!(draft.history(), expected, "{raw}");
        }
        for raw in ["小白叼过来", "明天记个事。", "三点见，重来一次，四点。"]
        {
            assert!(
                prepare_transcription(&state, raw, false, true, &[], &[])
                    .0
                    .is_empty()
            );
        }
    }

    #[test]
    fn resay_recognizes_only_a_matching_immediate_retake() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        for (raw, expected) in [
            (
                "切换到微蓝，Wayland，打开设置。",
                "切换到 Wayland，打开设置。",
            ),
            ("请切换到微蓝，不对，是 way land。", "请切换到 Wayland。"),
            (
                "请切换到微蓝，切换到 WAYLAND 会话。",
                "请切换到 Wayland 会话。",
            ),
            (
                "使用派森，Python，再安装道客，Docker。",
                "使用 Python，再安装 Docker。",
            ),
            ("用微蓝 Wayland测试", "用 Wayland 测试"),
            ("切换到微蓝Wayland会话", "切换到 Wayland 会话"),
            ("安装道客安装Docker。", "安装 Docker。"),
            ("微蓝，不对，是 Wayland。", "Wayland。"),
            ("微蓝，Wayland。", "Wayland。"),
            ("使用派森，P Y T H O N。", "使用 Python。"),
            ("打开吉特哈布，GitHub。", "打开 GitHub。"),
            (
                "切换到微蓝，WAYLAND，使用派森，python。",
                "切换到 Wayland，使用 Python。",
            ),
            ("原样输入，切换到微蓝，Wayland。", "切换到微蓝，Wayland。"),
            ("原样输入，微蓝，Wayland。", "微蓝，Wayland。"),
            ("原样输入: 切换到微蓝，Wayland。", "切换到微蓝，Wayland。"),
        ] {
            assert_eq!(state.resay(raw).text, expected, "{raw}");
        }
        for raw in [
            "切换到微蓝。",
            "切换到微蓝，微蓝。",
            "很重要，很重要。",
            "使用微蓝，GitHub。",
            "使用微蓝，Wayland2",
            "使用微蓝，Wayland_config",
            "使用微蓝，Wayland.md",
            "使用微蓝，Wayland/README",
            "使用微蓝，Wayland-gtk",
            "微蓝，Wayland，都是名字。",
            "使用微蓝、Wayland、X11",
            "使用微蓝。Wayland",
            "使用微蓝，way",
            "切换到微蓝，不对，是。",
            "介绍“切换到微蓝，Wayland”。",
            "https://host/使用微蓝，Wayland",
            "路径 /tmp/使用微蓝，Wayland。",
            "使用微蓝，猫猫，叼过来，Wayland。",
            "切换到微蓝，切换到微蓝。",
            "微蓝Wayland",
            "使用微蓝WaylandHelper",
            "打开微蓝Wayland.exe",
        ] {
            assert_eq!(state.resay(raw).text, raw, "{raw}");
        }
    }

    #[test]
    fn resay_learns_only_retakes_that_survive_rewind_and_manual_rules() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let rules = [TextReplacement {
            from: "Wayland".into(),
            to: "WaylandTools".into(),
        }];
        for (raw, rules, expected) in [
            ("切换到微蓝，Wayland，倒带，改成切换到 X11。", &[][..], "切换到 X11。"),
            ("切换到微蓝，Wayland。", &rules[..], "切换到 WaylandTools。"),
        ] {
            for _ in 0..2 {
                let (draft, evidence) = prepare_transcription(&state, raw, true, false, &[], rules);
                assert_eq!(draft.history(), expected);
                state.accept_resay(evidence);
            }
            assert_eq!(state.resay("切换到微蓝。").text, "切换到微蓝。");
        }
        let kept = "切换到微蓝，Wayland，明天去上海，倒带，上海改成杭州。";
        for _ in 0..2 {
            let (draft, evidence) = prepare_transcription(&state, kept, true, true, &[], &[]);
            assert!(draft.history().contains("杭州"));
            state.accept_resay(evidence);
        }
        assert_eq!(state.resay("切换到微蓝。").text, "切换到 Wayland。");
    }

    #[test]
    fn an_earlier_correct_spelling_does_not_confirm_a_rewound_retaken_word() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        for (raw, expected, short) in [
            (
                "先调用 StarBridge。调用星河，不对，是 StarBridge。倒带，上一句改成查看日志。",
                "先调用 StarBridge。查看日志。",
                "调用星河。",
            ),
            (
                "先使用 Python。使用派森，Python。倒带，上一句改成查看日志。",
                "先使用 Python。查看日志。",
                "使用派森。",
            ),
        ] {
            for _ in 0..2 {
                let (draft, proof) = prepare_transcription(&state, raw, true, false, &[], &[]);
                assert_eq!(draft.history(), expected);
                state.accept_resay(proof);
            }
            assert_eq!(state.resay(short).text, short);
        }
    }

    #[test]
    fn resay_learning_needs_two_deliveries_and_respects_forget_and_settings() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let raw = "切换到微蓝，Wayland，切换到微蓝，Wayland。";
        for _ in 0..8 {
            assert_eq!(state.resay(raw).term, Some("Wayland"));
        }
        let short = "切换到微蓝。";
        assert_eq!(state.resay(short).text, short);
        state.accept_resay(state.resay(raw).evidence);
        assert_eq!(state.resay(short).text, short);
        state.accept_resay(state.resay(raw).evidence);
        assert_eq!(state.resay(short).text, "切换到 Wayland。");
        assert_eq!(state.resay("切换到微蓝会话").text, "切换到 Wayland 会话");
        for literal in [
            "微蓝",
            "切换到微蓝的天空",
            "使用微蓝。",
            "切换到微蓝，不对，是 X11。",
            "切换到微蓝.png",
        ] {
            assert_eq!(state.resay(literal).text, literal);
        }
        assert_eq!(state.resay("原样输入，切换到微蓝。").text, short);
        for raw in [
            "切换到微蓝，WaylandHelper",
            "切换到微蓝，微蓝。",
            "切换到微蓝，Wayland.md",
            "切换到微蓝会话.txt",
        ] {
            assert_eq!(state.resay(raw).text, raw);
        }
        let stale = state.resay(raw).evidence;
        state.clear_resay();
        state.accept_resay(stale);
        state.accept_resay(state.resay(raw).evidence);
        assert_eq!(state.resay(short).text, short);
        let mut cfg = state.current_config();
        cfg.voice.resay = false;
        state.publish_config(cfg.clone());
        assert_eq!(state.resay(raw).text, raw);
        cfg.voice.resay = true;
        state.publish_config(cfg);
        state.accept_resay(state.resay(raw).evidence);
        assert_eq!(state.resay(short).text, short);
        assert!(state.recent_transcriptions(10).is_empty());
    }

    #[tokio::test]
    async fn local_tasks_are_single_delivery_without_paste_history_or_learning() {
        use crate::forms::Task;
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let mut desk = state.desk.subscribe();
        let mut history = state.transcription_rx();
        let io = Arc::new(MockOutputDispatcher::default());
        let output: Arc<dyn OutputDispatcher> = io.clone();
        let ledger = Arc::new(Mutex::new(SessionLedger::default()));
        let dispatch = |id, raw: &str, final_result| {
            let (draft, evidence) =
                prepare_transcription(&state, raw, final_result, false, &[], &[]);
            deliver_transcription(
                &state,
                &output,
                &ledger,
                id,
                Instant::now(),
                "fake",
                true,
                Some(100),
                draft,
                evidence,
            );
        };
        dispatch(1, "猫猫打个包", false);
        assert!(desk.try_recv().is_err());
        dispatch(2, "保存失败，猫猫，打个包。", true);
        dispatch(2, "保存失败，猫猫，打个包。", true);
        let pack = desk.try_recv().unwrap();
        assert_eq!(pack.task, Task::Pack);
        assert_eq!(pack.text, "保存失败");
        assert!(desk.try_recv().is_err());
        dispatch(3, "提交一个 Bug。", true);
        assert_eq!(desk.try_recv().unwrap().task, Task::StartReport);
        let ticket = state.desk.capture();
        dispatch(4, "猫猫，叼过来。", true);
        let answer = desk.try_recv().unwrap();
        assert_eq!(answer.target, ticket);
        assert_eq!(answer.task, Task::Answer { literal: false });
        assert_eq!(answer.text, "猫猫，叼过来。");
        dispatch(5, "原样输入，上一项。", true);
        let answer = desk.try_recv().unwrap();
        assert_eq!(answer.task, Task::Answer { literal: true });
        assert_eq!(answer.text, "上一项。");
        dispatch(6, "还没说完", false);
        let (late, evidence) = prepare_transcription(&state, "迟到的回答", true, false, &[], &[]);
        state.desk.pause(ticket);
        deliver_transcription(
            &state,
            &output,
            &ledger,
            7,
            Instant::now(),
            "fake",
            true,
            Some(100),
            late,
            evidence,
        );
        tokio::task::yield_now().await;
        assert!(desk.try_recv().is_err());
        assert!(history.try_recv().is_err());
        assert!(state.recent_transcriptions(5).is_empty());
        assert!(state.word_list().is_empty());
        assert!(io.pasted.lock().unwrap().is_empty());
        assert!(io.copied.lock().unwrap().is_empty());
        assert_eq!(io.preview_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn resay_ignores_failed_preview_hold_cancel_and_duplicate_deliveries() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let ledger = Arc::new(Mutex::new(SessionLedger::default()));
        let short = "切换到微蓝。";
        for (id, suffix, fail, auto) in [
            (1, "。", true, true),
            (2, "。", true, false),
            (3, "，猫猫，叼过来。", false, true),
            (4, "，猫猫，先帮我拿着。", false, true),
            (5, "。", false, true),
            (6, "。", false, false),
            (6, "。", false, false),
            (7, "。", false, true),
        ] {
            let out: Arc<dyn OutputDispatcher> = Arc::new(MockOutputDispatcher {
                accept_preview: true,
                fail_output: fail,
                ..Default::default()
            });
            if id == 5 {
                let canceled = CancellationToken::new();
                canceled.cancel();
                ledger.lock().unwrap().track_finish(id, &canceled);
            }
            let raw = format!("切换到微蓝，Wayland{suffix}");
            let (draft, evidence) = prepare_transcription(&state, &raw, true, true, &[], &[]);
            if id == 3 {
                assert_eq!(draft.commands.len(), 1);
                assert_eq!(draft.history(), "切换到 Wayland〔剪贴板内容〕。");
            }
            assert!(!serde_json::to_string(&draft).unwrap().contains("微蓝"));
            deliver_transcription(
                &state,
                &out,
                &ledger,
                id,
                Instant::now(),
                "mock",
                auto,
                Some(now_us()),
                draft,
                evidence,
            );
            tokio::task::yield_now().await;
            assert_eq!(
                state.resay(short).text,
                if id == 7 {
                    "切换到 Wayland。"
                } else {
                    short
                }
            );
        }
    }

    #[test]
    fn resay_preserves_existing_preferences_and_manual_corrections() {
        let dir = tempdir().unwrap();
        let mut cfg: Config = toml::from_str("[voice]\ntidy_text = false\n").unwrap();
        assert!(cfg.voice.resay);
        cfg.voice.replacements.push(TextReplacement {
            from: "微蓝".into(),
            to: "蔚蓝".into(),
        });
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));
        let (draft, _) = prepare_transcription(
            &state,
            "切换到微蓝，Wayland。",
            true,
            false,
            &[],
            &cfg.voice.replacements,
        );
        assert_eq!(draft.history(), "切换到蔚蓝，Wayland。");
        assert_eq!(state.resay("使用派森，Python。").text, "使用 Python。");
        cfg.voice.resay = false;
        let saved = toml::to_string(&cfg).unwrap();
        let restored: Config = toml::from_str(&saved).unwrap();
        assert!(!restored.voice.resay);
        state.publish_config(restored);
        let raw = "使用派森，Python。";
        assert_eq!(
            prepare_transcription(&state, raw, true, false, &[], &[])
                .0
                .history(),
            raw
        );
    }

    #[test]
    fn rewind_corrects_a_single_time_in_place_before_clipboard_insertion() {
        for (raw, expected) in [
            ("明天下午三点开会，倒带，四点。", "明天下午四点开会。"),
            (
                "上午 9:30 签到。倒带，10:45，别迟到！",
                "上午 10:45 签到，别迟到！",
            ),
            ("约在十点半，倒带，下午两点。", "约在下午两点。"),
            ("咱们下午三点见倒带四点", "咱们下午四点见"),
            (
                "我们下午三点开会，倒带，上午九点半，倒带，十点。",
                "我们上午十点开会。",
            ),
            (
                "五点出门，倒带，五点二十分，顺路买咖啡。",
                "五点二十分出门，顺路买咖啡。",
            ),
            ("明天15:00见，倒带，16:00。", "明天16:00见。"),
            ("原样输入，倒带，四点。", "倒带，四点。"),
        ] {
            let draft = format_transcription(raw, false, &[], &[]);
            assert_eq!(draft.history(), expected, "{raw}");
            assert!(draft.commands.is_empty());
        }
        let draft = format_transcription(
            "三点开会，倒带，四点，资料放在，猫猫叼过来。",
            true,
            &[],
            &[],
        );
        assert_eq!(draft.history(), "四点开会，资料放在〔剪贴板内容〕。");
        assert_eq!(draft.commands, ["猫猫叼过来"]);
    }

    #[test]
    fn rewind_preserves_ambiguous_incomplete_or_literal_speech() {
        for raw in [
            "三点到四点开会，倒带，五点。",
            "三点、四点都行，倒带，五点。",
            "我们三点开会，四点出发，倒带，五点。",
            "周一上午三点发车，倒带，15:00。",
            "下午三点开会，原样输入，倒带，四点。",
            "这个磁带需要倒带，四点再来。",
            "明天下午三点开会，倒带，",
            "明天下午三点开会，倒带，四点还有别的事。",
            "会议时间是 17:30，倒带，25:70。",
            "下午三点开会，倒带，二十八点。",
            "开会有三点建议，倒带，四点。",
            "三点开会。请先检查，倒带，四点。",
            "三点开会，猫猫叼过来，倒带，四点。",
            "复述一下“三点开会，倒带，四点”。",
        ] {
            let draft = format_transcription(raw, false, &[], &[]);
            assert_eq!(
                draft.history(),
                raw.replace("，猫猫叼过来", "〔剪贴板内容〕")
                    .replace("原样输入，", ""),
                "{raw}"
            );
        }
    }

    #[test]
    fn voice_clip_tidy_keeps_post_command_punctuation() {
        let draft = format_transcription(
            "交接文档放在，猫猫，叼过来，里面有下一步计划。",
            true,
            &[],
            &[],
        );
        assert_eq!(draft.parts, ["交接文档放在", "，里面有下一步计划。"]);
        let draft = format_transcription("地址，猫猫。叼过来，，再试一次。", true, &[], &[]);
        assert_eq!(draft.parts, ["地址", "，再试一次。"]);
        let draft = format_transcription(
            "原样输入，猫猫，叼过来",
            true,
            &[],
            &[TextReplacement {
                from: "猫猫".into(),
                to: "小猫".into(),
            }],
        );
        assert_eq!(draft.history(), "猫猫，叼过来");
    }

    #[tokio::test]
    async fn held_notes_never_paste_copy_or_enter_transcript_history() {
        for accept_preview in [true, false] {
            let dir = tempdir().unwrap();
            let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
            let output = Arc::new(MockOutputDispatcher {
                accept_preview,
                ..Default::default()
            });
            let sink: Arc<dyn OutputDispatcher> = output.clone();
            let ledger = Arc::new(Mutex::new(SessionLedger::default()));
            for _ in 0..2 {
                let draft =
                    format_transcription("明天记得补测试，猫猫，先帮我拿着。", true, &[], &[]);
                deliver_transcription(
                    &state,
                    &sink,
                    &ledger,
                    1,
                    Instant::now(),
                    "test",
                    true,
                    Some(now_us()),
                    draft,
                    Default::default(),
                );
            }
            tokio::task::yield_now().await;
            assert_eq!(output.preview_calls.load(Ordering::SeqCst), 1);
            assert!(output.pasted.lock().unwrap().is_empty());
            assert!(output.copied.lock().unwrap().is_empty());
            assert!(state.recent_transcriptions(3).is_empty());
        }
    }

    #[tokio::test]
    async fn voice_clip_selection_redacts_history_and_does_not_dispatch_partial_or_cancelled_text()
    {
        for accepted in [true, false] {
            let dir = tempdir().unwrap();
            let state = AppState::new(Config::default(), dir.path().join("stats.json"));
            let actual = Arc::new(MockOutputDispatcher {
                accept_preview: accepted,
                ..Default::default()
            });
            let output: Arc<dyn OutputDispatcher> = actual.clone();
            let ledger = Arc::new(Mutex::new(SessionLedger::default()));
            let mut rx = state.transcription_rx();
            let raw = "猫猫，带上这段，检查微蓝，Wayland。";
            for final_result in [false, true, true] {
                let (draft, evidence) =
                    prepare_transcription(&state, raw, final_result, true, &[], &[]);
                assert_eq!(draft.is_empty(), !final_result);
                deliver_transcription(
                    &state,
                    &output,
                    &ledger,
                    1,
                    Instant::now(),
                    "test",
                    true,
                    Some(now_us()),
                    draft,
                    evidence,
                );
            }
            tokio::task::yield_now().await;
            assert_eq!(actual.preview_calls.load(Ordering::SeqCst), 1);
            assert!(actual.pasted.lock().unwrap().is_empty());
            assert!(actual.copied.lock().unwrap().is_empty());
            if accepted {
                let event = rx.try_recv().unwrap();
                assert_eq!(event.text, "检查 Wayland。\n〔选中内容〕");
                assert_eq!(state.recent_transcriptions(3), [event.text]);
            } else {
                assert!(state.recent_transcriptions(3).is_empty());
            }
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn voice_clip_records_only_redacted_spoken_text_once() {
        let dir = tempdir().unwrap();
        let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
        let mut rx = state.transcription_rx();
        let output: Arc<dyn OutputDispatcher> = Arc::new(MockOutputDispatcher {
            accept_preview: true,
            ..Default::default()
        });
        let ledger = Arc::new(Mutex::new(SessionLedger::default()));
        for _ in 0..2 {
            let draft = format_transcription("路径，插入刚才那条，确认。", true, &[], &[]);
            deliver_transcription(
                &state,
                &output,
                &ledger,
                1,
                Instant::now(),
                "backup",
                true,
                Some(now_us()),
                draft,
                Default::default(),
            );
        }
        let event = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.text, "路径〔剪贴板内容〕，确认。");
        assert_eq!(state.recent_transcriptions(3), [event.text]);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn voice_clip_does_not_autopaste_or_log_unconfirmed_commands() {
        let dir = tempdir().unwrap();
        let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
        let output = Arc::new(MockOutputDispatcher::default());
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::ZERO,
            "交接文档放在，猫猫，叼过来，里面有下一步计划。",
        )]));
        let (tx, rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        for next in [VoiceState::Recording, VoiceState::Idle] {
            tx.send(HotkeyEvent {
                combo: parse_hotkey("F9").unwrap(),
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();
            wait_for_state(&state, next, Duration::from_secs(2)).await;
        }
        tokio::task::yield_now().await;
        assert_eq!(output.preview_calls.load(Ordering::SeqCst), 1);
        assert!(state.recent_transcriptions(2).is_empty());
        assert!(output.pasted.lock().unwrap().is_empty());
        assert!(output.copied.lock().unwrap().is_empty());
        shutdown.cancel();
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn resay_final_output_and_history_follow_the_same_session_rules() {
        let dir = tempdir().unwrap();
        let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
        let mut events = state.transcription_rx();
        let samples = [
            ("使用微蓝，Wayland。", "使用 Wayland。"),
            ("使用微蓝。", "使用微蓝。"),
            ("使用微蓝，不对，是 Wayland。", "使用 Wayland。"),
            ("使用微蓝。", "使用 Wayland。"),
            ("配置微蓝。", "配置微蓝。"),
        ];
        let clients = samples
            .iter()
            .map(|(raw, _)| {
                MockAsrClient::new(Duration::ZERO, Duration::from_millis(2), raw)
                    as Arc<dyn AsrClient>
            })
            .collect();
        let output = Arc::new(MockOutputDispatcher::default());
        let coord = VoiceCoordinator::new(
            state.clone(),
            Arc::new(MockAsrRegistry::with_clients(clients)),
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            output.clone(),
        );
        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        for (i, (_, expected)) in samples.iter().enumerate() {
            for next in [VoiceState::Recording, VoiceState::Idle] {
                tx.send(HotkeyEvent {
                    combo: parse_hotkey("F9").unwrap(),
                    kind: HotkeyEventKind::KeyDown,
                    at: Instant::now(),
                })
                .await
                .unwrap();
                wait_for_state(&state, next, Duration::from_secs(2)).await;
            }
            let event = tokio::time::timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(event.text, *expected);
            tokio::task::yield_now().await;
            let pasted = output.pasted.lock().unwrap();
            assert_eq!(pasted.len(), i + 1);
            assert_eq!(pasted[i], *expected);
        }
        assert!(events.try_recv().is_err());
        assert_eq!(output.preview_calls.load(Ordering::SeqCst), 0);
        shutdown.cancel();
        handle.await.unwrap();
    }

    fn press_record() -> HotkeyEvent {
        HotkeyEvent {
            combo: parse_hotkey("F9").unwrap(),
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        }
    }

    #[tokio::test]
    async fn form_lifetime_stops_the_mic_and_abandons_pending_answers_only() {
        let limit = Duration::from_secs(1);
        for stage in [
            VoiceState::Recording,
            VoiceState::Connecting,
            VoiceState::Stopping,
        ] {
            let dir = tempdir().unwrap();
            let state = AppState::new(failover_config(), dir.path().join("stats.json"));
            let mut tasks = state.desk.subscribe();
            let mut history = state.transcription_rx();
            let ticket = state.desk.capture();
            let slow = Duration::from_secs(10);
            let client = MockAsrClient::new(
                if stage == VoiceState::Connecting {
                    slow
                } else {
                    Duration::ZERO
                },
                slow,
                "FORM-SENTINEL",
            );
            let registry = Arc::new(MockAsrRegistry::with_clients(vec![
                client.clone(),
                MockAsrClient::new(Duration::ZERO, Duration::ZERO, "普通听写"),
            ]));
            let (tx, rx) = mpsc::channel(8);
            let shutdown = CancellationToken::new();
            let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let coordinator = VoiceCoordinator::new(
                state.clone(),
                registry.clone(),
                Arc::new(TrackingRecorderFactory {
                    stopped: stopped.clone(),
                }),
                Arc::new(MockHotkeyRegistrar::default()),
                Arc::new(MockOutputDispatcher::default()),
            );
            let run = tokio::spawn(coordinator.run(rx, shutdown.clone()));
            tx.send(press_record()).await.unwrap();
            if stage == VoiceState::Stopping {
                wait_for_state(&state, VoiceState::Recording, limit).await;
                tx.send(press_record()).await.unwrap();
            }
            wait_for_state(&state, stage, limit).await;
            state.desk.pause(ticket);
            // Rapidly returning must not revive the old answer.
            let next = state.desk.capture();
            wait_for_state(&state, VoiceState::Idle, limit).await;
            tokio::time::timeout(limit, async {
                while !stopped.load(Ordering::SeqCst) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("recorder was not stopped on focus loss");
            state.desk.pause(next);
            assert!(client.last_text().is_empty());
            assert!(tasks.try_recv().is_err());
            assert!(history.try_recv().is_err());
            assert_eq!(
                registry.clients.lock().unwrap().len(),
                1,
                "an abandoned answer reached the backup"
            );
            tx.send(press_record()).await.unwrap();
            wait_for_state(&state, VoiceState::Recording, limit).await;
            tx.send(press_record()).await.unwrap();
            assert_eq!(
                tokio::time::timeout(limit, history.recv())
                    .await
                    .unwrap()
                    .unwrap()
                    .text,
                "普通听写"
            );
            shutdown.cancel();
            run.await.unwrap();
        }
    }

    #[tokio::test]
    async fn form_lifetime_cancels_backup_before_any_audio_is_replayed() {
        let dir = tempdir().unwrap();
        let state = AppState::new(failover_config(), dir.path().join("stats.json"));
        let ticket = state.desk.capture();
        let primary = FailoverMockClient::new(
            Duration::ZERO,
            None,
            Some(AsrError::Network("offline".into())),
            "",
        );
        let backup = FailoverMockClient::new(Duration::from_secs(20), None, None, "late");
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![primary, backup.clone()]));
        let (tx, rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let coordinator = VoiceCoordinator::new(
            state.clone(),
            registry.clone(),
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let run = tokio::spawn(coordinator.run(rx, shutdown.clone()));
        let limit = Duration::from_secs(1);
        tx.send(press_record()).await.unwrap();
        wait_for_state(&state, VoiceState::Recording, limit).await;
        tx.send(press_record()).await.unwrap();
        tokio::time::timeout(limit, async {
            while !registry.clients.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the backup was never started");
        state.desk.pause(ticket);
        wait_for_state(&state, VoiceState::Idle, limit).await;
        assert!(backup.closed.load(Ordering::SeqCst));
        assert!(backup.received_pcm.lock().unwrap().is_empty());
        shutdown.cancel();
        run.await.unwrap();
    }

    #[tokio::test]
    async fn form_lifetime_keeps_late_replies_and_backpack_notes_out_of_logs() {
        let dir = tempdir().unwrap();
        let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
        let limit = Duration::from_secs(1);
        let mut tasks = state.desk.subscribe();
        let ticket = state.desk.capture();
        let mut log = state.log_rx();
        let first = MockAsrClient::new(Duration::ZERO, Duration::ZERO, "FORM-SENTINEL");
        let mut history = state.transcription_rx();
        let (tx, rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let coordinator = VoiceCoordinator::new(
            state.clone(),
            Arc::new(MockAsrRegistry::with_clients(vec![
                first.clone(),
                MockAsrClient::new(
                    Duration::ZERO,
                    Duration::ZERO,
                    "PACK-SENTINEL，猫猫，打个包。",
                ),
            ])),
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let run = tokio::spawn(coordinator.run(rx, shutdown.clone()));
        for expected in ["FORM-SENTINEL", "PACK-SENTINEL"] {
            tx.send(press_record()).await.unwrap();
            wait_for_state(&state, VoiceState::Recording, limit).await;
            tx.send(press_record()).await.unwrap();
            let request = tokio::time::timeout(limit, tasks.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request.text, expected);
            wait_for_state(&state, VoiceState::Idle, limit).await;
            state.desk.pause(ticket);
            let _ = first.results_tx.send(AsrResult {
                text: "STALE-SENTINEL".into(),
                is_final: true,
                error: None,
            });
            tokio::task::yield_now().await;
        }
        shutdown.cancel();
        run.await.unwrap();
        assert!(history.try_recv().is_err());
        let logs = state.recent_logs().join("\n");
        assert!(!logs.contains("SENTINEL"), "{logs}");
        while let Ok(event) = log.try_recv() {
            assert!(!event.contains("SENTINEL"), "{event}");
        }
    }

    #[tokio::test]
    async fn toggle_mode_records_stops_and_dispatches_once() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 20);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::from_millis(5),
            "你好",
        )]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar,
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "你好");
        assert_eq!(ev.provider, "mock-asr");

        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(*output.pasted.lock().unwrap(), vec!["你好".to_string()]);
        assert!(tr_rx.try_recv().is_err());

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn hold_mode_released_before_asr_connect_still_stops_and_dispatches() {
        let dir = tempdir().unwrap();
        let cfg = base_config("hold", 10);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::from_millis(80),
            Duration::from_millis(5),
            "短按测试",
        )]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar,
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyUp,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "短按测试");
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(*output.pasted.lock().unwrap(), vec!["短按测试".to_string()]);

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn escape_cancels_active_recording_and_suppresses_output() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 10);
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::from_millis(120),
            "不应输出",
        )]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar.clone(),
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        let esc = Combo {
            mods: Modifier::NONE,
            key: Some(KeyCode::Escape),
        };
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        // Trigger stop -> Stopping, then press Escape while ASR final is pending
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Stopping, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: esc,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;

        // Wait past delayed ASR final and verify no output was dispatched and Escape was unregistered
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert!(output.pasted.lock().unwrap().is_empty());
        assert!(registrar.unregistered.lock().unwrap().contains(&esc));

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn error_state_registers_retry_r_and_expires_after_timeout() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 10);
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::from_millis(5),
            "重试成功",
        )]));
        let rec_factory = Arc::new(MockRecorderFactory::new(2));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            rec_factory.clone(),
            registrar.clone(),
            output.clone(),
            VoiceTimeouts {
                error_hold: Duration::from_millis(80),
                ..VoiceTimeouts::default()
            },
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        let esc = Combo {
            mods: Modifier::NONE,
            key: Some(KeyCode::Escape),
        };
        let retry_r = Combo {
            mods: Modifier::NONE,
            key: Some(KeyCode::R),
        };

        // First attempt fails -> Error state, then expires back to Idle after error_hold
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Error, Duration::from_secs(1)).await;
        {
            let reg = registrar.registered.lock().unwrap();
            assert!(reg.contains(&esc));
            assert!(reg.contains(&retry_r));
        }
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        assert!(registrar.unregistered.lock().unwrap().contains(&retry_r));

        // Second attempt also fails -> press R immediately to retry -> third succeeds!
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Error, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: retry_r,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        assert_eq!(rec_factory.starts.load(Ordering::SeqCst), 3);

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn toggle_during_stop_delay_detaches_old_and_starts_new_session() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 120);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![
            MockAsrClient::new(Duration::ZERO, Duration::from_millis(10), "第一句"),
            MockAsrClient::new(Duration::ZERO, Duration::from_millis(10), "第二句"),
        ]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar,
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        // Start session 1
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        let sid1 = state.status_rx().borrow().session_id;

        // Enter StoppingDelayed for session 1
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::StoppingDelayed, Duration::from_secs(1)).await;

        // Press again during stop delay -> detaches session 1 (finishes in background) & starts session 2
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        let sid2 = state.status_rx().borrow().session_id;
        assert!(sid2 > sid1);

        let ev1 = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev1.text, "第一句");

        // Stop session 2
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        let ev2 = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev2.text, "第二句");

        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        let pasted = output.pasted.lock().unwrap().clone();
        assert_eq!(pasted, vec!["第一句".to_string(), "第二句".to_string()]);

        shutdown.cancel();
        let _ = handle.await;
    }

    struct HangingFinalAsrClient {
        results_tx: broadcast::Sender<AsrResult>,
        close_started: Arc<Notify>,
        close_release: Option<Arc<Notify>>,
    }

    impl HangingFinalAsrClient {
        fn new(close_started: Arc<Notify>, close_release: Option<Arc<Notify>>) -> Arc<Self> {
            let (results_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                results_tx,
                close_started,
                close_release,
            })
        }
    }

    #[async_trait]
    impl AsrClient for HangingFinalAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            Ok(())
        }

        async fn send_audio(&self, _pcm: &[u8], _is_last: bool) -> Result<(), AsrError> {
            Ok(())
        }

        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }

        async fn wait_final(&self) -> Result<(), AsrError> {
            std::future::pending().await
        }

        fn last_text(&self) -> String {
            String::new()
        }

        async fn close(&self) -> Result<(), AsrError> {
            self.close_started.notify_waiters();
            if let Some(release) = &self.close_release {
                release.notified().await;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn finish_timeout_does_not_clobber_active_session_or_register_retry() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 120);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let close_started = Arc::new(Notify::new());
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![
            HangingFinalAsrClient::new(close_started, None),
            MockAsrClient::new(Duration::ZERO, Duration::from_millis(5), "第二句"),
        ]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            rec_factory,
            registrar.clone(),
            output.clone(),
            VoiceTimeouts {
                wait_final: Duration::from_millis(60),
                close_client: Duration::from_millis(50),
                ..VoiceTimeouts::default()
            },
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        // Start session 1
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        // Enter StoppingDelayed for session 1
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::StoppingDelayed, Duration::from_secs(1)).await;

        // Restart into session 2 while session 1 finishes in background and times out
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        let sid2 = state.status_rx().borrow().session_id;

        // Wait past session 1's wait_final timeout
        tokio::time::sleep(Duration::from_millis(140)).await;

        let st = state.current_status();
        assert_eq!(st.state, VoiceState::Recording);
        assert!(st.recording);
        assert_eq!(st.session_id, sid2);
        assert_eq!(st.pending_finishes, 0);
        assert!(
            !registrar.registered.lock().unwrap().contains(&RETRY_COMBO),
            "background finish timeout must not register RETRY_COMBO while session 2 is active"
        );
        assert!(state.recent_logs().iter().any(|l| l.contains("识别超时")));

        // Session 2 can still stop and transcribe normally
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "第二句");

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn escape_during_close_after_wait_final_timeout_does_not_resurrect_error() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        let close_started = Arc::new(Notify::new());
        let close_release = Arc::new(Notify::new());
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![
            HangingFinalAsrClient::new(close_started.clone(), Some(close_release.clone())),
        ]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            rec_factory,
            registrar.clone(),
            output,
            VoiceTimeouts {
                wait_final: Duration::from_millis(40),
                close_client: Duration::from_secs(2),
                ..VoiceTimeouts::default()
            },
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        // Stop -> wait_final times out -> enters client.close()
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(1), close_started.notified())
            .await
            .unwrap();

        // User cancels with Escape while close() is still running
        tx.send(HotkeyEvent {
            combo: CANCEL_COMBO,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;

        // Let close() finish and deliver FinishCompleted
        close_release.notify_waiters();
        tokio::time::sleep(Duration::from_millis(60)).await;

        assert_eq!(state.current_status().state, VoiceState::Idle);
        assert!(
            !registrar.registered.lock().unwrap().contains(&RETRY_COMBO),
            "canceled finish must not resurrect Error or register RETRY_COMBO"
        );

        shutdown.cancel();
        let _ = handle.await;
    }

    struct EofRecorder {
        chunks: VecDeque<Vec<u8>>,
        remaining: Vec<u8>,
        read_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AudioRecorder for EofRecorder {
        fn backend_name(&self) -> &str {
            "eof-mock"
        }

        async fn read_chunk(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.read_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(chunk) = self.chunks.pop_front() {
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                return Ok(n);
            }
            Ok(0)
        }

        async fn stop(self: Box<Self>) -> std::io::Result<Vec<u8>> {
            Ok(self.remaining)
        }
    }

    #[tokio::test]
    async fn audio_pump_exits_cleanly_on_recorder_eof_without_spinning() {
        let read_calls = Arc::new(AtomicUsize::new(0));
        let rec = EofRecorder {
            chunks: VecDeque::from([vec![10, 20, 30, 40]]),
            remaining: vec![50, 60],
            read_calls: read_calls.clone(),
        };
        let (_asr_tx, asr_rx) = oneshot::channel();
        let stop = CancellationToken::new();

        let pump_out = tokio::time::timeout(
            Duration::from_millis(200),
            run_audio_pump(Box::new(rec), asr_rx, stop, CancellationToken::new(), true),
        )
        .await
        .expect("run_audio_pump should break on Ok(0) EOF instead of spinning")
        .unwrap();

        assert_eq!(pump_out.remaining, vec![10, 20, 30, 40, 50, 60]);
        assert_eq!(pump_out.recorded_pcm, vec![10, 20, 30, 40, 50, 60]);
        assert_eq!(read_calls.load(Ordering::SeqCst), 2);

        // When record_failover is false, recorded_pcm stays empty while remaining is intact.
        let rec_no_backup = EofRecorder {
            chunks: VecDeque::from([vec![10, 20, 30, 40]]),
            remaining: vec![50, 60],
            read_calls: Arc::new(AtomicUsize::new(0)),
        };
        let (_tx2, rx2) = oneshot::channel();
        let stop2 = CancellationToken::new();
        let pump_out_no_backup = tokio::time::timeout(
            Duration::from_millis(200),
            run_audio_pump(
                Box::new(rec_no_backup),
                rx2,
                stop2,
                CancellationToken::new(),
                false,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(pump_out_no_backup.remaining, vec![10, 20, 30, 40, 50, 60]);
        assert!(pump_out_no_backup.recorded_pcm.is_empty());
    }

    struct TrackingRecorder {
        stopped: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl AudioRecorder for TrackingRecorder {
        fn backend_name(&self) -> &str {
            "tracking"
        }

        async fn read_chunk(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            std::future::pending().await
        }

        async fn stop(self: Box<Self>) -> std::io::Result<Vec<u8>> {
            self.stopped.store(true, Ordering::SeqCst);
            Ok(Vec::new())
        }
    }

    struct TrackingRecorderFactory {
        stopped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl AudioRecorderFactory for TrackingRecorderFactory {
        fn start(&self, _device: Option<&str>, _gain: i32) -> std::io::Result<Box<dyn AudioRecorder>> {
            Ok(Box::new(TrackingRecorder {
                stopped: self.stopped.clone(),
            }))
        }

        fn list_devices(&self) -> std::io::Result<Vec<String>> {
            Ok(Vec::new())
        }
    }

    struct TrackingCloseAsrClient {
        results_tx: broadcast::Sender<AsrResult>,
        closed: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl AsrClient for TrackingCloseAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            Ok(())
        }
        async fn send_audio(&self, _pcm: &[u8], _is_last: bool) -> Result<(), AsrError> {
            Ok(())
        }
        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }
        async fn wait_final(&self) -> Result<(), AsrError> {
            std::future::pending().await
        }
        fn last_text(&self) -> String {
            String::new()
        }
        async fn close(&self) -> Result<(), AsrError> {
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn disabling_voice_via_config_hot_reload_stops_active_recording() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 10);
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));

        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (results_tx, _) = broadcast::channel(16);
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![Arc::new(
            TrackingCloseAsrClient {
                results_tx,
                closed: closed.clone(),
            },
        )]));
        let rec_factory = Arc::new(TrackingRecorderFactory {
            stopped: stopped.clone(),
        });
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar.clone(),
            output,
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        let mut disabled_cfg = cfg;
        disabled_cfg.voice.enabled = false;
        state.publish_config(disabled_cfg);

        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        for _ in 0..40 {
            if stopped.load(Ordering::SeqCst) && closed.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            stopped.load(Ordering::SeqCst),
            "recorder must be stopped when voice.enabled becomes false"
        );
        assert!(
            closed.load(Ordering::SeqCst),
            "ASR client must be closed when voice.enabled becomes false"
        );
        let unreg = registrar.unregistered.lock().unwrap().clone();
        assert!(unreg.contains(&f9));
        assert!(unreg.contains(&CANCEL_COMBO));

        shutdown.cancel();
        let _ = handle.await;
    }

    struct BurstAsrClient {
        results_tx: broadcast::Sender<AsrResult>,
    }

    #[async_trait]
    impl AsrClient for BurstAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            Ok(())
        }
        async fn send_audio(&self, _pcm: &[u8], _is_last: bool) -> Result<(), AsrError> {
            Ok(())
        }
        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }
        async fn wait_final(&self) -> Result<(), AsrError> {
            Ok(())
        }
        fn last_text(&self) -> String {
            String::new()
        }
        async fn close(&self) -> Result<(), AsrError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn result_log_listener_recovers_from_broadcast_lag_and_logs_final() {
        let dir = tempdir().unwrap();
        let mut cfg = base_config("toggle", 10);
        cfg.voice.commands.hold = "装进口袋".into();
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        // Capacity 4 makes overflowing broadcast easy and deterministic.
        let (results_tx, _) = broadcast::channel(4);
        let client = Arc::new(BurstAsrClient {
            results_tx: results_tx.clone(),
        });
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![client]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(state.clone(), registry, rec_factory, registrar, output);
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        // Ensure spawned result listener is subscribed and parked.
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Burst more than channel capacity (4) synchronously to trigger RecvError::Lagged,
        // A late final must still reach live text and mark the log without
        // duplicating the transcript in copyable diagnostics.
        for i in 0..12 {
            let _ = results_tx.send(AsrResult {
                text: format!("partial-{i}"),
                is_final: false,
                error: None,
            });
        }
        let _ = results_tx.send(AsrResult {
            text: "滞后后的最终结果".to_string(),
            is_final: true,
            error: None,
        });

        let mut saw_final = false;
        for _ in 0..30 {
            if state
                .recent_logs()
                .iter()
                .any(|l| l.contains("已收到识别结果"))
                && state.current_partial_text() == "滞后后的最终结果"
            {
                saw_final = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            saw_final,
            "result log listener must continue after RecvError::Lagged"
        );
        assert!(
            !state
                .recent_logs()
                .iter()
                .any(|l| l.contains("滞后后的最终结果"))
        );
        let _ = results_tx.send(AsrResult {
            text: "纸条测试正文，装进口袋。".into(),
            is_final: true,
            error: None,
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !state.recent_logs().iter().any(|l| l.contains("收到纸条口令")) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!state.recent_logs().iter().any(|l| l.contains("纸条测试正文")));

        shutdown.cancel();
        let _ = handle.await;
    }

    struct StreamingPartialAsrClient {
        results_tx: broadcast::Sender<AsrResult>,
        final_text: String,
        text_store: Mutex<String>,
        final_notify: Notify,
    }

    impl StreamingPartialAsrClient {
        fn new(final_text: &str) -> Arc<Self> {
            let (results_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                results_tx,
                final_text: final_text.to_string(),
                text_store: Mutex::new(String::new()),
                final_notify: Notify::new(),
            })
        }
    }

    #[async_trait]
    impl AsrClient for StreamingPartialAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            Ok(())
        }

        async fn send_audio(&self, _pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
            if is_last {
                let text = self.final_text.clone();
                *self.text_store.lock().unwrap() = text.clone();
                let _ = self.results_tx.send(AsrResult {
                    text,
                    is_final: true,
                    error: None,
                });
                self.final_notify.notify_waiters();
            }
            Ok(())
        }

        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }

        async fn wait_final(&self) -> Result<(), AsrError> {
            if !self.text_store.lock().unwrap().is_empty() {
                return Ok(());
            }
            self.final_notify.notified().await;
            Ok(())
        }

        fn last_text(&self) -> String {
            self.text_store.lock().unwrap().clone()
        }

        async fn close(&self) -> Result<(), AsrError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn streaming_partial_result_updates_app_state_and_clears_on_finish() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut partial_rx = state.partial_text_rx();
        let mut tr_rx = state.transcription_rx();

        let client = StreamingPartialAsrClient::new("你好世界");
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![client.clone()]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(state.clone(), registry, rec_factory, registrar, output);
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        // Wait until the results() listener task is subscribed.
        for _ in 0..50 {
            if client.results_tx.receiver_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(client.results_tx.receiver_count() > 0);

        let _ = client.results_tx.send(AsrResult {
            text: "你好".to_string(),
            is_final: false,
            error: None,
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            if *partial_rx.borrow_and_update() == "你好" {
                break;
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "timed out waiting for partial_text == \"你好\", got {:?}",
                state.current_partial_text()
            );
            tokio::time::timeout(rem, partial_rx.changed())
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(state.current_partial_text(), "你好");

        // Stop recording and wait for final transcription and Idle state.
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "你好世界");

        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        assert_eq!(state.current_partial_text(), "");
        assert_eq!(&*partial_rx.borrow_and_update(), "");

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn multi_session_partial_text_isolated_and_clears_on_escape_and_error() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 120);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut partial_rx = state.partial_text_rx();

        let client1 = StreamingPartialAsrClient::new("第一句完成");
        let client2 = StreamingPartialAsrClient::new("第二句完成");
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![
            client1.clone(),
            client2.clone(),
        ]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(state.clone(), registry, rec_factory, registrar, output);
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        // Start session 1
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        for _ in 0..50 {
            if client1.results_tx.receiver_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // Mid-recording final utterance also updates live partial_text (never freezes!).
        let _ = client1.results_tx.send(AsrResult {
            text: "第一句".to_string(),
            is_final: true,
            error: None,
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while *partial_rx.borrow_and_update() != "第一句" {
                partial_rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        // Enter StoppingDelayed for session 1, then press F9 again to start session 2 immediately.
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::StoppingDelayed, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        for _ in 0..50 {
            if client2.results_tx.receiver_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // Session 2 emits live partial; stale session 1 late partial & finish must not clobber it.
        let _ = client2.results_tx.send(AsrResult {
            text: "第二句实时".to_string(),
            is_final: false,
            error: None,
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while *partial_rx.borrow_and_update() != "第二句实时" {
                partial_rx.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        let _ = client1.results_tx.send(AsrResult {
            text: "过期会话1".to_string(),
            is_final: false,
            error: None,
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            state.current_partial_text(),
            "第二句实时",
            "stale session 1 partial/finish must never overwrite or clear session 2 partial_text"
        );

        // Escape cancels session 2 and clears partial_text immediately.
        tx.send(HotkeyEvent {
            combo: CANCEL_COMBO,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        assert_eq!(state.current_partial_text(), "");

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn empty_asr_config_fails_before_starting_recorder() {
        let dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.voice.mode = "toggle".to_string();
        cfg.voice.push_to_talk = "F9".to_string();

        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let registry = Arc::new(MockAsrRegistry::with_clients(Vec::new()));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory.clone(),
            registrar,
            output,
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        tx.send(HotkeyEvent {
            combo: parse_hotkey("F9").unwrap(),
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        wait_for_state(&state, VoiceState::Error, Duration::from_secs(1)).await;
        assert_eq!(state.current_status().detail, "未配置语音引擎 (ASR)");
        assert_eq!(
            rec_factory.starts.load(Ordering::SeqCst),
            0,
            "recorder must not start when no ASR provider is configured"
        );
        assert_eq!(state.current_partial_text(), "");

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn rebind_hotkey_from_f9_to_alt_super_hot_reloads_and_stops_accepting_f9() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::from_millis(5),
            "换绑成功",
        )]));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory.clone(),
            registrar.clone(),
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        let alt_super = parse_hotkey("Alt+Super").unwrap();

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(registrar.registered.lock().unwrap().contains(&f9));

        // Publish rebind to "Alt + Super" (with spaces around '+').
        let mut updated = cfg;
        updated.voice.push_to_talk = "Alt + Super".to_string();
        state.publish_config(updated);

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            registrar.unregistered.lock().unwrap().contains(&f9),
            "old F9 hotkey must be unregistered on rebind"
        );
        assert!(
            registrar.registered.lock().unwrap().contains(&alt_super),
            "new Alt+Super hotkey must be registered on rebind"
        );
        assert!(
            state
                .recent_logs()
                .iter()
                .any(|line| line.contains("Alt+Super")),
            "hotkey rebind must be logged for user visibility"
        );

        // Old F9 must no longer trigger recording.
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rec_factory.starts.load(Ordering::SeqCst), 0);
        assert_eq!(state.current_status().state, VoiceState::Idle);

        // New Alt+Super starts and stops recording and dispatches text.
        tx.send(HotkeyEvent {
            combo: alt_super,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: alt_super,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(*output.pasted.lock().unwrap(), vec!["换绑成功".to_string()]);

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn asr_connect_panic_transitions_out_of_connecting_to_error() {
        struct PanickingAsrClient;

        #[async_trait]
        impl AsrClient for PanickingAsrClient {
            async fn connect(&self) -> Result<(), AsrError> {
                panic!("simulated TLS provider panic");
            }
            async fn send_audio(&self, _pcm: &[u8], _is_last: bool) -> Result<(), AsrError> {
                Ok(())
            }
            fn results(&self) -> broadcast::Receiver<AsrResult> {
                broadcast::channel(4).1
            }
            async fn wait_final(&self) -> Result<(), AsrError> {
                Ok(())
            }
            fn last_text(&self) -> String {
                String::new()
            }
            async fn close(&self) -> Result<(), AsrError> {
                Ok(())
            }
        }

        struct PanickingAsrRegistry;

        impl AsrRegistry for PanickingAsrRegistry {
            fn provider_types(&self) -> Vec<String> {
                vec!["doubao".to_string()]
            }
            fn all_meta(&self) -> BTreeMap<String, crate::ProviderMeta> {
                BTreeMap::new()
            }
            fn create(
                &self,
                _provider_type: &str,
                _common: AsrCommon,
                _cfg: BTreeMap<String, String>,
            ) -> Result<Arc<dyn AsrClient>, AsrError> {
                Ok(Arc::new(PanickingAsrClient))
            }
        }

        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            Arc::new(PanickingAsrRegistry),
            rec_factory,
            registrar,
            output,
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        tokio::time::sleep(Duration::from_millis(30)).await;
        tx.send(HotkeyEvent {
            combo: parse_hotkey("F9").unwrap(),
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        wait_for_state(&state, VoiceState::Error, Duration::from_secs(1)).await;
        assert!(
            state.current_status().detail.contains("异常中止"),
            "unexpected detail: {:?}",
            state.current_status().detail
        );

        shutdown.cancel();
        let _ = handle.await;
    }

    struct RecordingAsrRegistry {
        captured: Arc<Mutex<Vec<AsrCommon>>>,
        responses: Mutex<std::collections::VecDeque<String>>,
    }

    impl AsrRegistry for RecordingAsrRegistry {
        fn provider_types(&self) -> Vec<String> {
            vec!["doubao".to_string()]
        }
        fn all_meta(&self) -> BTreeMap<String, crate::ProviderMeta> {
            BTreeMap::new()
        }
        fn create(
            &self,
            _provider_type: &str,
            common: AsrCommon,
            _cfg: BTreeMap<String, String>,
        ) -> Result<Arc<dyn AsrClient>, AsrError> {
            self.captured.lock().unwrap().push(common);
            let text = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            Ok(MockAsrClient::new(
                Duration::ZERO,
                Duration::from_millis(5),
                &text,
            ))
        }
    }

    #[tokio::test]
    async fn recording_scopes_and_prompt_data_do_not_follow_the_foreground_window() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        state.set_word("Plum", "星河", "StarBridge").unwrap();
        state.seed_recent_transcriptions(["普通听写".into()]);
        let mut events = state.transcription_rx();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let registry = Arc::new(RecordingAsrRegistry {
            captured: captured.clone(),
            responses: Mutex::new(["调用星河。".into(), "调用星河。".into()].into()),
        });
        let output = Arc::new(MockOutputDispatcher::default());
        *output.project.lock().unwrap() = ("Plum".into(), "readTodos".into());
        let (tx, rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();
        let press = || {
            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
        };
        for (expected, private) in [("调用 StarBridge。", true), ("调用星河。", false)] {
            press().await.unwrap();
            wait_for_state(&state, VoiceState::Recording, Duration::from_secs(2)).await;
            *output.project.lock().unwrap() = Default::default();
            tokio::time::sleep(Duration::from_millis(35)).await;
            press().await.unwrap();
            let evt = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(evt.text, expected);
            assert_eq!(evt.local_only, private);
            wait_for_state(&state, VoiceState::Idle, Duration::from_secs(2)).await;
        }
        shutdown.cancel();
        let _ = handle.await;
        let calls = captured.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].recent_context.is_empty());
        assert_eq!(calls[1].recent_context, ["普通听写"]);
        assert!(
            !calls[0]
                .hotwords
                .iter()
                .any(|s| matches!(s.as_str(), "Plum" | "readTodos" | "StarBridge"))
        );
    }

    #[tokio::test]
    async fn revocation_when_project_hint_is_pending_beats_old_recording() {
        let dir = tempdir().unwrap();
        let state = AppState::new(base_config("toggle", 0), dir.path().join("stats.json"));
        state.set_word("Koe", "备忘", "OldName").unwrap();
        let output = Arc::new(MockOutputDispatcher {
            project: Mutex::new(("Koe".into(), String::new())),
            forget_during_hint: Some(state.clone()),
            ..Default::default()
        });
        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::ZERO,
            "调用星河，不对，是 StarBridge。",
        )]));
        let coordinator = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            output,
        );
        let (tx, rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let run = tokio::spawn(coordinator.run(rx, shutdown.clone()));
        let limit = Duration::from_secs(1);
        let mut history = state.transcription_rx();
        tx.send(press_record()).await.unwrap();
        wait_for_state(&state, VoiceState::Recording, limit).await;
        assert!(
            state.word_list().is_empty(),
            "hint callback did not clear the book"
        );
        tx.send(press_record()).await.unwrap();
        let done = tokio::time::timeout(limit, history.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(done.text, "调用 StarBridge。");
        wait_for_state(&state, VoiceState::Idle, limit).await;
        shutdown.cancel();
        run.await.unwrap();
        assert!(state.word_list().is_empty());
        assert!(!dir.path().join("project-memory.json").exists());
    }

    #[test]
    fn forgetting_during_recording_discards_late_learning_and_provisionals() {
        let dir = tempdir().unwrap();
        let cfg = base_config("toggle", 0);
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));
        let project = state.start_project(
            &cfg.voice,
            ("Plum".into(), String::new()),
            state.memory_epoch(),
        );
        let raw = "调用星河，不对，是 StarBridge。";
        state.clear_resay();
        let prepare = |done| {
            prepare_with_commands(
                &state,
                &state.commands(),
                &Route {
                    project: project.clone(),
                    target: state.desk.target(),
                },
                raw,
                done,
                false,
                &[],
                &[],
            )
        };
        assert!(prepare(false).0.is_empty());
        let (draft, evidence) = prepare(true);
        assert_eq!(draft.history(), "调用 StarBridge。");
        assert!(evidence.local_only());
        state.accept_resay(evidence);
        assert!(state.word_list().is_empty());
    }

    #[tokio::test]
    async fn voice_coordinator_passes_doubao_v2_context_and_tidies_output() {

        let dir = tempdir().unwrap();
        let mut cfg = base_config("toggle", 0);
        cfg.voice.enable_ddc = true;
        cfg.voice.tidy_text = true;
        cfg.voice.context_prompt = "Vibe Coding 场景".to_string();
        cfg.voice.recent_context_turns = 3;
        cfg.voice.hotwords = vec!["PipeWire".to_string(), "GitHub Actions".to_string()];

        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let captured = Arc::new(Mutex::new(Vec::new()));
        let registry = Arc::new(RecordingAsrRegistry {
            captured: captured.clone(),
            responses: Mutex::new(std::collections::VecDeque::from([
                "嗯，那个，帮我修一下 pipewire 的配置 ，， 谢谢".to_string(),
                "呃，再跑一遍 github actions 检查".to_string(),
            ])),
        });
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            registrar,
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Session 1: messy input -> tidied output + stored into recent_transcriptions.
        for _ in 0..2 {
            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Session 2: must automatically carry Session 1's tidied text in recent_context.
        for _ in 0..2 {
            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;

        let pasted = output.pasted.lock().unwrap().clone();
        assert_eq!(
            pasted,
            vec![
                "帮我修一下 PipeWire 的配置，谢谢".to_string(),
                "再跑一遍 GitHub Actions 检查".to_string(),
            ]
        );

        let calls = captured.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].enable_ddc);
        assert_eq!(calls[0].context_prompt, "Vibe Coding 场景");
        assert!(calls[0].recent_context.is_empty());
        assert_eq!(
            calls[1].recent_context,
            vec!["帮我修一下 PipeWire 的配置，谢谢".to_string()]
        );

        shutdown.cancel();
        let _ = handle.await;
    }

    struct MetaAwareAsrRegistry {
        meta: BTreeMap<String, ProviderMeta>,
        clients: Mutex<VecDeque<Arc<dyn AsrClient>>>,
        selected_types: Arc<Mutex<Vec<String>>>,
    }

    impl AsrRegistry for MetaAwareAsrRegistry {
        fn provider_types(&self) -> Vec<String> {
            self.meta.keys().cloned().collect()
        }

        fn all_meta(&self) -> BTreeMap<String, ProviderMeta> {
            self.meta.clone()
        }

        fn create(
            &self,
            provider_type: &str,
            _common: AsrCommon,
            _cfg: BTreeMap<String, String>,
        ) -> Result<Arc<dyn AsrClient>, AsrError> {
            self.selected_types
                .lock()
                .unwrap()
                .push(provider_type.to_string());
            self.clients
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| AsrError::Config("no mock client left".to_string()))
        }
    }

    struct DeferredBatchAsrClient {
        send_last_called: Arc<std::sync::atomic::AtomicBool>,
        final_delay: Duration,
        final_text: String,
        text_store: Arc<Mutex<String>>,
        final_notify: Arc<Notify>,
        results_tx: broadcast::Sender<AsrResult>,
        closed: Arc<std::sync::atomic::AtomicBool>,
        close_notify: Arc<Notify>,
    }

    impl DeferredBatchAsrClient {
        fn new(final_delay: Duration, text: &str) -> Arc<Self> {
            let (results_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                send_last_called: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                final_delay,
                final_text: text.to_string(),
                text_store: Arc::new(Mutex::new(String::new())),
                final_notify: Arc::new(Notify::new()),
                results_tx,
                closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                close_notify: Arc::new(Notify::new()),
            })
        }
    }

    #[async_trait]
    impl AsrClient for DeferredBatchAsrClient {
        async fn connect(&self) -> Result<(), AsrError> {
            Ok(())
        }

        async fn send_audio(&self, _pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
            if is_last {
                self.send_last_called.store(true, Ordering::SeqCst);
                let text = self.final_text.clone();
                let delay = self.final_delay;
                let text_store = self.text_store.clone();
                let final_notify = self.final_notify.clone();
                let results_tx = self.results_tx.clone();
                tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    *text_store.lock().unwrap() = text.clone();
                    let _ = results_tx.send(AsrResult {
                        text,
                        is_final: true,
                        error: None,
                    });
                    final_notify.notify_waiters();
                });
            }
            Ok(())
        }

        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }

        async fn wait_final(&self) -> Result<(), AsrError> {
            assert!(
                self.send_last_called.load(Ordering::SeqCst),
                "batch ASR client must receive is_last=true before wait_final completes"
            );
            let notified = self.final_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.text_store.lock().unwrap().is_empty() {
                return Ok(());
            }
            notified.await;
            Ok(())
        }

        fn last_text(&self) -> String {
            self.text_store.lock().unwrap().clone()
        }

        async fn close(&self) -> Result<(), AsrError> {
            self.closed.store(true, Ordering::SeqCst);
            self.close_notify.notify_waiters();
            Ok(())
        }
    }

    fn mimo_and_doubao_config() -> Config {
        let mut cfg = Config::default();
        cfg.voice.mode = "toggle".to_string();
        cfg.voice.push_to_talk = "F9".to_string();
        cfg.voice.stop_delay_ms = 0;
        cfg.voice.auto_submit = true;
        cfg.asr_providers.push(AsrProviderConfig {
            name: "doubao-backup".to_string(),
            provider_type: "doubao".to_string(),
            default: false,
            app_key: "app".to_string(),
            access_key: "acc".to_string(),
            ..Default::default()
        });
        cfg.asr_providers.push(AsrProviderConfig {
            name: "mimo-primary".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            default: true,
            api_key: "sk-mimo".to_string(),
            ..Default::default()
        });
        cfg
    }

    fn batch_meta(provider_type: &str) -> BTreeMap<String, ProviderMeta> {
        let mut meta = BTreeMap::new();
        meta.insert(
            provider_type.to_string(),
            ProviderMeta {
                display_name: provider_type.to_string(),
                fields: Vec::new(),
                is_streaming: false,
                verification_badge: String::new(),
                category: crate::ProviderCategory::ChinaCloud,
                console_url: String::new(),
            },
        );
        meta.insert(
            "doubao".to_string(),
            ProviderMeta {
                display_name: "Doubao".to_string(),
                fields: Vec::new(),
                is_streaming: true,
                verification_badge: String::new(),
                category: crate::ProviderCategory::Streaming,
                console_url: String::new(),
            },
        );
        meta
    }

    #[tokio::test]
    async fn voice_coordinator_uses_active_non_doubao_provider_batch_flow() {
        let dir = tempdir().unwrap();
        let cfg = mimo_and_doubao_config();
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let client = DeferredBatchAsrClient::new(Duration::from_millis(120), "小米语音识别结果");
        let selected_types = Arc::new(Mutex::new(Vec::new()));
        let registry = Arc::new(MetaAwareAsrRegistry {
            meta: batch_meta("xiaomi-mimo-asr"),
            clients: Mutex::new(VecDeque::from([client.clone() as Arc<dyn AsrClient>])),
            selected_types: selected_types.clone(),
        });
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            rec_factory,
            registrar,
            output.clone(),
            VoiceTimeouts {
                wait_final: Duration::from_millis(40),
                wait_final_batch: Duration::from_secs(2),
                ..VoiceTimeouts::default()
            },
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Stopping, Duration::from_secs(1)).await;

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "小米语音识别结果");
        assert_eq!(ev.provider, "mimo-primary");

        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            *selected_types.lock().unwrap(),
            vec!["xiaomi-mimo-asr".to_string()]
        );
        assert!(client.send_last_called.load(Ordering::SeqCst));
        assert_eq!(
            *output.pasted.lock().unwrap(),
            vec!["小米语音识别结果".to_string()]
        );

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn voice_coordinator_cancels_inflight_batch_provider_on_escape() {
        let dir = tempdir().unwrap();
        let cfg = mimo_and_doubao_config();
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let client = DeferredBatchAsrClient::new(Duration::from_millis(200), "不应提交的迟到结果");
        let selected_types = Arc::new(Mutex::new(Vec::new()));
        let registry = Arc::new(MetaAwareAsrRegistry {
            meta: batch_meta("xiaomi-mimo-asr"),
            clients: Mutex::new(VecDeque::from([client.clone() as Arc<dyn AsrClient>])),
            selected_types: selected_types.clone(),
        });
        let rec_factory = Arc::new(MockRecorderFactory::new(0));
        let registrar = Arc::new(MockHotkeyRegistrar::default());
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            rec_factory,
            registrar.clone(),
            output.clone(),
            VoiceTimeouts {
                wait_final: Duration::from_millis(40),
                wait_final_batch: Duration::from_secs(5),
                ..VoiceTimeouts::default()
            },
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));

        let f9 = parse_hotkey("F9").unwrap();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Stopping, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: CANCEL_COMBO,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        let close_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            let notified = client.close_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if client.closed.load(Ordering::SeqCst) {
                break;
            }
            let rem = close_deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "client.close() must be called when Escape cancels Stopping"
            );
            tokio::time::timeout(rem, notified)
                .await
                .expect("client.close() must be called when Escape cancels Stopping");
        }
        assert!(client.closed.load(Ordering::SeqCst));

        // Wait past the delayed batch final emission and ensure late text is suppressed.
        tokio::time::sleep(Duration::from_millis(260)).await;
        assert_eq!(
            *selected_types.lock().unwrap(),
            vec!["xiaomi-mimo-asr".to_string()]
        );
        assert!(output.pasted.lock().unwrap().is_empty());
        assert!(output.copied.lock().unwrap().is_empty());
        assert!(tr_rx.try_recv().is_err());
        assert!(registrar.unregistered.lock().unwrap().contains(&CANCEL_COMBO));

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn custom_command_mode_selects_streaming_or_batch_timeout() {
        let dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.voice.mode = "toggle".to_string();
        cfg.voice.push_to_talk = "F9".to_string();
        cfg.voice.stop_delay_ms = 0;

        let mut meta = BTreeMap::new();
        meta.insert(
            "custom-command".to_string(),
            ProviderMeta {
                display_name: "Custom Command".to_string(),
                fields: Vec::new(),
                is_streaming: false,
                verification_badge: String::new(),
                category: crate::ProviderCategory::LocalAndCustom,
                console_url: String::new(),
            },
        );

        let stream_client = DeferredBatchAsrClient::new(Duration::from_millis(120), "流式超时");
        let batch_client = DeferredBatchAsrClient::new(Duration::from_millis(120), "批处理成功");
        let registry = Arc::new(MetaAwareAsrRegistry {
            meta,
            clients: Mutex::new(VecDeque::from([
                stream_client as Arc<dyn AsrClient>,
                batch_client as Arc<dyn AsrClient>,
            ])),
            selected_types: Arc::new(Mutex::new(Vec::new())),
        });

        cfg.asr_providers.push(AsrProviderConfig {
            name: "cmd-stream".to_string(),
            provider_type: "custom-command".to_string(),
            mode: "pcm_stream".to_string(),
            default: true,
            ..Default::default()
        });
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));
        let coord = VoiceCoordinator::with_timeouts(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
            VoiceTimeouts {
                wait_final: Duration::from_millis(40),
                wait_final_batch: Duration::from_secs(2),
                ..VoiceTimeouts::default()
            },
        );
        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        // pcm_stream uses wait_final (40ms) -> times out against 120ms client.
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Error, Duration::from_secs(1)).await;
        assert!(state.current_status().detail.contains("识别超时"));

        // Switch to batch mode (wav_file) -> uses wait_final_batch (2s) -> succeeds.
        cfg.asr_providers[0].mode = "wav_file".to_string();
        state.publish_config(cfg);
        let mut tr_rx = state.transcription_rx();
        tokio::time::sleep(Duration::from_millis(20)).await;

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "批处理成功");
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;

        shutdown.cancel();
        let _ = handle.await;
    }

    struct FailoverMockClient {
        connect_delay: Duration,
        connect_err: Option<AsrError>,
        wait_final_err: Option<AsrError>,
        final_text: String,
        received_pcm: Arc<Mutex<Vec<u8>>>,
        text_store: Mutex<String>,
        results_tx: broadcast::Sender<AsrResult>,
        closed: Arc<std::sync::atomic::AtomicBool>,
    }

    impl FailoverMockClient {
        fn new(
            connect_delay: Duration,
            connect_err: Option<AsrError>,
            wait_final_err: Option<AsrError>,
            final_text: &str,
        ) -> Arc<Self> {
            let (results_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                connect_delay,
                connect_err,
                wait_final_err,
                final_text: final_text.to_string(),
                received_pcm: Arc::new(Mutex::new(Vec::new())),
                text_store: Mutex::new(String::new()),
                results_tx,
                closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            })
        }
    }

    #[async_trait]
    impl AsrClient for FailoverMockClient {
        async fn connect(&self) -> Result<(), AsrError> {
            if !self.connect_delay.is_zero() {
                tokio::time::sleep(self.connect_delay).await;
            }
            if let Some(err) = &self.connect_err {
                return Err(err.clone());
            }
            Ok(())
        }

        async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
            self.received_pcm.lock().unwrap().extend_from_slice(pcm);
            if is_last && self.wait_final_err.is_none() {
                *self.text_store.lock().unwrap() = self.final_text.clone();
            }
            Ok(())
        }

        fn results(&self) -> broadcast::Receiver<AsrResult> {
            self.results_tx.subscribe()
        }

        async fn wait_final(&self) -> Result<(), AsrError> {
            if let Some(err) = &self.wait_final_err {
                return Err(err.clone());
            }
            Ok(())
        }

        fn last_text(&self) -> String {
            self.text_store.lock().unwrap().clone()
        }

        async fn close(&self) -> Result<(), AsrError> {
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    struct KeyedAsrRegistry {
        clients: Mutex<BTreeMap<String, Arc<dyn AsrClient>>>,
    }

    impl AsrRegistry for KeyedAsrRegistry {
        fn provider_types(&self) -> Vec<String> {
            self.clients.lock().unwrap().keys().cloned().collect()
        }

        fn all_meta(&self) -> BTreeMap<String, ProviderMeta> {
            BTreeMap::new()
        }

        fn create(
            &self,
            provider_type: &str,
            _common: AsrCommon,
            _cfg: BTreeMap<String, String>,
        ) -> Result<Arc<dyn AsrClient>, AsrError> {
            self.clients
                .lock()
                .unwrap()
                .remove(provider_type)
                .ok_or_else(|| AsrError::Config(format!("missing client for {provider_type}")))
        }
    }

    fn failover_config() -> Config {
        let mut cfg = Config::default();
        cfg.voice.mode = "toggle".to_string();
        cfg.voice.push_to_talk = "F9".to_string();
        cfg.voice.stop_delay_ms = 0;
        cfg.voice.auto_submit = true;
        cfg.voice.backup_provider = "xiaomi-mimo-asr".to_string();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "doubao-primary".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            ..Default::default()
        });
        cfg.asr_providers.push(AsrProviderConfig {
            name: "mimo-backup".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            default: false,
            api_key: "sk-mimo".to_string(),
            ..Default::default()
        });
        cfg
    }

    #[tokio::test]
    async fn voice_coordinator_auto_fails_over_to_backup_provider_using_recorded_pcm() {
        // Neither an empty reply nor a partial clipboard command is a final result.
        for partial in ["", "交接文档放在，猫猫，叼过来", "切换到微蓝，Wayland。"]
        {
            let dir = tempdir().unwrap();
            let mut cfg = failover_config();
            cfg.voice.replacements.push(crate::TextReplacement {
                from: "AS2".to_string(),
                to: "ASR".to_string(),
            });
            let state = AppState::new(cfg, dir.path().join("stats.json"));
            let mut tr_rx = state.transcription_rx();

            let primary = FailoverMockClient::new(
                Duration::ZERO,
                None,
                Some(AsrError::Network("socket reset".to_string())),
                "",
            );
            *primary.text_store.lock().unwrap() = partial.into();
            let backup = FailoverMockClient::new(
                Duration::ZERO,
                None,
                None,
                "回退 AS2 成功，安装道客，Docker。",
            );
            let backup_pcm = backup.received_pcm.clone();
            let backup_closed = backup.closed.clone();
            let mut map: BTreeMap<String, Arc<dyn AsrClient>> = BTreeMap::new();
            map.insert("doubao".to_string(), primary);
            map.insert("xiaomi-mimo-asr".to_string(), backup);
            let registry = Arc::new(KeyedAsrRegistry {
                clients: Mutex::new(map),
            });
            let output = Arc::new(MockOutputDispatcher::default());

            let (tx, rx) = mpsc::channel(32);
            let shutdown = CancellationToken::new();
            let coord = VoiceCoordinator::new(
                state.clone(),
                registry,
                Arc::new(MockRecorderFactory::new(0)),
                Arc::new(MockHotkeyRegistrar::default()),
                output.clone(),
            );
            let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
            let f9 = parse_hotkey("F9").unwrap();

            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();
            wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
            // Allow recorder chunk [1,2,3,4] to flow to primary and recorded_pcm.
            tokio::time::sleep(Duration::from_millis(30)).await;

            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();

            let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ev.text, "回退 ASR 成功，安装 Docker。");
            assert_eq!(ev.provider, "mimo-backup");
            wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
            assert_eq!(*backup_pcm.lock().unwrap(), vec![1, 2, 3, 4, 5, 6]);
            assert!(backup_closed.load(Ordering::SeqCst));
            let logs = state.recent_logs();
            assert!(
                logs.iter()
                    .any(|l| l.contains("主引擎 (doubao-primary) 失败，正在用已录音频自动回退到备用引擎 (mimo-backup)...")),
                "unexpected logs: {logs:?}"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert_eq!(
                *output.pasted.lock().unwrap(),
                vec!["回退 ASR 成功，安装 Docker。"]
            );

            shutdown.cancel();
            let _ = handle.await;
        }

        // Case 2: primary fails during connect; backup still receives exact recorded PCM.
        {
            let dir = tempdir().unwrap();
            let cfg = failover_config();
            let state = AppState::new(cfg, dir.path().join("stats.json"));
            let mut tr_rx = state.transcription_rx();

            let primary = FailoverMockClient::new(
                Duration::from_millis(30),
                Some(AsrError::Network("connect refused".to_string())),
                None,
                "",
            );
            let backup =
                FailoverMockClient::new(Duration::ZERO, None, None, "连接失败后回退成功");
            let backup_pcm = backup.received_pcm.clone();
            let backup_closed = backup.closed.clone();
            let mut map: BTreeMap<String, Arc<dyn AsrClient>> = BTreeMap::new();
            map.insert("doubao".to_string(), primary);
            map.insert("xiaomi-mimo-asr".to_string(), backup);
            let registry = Arc::new(KeyedAsrRegistry {
                clients: Mutex::new(map),
            });
            let output = Arc::new(MockOutputDispatcher::default());

            let (tx, rx) = mpsc::channel(32);
            let shutdown = CancellationToken::new();
            let coord = VoiceCoordinator::new(
                state.clone(),
                registry,
                Arc::new(MockRecorderFactory::new(0)),
                Arc::new(MockHotkeyRegistrar::default()),
                output.clone(),
            );
            let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
            let f9 = parse_hotkey("F9").unwrap();

            tx.send(HotkeyEvent {
                combo: f9,
                kind: HotkeyEventKind::KeyDown,
                at: Instant::now(),
            })
            .await
            .unwrap();

            let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ev.text, "连接失败后回退成功");
            assert_eq!(ev.provider, "mimo-backup");
            wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
            let got_pcm = backup_pcm.lock().unwrap().clone();
            assert_eq!(got_pcm, vec![1, 2, 3, 4, 5, 6]);
            assert!(backup_closed.load(Ordering::SeqCst));

            shutdown.cancel();
            let _ = handle.await;
        }
    }

    #[tokio::test]
    async fn voice_coordinator_auto_failover_combines_error_when_backup_also_fails() {
        let dir = tempdir().unwrap();
        let cfg = failover_config();
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        let primary = FailoverMockClient::new(
            Duration::ZERO,
            None,
            Some(AsrError::Network("primary down".to_string())),
            "",
        );
        let backup = FailoverMockClient::new(
            Duration::ZERO,
            Some(AsrError::Network("backup down".to_string())),
            None,
            "",
        );
        let mut map: BTreeMap<String, Arc<dyn AsrClient>> = BTreeMap::new();
        map.insert("doubao".to_string(), primary);
        map.insert("xiaomi-mimo-asr".to_string(), backup);
        let registry = Arc::new(KeyedAsrRegistry {
            clients: Mutex::new(map),
        });

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        wait_for_state(&state, VoiceState::Error, Duration::from_secs(2)).await;
        let detail = state.current_status().detail;
        assert!(
            detail.contains("doubao-primary") && detail.contains("mimo-backup"),
            "expected combined error mentioning both engines, got: {detail:?}"
        );

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn voice_coordinator_applies_custom_text_replacements_before_output() {
        let dir = tempdir().unwrap();
        let mut cfg = base_config("toggle", 0);
        cfg.voice.tidy_text = false;
        cfg.voice.replacements.push(crate::TextReplacement {
            from: "AS2".to_string(),
            to: "ASR".to_string(),
        });
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let registry = Arc::new(MockAsrRegistry::with_clients(vec![MockAsrClient::new(
            Duration::ZERO,
            Duration::from_millis(5),
            "使用 AS2 引擎",
        )]));
        let output = Arc::new(MockOutputDispatcher::default());

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            output.clone(),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "使用 ASR 引擎");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(*output.pasted.lock().unwrap(), vec!["使用 ASR 引擎"]);

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn voice_coordinator_skips_last_text_when_canceled_in_spawn_finish() {
        let dir = tempdir().unwrap();
        let cfg = mimo_and_doubao_config();
        let state = AppState::new(cfg, dir.path().join("stats.json"));

        let last_text_calls = Arc::new(AtomicUsize::new(0));
        // Block wait_final via a deferred batch client wrapper that counts last_text().
        struct CountingDeferredClient {
            inner: Arc<DeferredBatchAsrClient>,
            last_text_calls: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl AsrClient for CountingDeferredClient {
            async fn connect(&self) -> Result<(), AsrError> {
                self.inner.connect().await
            }
            async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
                self.inner.send_audio(pcm, is_last).await
            }
            fn results(&self) -> broadcast::Receiver<AsrResult> {
                self.inner.results()
            }
            async fn wait_final(&self) -> Result<(), AsrError> {
                self.inner.wait_final().await
            }
            fn last_text(&self) -> String {
                self.last_text_calls.fetch_add(1, Ordering::SeqCst);
                self.inner.last_text()
            }
            async fn close(&self) -> Result<(), AsrError> {
                self.inner.close().await
            }
        }
        let deferred = DeferredBatchAsrClient::new(Duration::from_millis(300), "迟到文本");
        let counting = Arc::new(CountingDeferredClient {
            inner: deferred.clone(),
            last_text_calls: last_text_calls.clone(),
        });
        let registry = Arc::new(MetaAwareAsrRegistry {
            meta: batch_meta("xiaomi-mimo-asr"),
            clients: Mutex::new(VecDeque::from([counting as Arc<dyn AsrClient>])),
            selected_types: Arc::new(Mutex::new(Vec::new())),
        });

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Stopping, Duration::from_secs(1)).await;

        tx.send(HotkeyEvent {
            combo: CANCEL_COMBO,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            last_text_calls.load(Ordering::SeqCst),
            0,
            "client.last_text() must not be called when canceled"
        );
        assert!(deferred.closed.load(Ordering::SeqCst));

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn voice_coordinator_chunks_streaming_backup_failover_audio() {
        struct LargeRecorderFactory {
            chunks: Mutex<VecDeque<Vec<u8>>>,
            remaining: Mutex<Vec<u8>>,
        }

        impl AudioRecorderFactory for LargeRecorderFactory {
            fn start(
                &self,
                _device: Option<&str>,
                _gain: i32,
            ) -> std::io::Result<Box<dyn AudioRecorder>> {
                Ok(Box::new(MockRecorder {
                    chunks: self.chunks.lock().unwrap().clone(),
                    remaining: self.remaining.lock().unwrap().clone(),
                }))
            }

            fn list_devices(&self) -> std::io::Result<Vec<String>> {
                Ok(vec!["large-mock".to_string()])
            }
        }

        struct ChunkRecordingClient {
            frames: Arc<Mutex<Vec<(usize, bool)>>>,
            pcm: Arc<Mutex<Vec<u8>>>,
            text: Mutex<String>,
            reply: String,
            tx: broadcast::Sender<AsrResult>,
        }

        #[async_trait]
        impl AsrClient for ChunkRecordingClient {
            async fn connect(&self) -> Result<(), AsrError> {
                Ok(())
            }
            async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
                self.frames.lock().unwrap().push((pcm.len(), is_last));
                self.pcm.lock().unwrap().extend_from_slice(pcm);
                if is_last {
                    *self.text.lock().unwrap() = self.reply.clone();
                }
                Ok(())
            }
            fn results(&self) -> broadcast::Receiver<AsrResult> {
                self.tx.subscribe()
            }
            async fn wait_final(&self) -> Result<(), AsrError> {
                Ok(())
            }
            fn last_text(&self) -> String {
                self.text.lock().unwrap().clone()
            }
            async fn close(&self) -> Result<(), AsrError> {
                Ok(())
            }
        }

        let dir = tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.voice.mode = "toggle".to_string();
        cfg.voice.push_to_talk = "F9".to_string();
        cfg.voice.stop_delay_ms = 0;
        cfg.voice.backup_provider = "doubao".to_string();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "mimo-primary".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            default: true,
            ..Default::default()
        });
        cfg.asr_providers.push(AsrProviderConfig {
            name: "doubao-backup".to_string(),
            provider_type: "doubao".to_string(),
            default: false,
            ..Default::default()
        });
        let state = AppState::new(cfg, dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();

        let primary = FailoverMockClient::new(
            Duration::ZERO,
            None,
            Some(AsrError::Protocol("primary error".to_string())),
            "",
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let pcm = Arc::new(Mutex::new(Vec::new()));
        let (tx_res, _) = broadcast::channel(8);
        let backup = Arc::new(ChunkRecordingClient {
            frames: frames.clone(),
            pcm: pcm.clone(),
            text: Mutex::new(String::new()),
            reply: "流式分片回退成功".to_string(),
            tx: tx_res,
        });

        let mut clients: BTreeMap<String, Arc<dyn AsrClient>> = BTreeMap::new();
        clients.insert("xiaomi-mimo-asr".to_string(), primary);
        clients.insert("doubao".to_string(), backup);
        let registry = Arc::new(MetaAwareKeyedRegistry {
            meta: batch_meta("xiaomi-mimo-asr"),
            clients: Mutex::new(clients),
        });

        struct MetaAwareKeyedRegistry {
            meta: BTreeMap<String, ProviderMeta>,
            clients: Mutex<BTreeMap<String, Arc<dyn AsrClient>>>,
        }
        impl AsrRegistry for MetaAwareKeyedRegistry {
            fn provider_types(&self) -> Vec<String> {
                self.meta.keys().cloned().collect()
            }
            fn all_meta(&self) -> BTreeMap<String, ProviderMeta> {
                self.meta.clone()
            }
            fn create(
                &self,
                provider_type: &str,
                _common: AsrCommon,
                _cfg: BTreeMap<String, String>,
            ) -> Result<Arc<dyn AsrClient>, AsrError> {
                self.clients
                    .lock()
                    .unwrap()
                    .remove(provider_type)
                    .ok_or_else(|| AsrError::Config(format!("missing {provider_type}")))
            }
        }

        // Total 16001 bytes (odd trailing byte must be trimmed to 16000 bytes -> 6400, 6400, 3200).
        let mut expected_pcm = Vec::with_capacity(16000);
        expected_pcm.extend(vec![1u8; 5000]);
        expected_pcm.extend(vec![2u8; 5000]);
        expected_pcm.extend(vec![3u8; 5001]);
        expected_pcm.extend(vec![4u8; 999]);
        let rec_factory = Arc::new(LargeRecorderFactory {
            chunks: Mutex::new(VecDeque::from([
                vec![1u8; 5000],
                vec![2u8; 5000],
                vec![3u8; 5001],
            ])),
            remaining: Mutex::new(vec![4u8; 1000]),
        });

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            rec_factory,
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(2), tr_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "流式分片回退成功");
        assert_eq!(ev.provider, "doubao-backup");
        wait_for_state(&state, VoiceState::Idle, Duration::from_secs(1)).await;

        let got_frames = frames.lock().unwrap().clone();
        assert_eq!(got_frames, vec![(6400, false), (6400, false), (3200, true)]);
        assert_eq!(*pcm.lock().unwrap(), expected_pcm);

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn voice_coordinator_skips_wait_final_on_send_final_failure_and_fails_over_immediately() {
        struct SendFinalFailingClient {
            wait_final_calls: Arc<AtomicUsize>,
            tx: broadcast::Sender<AsrResult>,
        }

        #[async_trait]
        impl AsrClient for SendFinalFailingClient {
            async fn connect(&self) -> Result<(), AsrError> {
                Ok(())
            }
            async fn send_audio(&self, _pcm: &[u8], is_last: bool) -> Result<(), AsrError> {
                if is_last {
                    return Err(AsrError::Network("broken pipe".to_string()));
                }
                Ok(())
            }
            fn results(&self) -> broadcast::Receiver<AsrResult> {
                self.tx.subscribe()
            }
            async fn wait_final(&self) -> Result<(), AsrError> {
                self.wait_final_calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(15)).await;
                Ok(())
            }
            fn last_text(&self) -> String {
                String::new()
            }
            async fn close(&self) -> Result<(), AsrError> {
                Ok(())
            }
        }

        let dir = tempdir().unwrap();
        let state = AppState::new(failover_config(), dir.path().join("stats.json"));
        let mut tr_rx = state.transcription_rx();
        let wait_final_calls = Arc::new(AtomicUsize::new(0));
        let (tx_res, _) = broadcast::channel(8);
        let primary = Arc::new(SendFinalFailingClient {
            wait_final_calls: wait_final_calls.clone(),
            tx: tx_res,
        });
        let backup = FailoverMockClient::new(Duration::ZERO, None, None, "极速回退成功");
        let mut map: BTreeMap<String, Arc<dyn AsrClient>> = BTreeMap::new();
        map.insert("doubao".to_string(), primary);
        map.insert("xiaomi-mimo-asr".to_string(), backup);
        let registry = Arc::new(KeyedAsrRegistry {
            clients: Mutex::new(map),
        });

        let (tx, rx) = mpsc::channel(32);
        let shutdown = CancellationToken::new();
        let coord = VoiceCoordinator::new(
            state.clone(),
            registry,
            Arc::new(MockRecorderFactory::new(0)),
            Arc::new(MockHotkeyRegistrar::default()),
            Arc::new(MockOutputDispatcher::default()),
        );
        let handle = tokio::spawn(coord.run(rx, shutdown.clone()));
        let f9 = parse_hotkey("F9").unwrap();

        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();
        wait_for_state(&state, VoiceState::Recording, Duration::from_secs(1)).await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        let stop_started = Instant::now();
        tx.send(HotkeyEvent {
            combo: f9,
            kind: HotkeyEventKind::KeyDown,
            at: Instant::now(),
        })
        .await
        .unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(1), tr_rx.recv())
            .await
            .expect("failover must not stall waiting for primary wait_final()")
            .unwrap();
        assert!(stop_started.elapsed() < Duration::from_secs(1));
        assert_eq!(ev.text, "极速回退成功");
        assert_eq!(ev.provider, "mimo-backup");
        assert_eq!(wait_final_calls.load(Ordering::SeqCst), 0);

        shutdown.cancel();
        let _ = handle.await;
    }
}
