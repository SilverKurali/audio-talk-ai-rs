use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::config::Config;

const MAX_LOG_LINES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceState {
    #[default]
    Idle,
    Connecting,
    Recording,
    StoppingDelayed,
    Stopping,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceStatus {
    pub state: VoiceState,
    pub detail: String,
    pub recording: bool,
    pub stopping: bool,
    pub stop_at: Option<Instant>,
    pub error_until: Option<Instant>,
    pub session_id: u64,
    pub pending_finishes: usize,
    pub updated_at: Instant,
}

impl Default for VoiceStatus {
    fn default() -> Self {
        Self {
            state: VoiceState::Idle,
            detail: "等待热键".to_string(),
            recording: false,
            stopping: false,
            stop_at: None,
            error_until: None,
            session_id: 0,
            pending_finishes: 0,
            updated_at: Instant::now(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VoiceStats {
    pub sessions: u64,
    pub chars: u64,
    pub audio_duration_ms: u64,
    #[serde(default)]
    pub last_text_chars: usize,
    #[serde(default)]
    pub last_audio_duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct PersistedStats {
    sessions: u64,
    chars: u64,
    audio_duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptionEvent {
    pub local_only: bool,
    pub text: String,
    pub provider: String,
    pub duration_secs: f64,
}

fn state_dir_from(xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(xdg) = xdg.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(xdg).join("koe");
    }
    if let Some(home) = home.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(home).join(".local").join("state").join("koe");
    }
    PathBuf::from(".local/state/koe")
}

pub fn state_dir() -> PathBuf {
    let xdg = std::env::var("XDG_STATE_HOME").ok();
    let home = std::env::var("HOME").ok();
    state_dir_from(xdg.as_deref(), home.as_deref())
}

pub fn stats_file_path() -> PathBuf {
    state_dir().join("stats.json")
}

pub fn count_non_whitespace_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

fn load_persisted_stats(path: &Path) -> VoiceStats {
    let Ok(raw) = fs::read_to_string(path) else {
        return VoiceStats::default();
    };
    let Ok(ps) = serde_json::from_str::<PersistedStats>(&raw) else {
        return VoiceStats::default();
    };
    VoiceStats {
        sessions: ps.sessions,
        chars: ps.chars,
        audio_duration_ms: ps.audio_duration_ms,
        last_text_chars: 0,
        last_audio_duration_ms: 0,
    }
}

pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("stats.json");
    let (tmp_path, mut file) = loop {
        let mut rnd = [0u8; 8];
        OsRng.fill_bytes(&mut rnd);
        let suffix = u64::from_le_bytes(rnd);
        let candidate = parent.join(format!(
            ".{file_name}.tmp.{}.{suffix:016x}",
            std::process::id()
        ));
        match OpenOptions::new()
            .create_new(true)
            .mode(0o600)
            .write(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let write_res = (|| -> Result<(), std::io::Error> {
        file.write_all(bytes)?;
        file.flush()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn save_persisted_stats(path: &Path, stats: VoiceStats) {
    let ps = PersistedStats {
        sessions: stats.sessions,
        chars: stats.chars,
        audio_duration_ms: stats.audio_duration_ms,
    };
    if let Ok(json) = serde_json::to_string_pretty(&ps) {
        let _ = write_file_atomic(path, json.as_bytes());
    }
}

const MAX_RECENT_TRANSCRIPTIONS: usize = 20;

pub struct AppState {
    pub desk: crate::forms::Desk,
    status_tx: watch::Sender<VoiceStatus>,
    partial_text_tx: watch::Sender<String>,
    stats_tx: watch::Sender<VoiceStats>,
    config_tx: watch::Sender<Config>,
    log_tx: broadcast::Sender<String>,
    log_buf: Mutex<VecDeque<String>>,
    recent_transcriptions: Mutex<VecDeque<String>>,
    project: Mutex<crate::project::Scope>,
    words_changed: watch::Sender<()>,
    resay: Mutex<crate::resay::Memory>,
    resay_io: Mutex<()>,
    transcription_tx: broadcast::Sender<TranscriptionEvent>,
    stats_path: PathBuf,
}

impl AppState {
    pub fn new(initial_cfg: Config, stats_path: PathBuf) -> Arc<Self> {
        let initial_stats = load_persisted_stats(&stats_path);
        let resay_path = stats_path.with_file_name("resay.json");
        let project_path = stats_path.with_file_name("project-memory.json");
        let learned = if initial_cfg.voice.resay && initial_cfg.voice.remember_resay {
            let mut memory = crate::resay::Memory::load(&resay_path);
            memory.book = crate::project::Book::load(&project_path);
            memory
        } else {
            for path in [&resay_path, &project_path] {
                if let Err(e) = crate::resay::Memory::forget_file(path) {
                    tracing::warn!(%e, "could not erase disabled resay memory");
                }
            }
            Default::default()
        };
        let (status_tx, _) = watch::channel(VoiceStatus::default());
        let (partial_text_tx, _) = watch::channel(String::new());
        let (stats_tx, _) = watch::channel(initial_stats);
        let (config_tx, _) = watch::channel(initial_cfg);
        let (log_tx, _) = broadcast::channel(256);
        let (transcription_tx, _) = broadcast::channel(64);
        Arc::new(Self {
            desk: Default::default(),
            status_tx,
            partial_text_tx,
            stats_tx,
            config_tx,
            log_tx,
            log_buf: Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            recent_transcriptions: Mutex::new(VecDeque::with_capacity(MAX_RECENT_TRANSCRIPTIONS)),
            project: Mutex::default(),
            words_changed: watch::channel(()).0,
            resay: Mutex::new(learned),
            resay_io: Mutex::default(),
            transcription_tx,
            stats_path,
        })
    }

    pub fn status_rx(&self) -> watch::Receiver<VoiceStatus> {
        self.status_tx.subscribe()
    }

    pub fn partial_text_rx(&self) -> watch::Receiver<String> {
        self.partial_text_tx.subscribe()
    }

    pub fn current_partial_text(&self) -> String {
        self.partial_text_tx.borrow().clone()
    }

    pub fn set_partial_text(&self, text: String) {
        self.partial_text_tx.send_replace(text);
    }

    pub fn current_status(&self) -> VoiceStatus {
        let mut status = self.status_tx.borrow().clone();
        if status.state == VoiceState::Error
            && let Some(until) = status.error_until
            && Instant::now() >= until
        {
            status.state = VoiceState::Idle;
            status.detail = "等待热键".to_string();
            status.recording = false;
            status.stopping = false;
            status.stop_at = None;
            status.error_until = None;
            status.updated_at = Instant::now();
        }
        status
    }

    pub fn update_status(&self, f: impl FnOnce(&mut VoiceStatus)) {
        self.status_tx.send_modify(|s| {
            f(s);
            s.updated_at = Instant::now();
        });
    }

    pub fn stats_rx(&self) -> watch::Receiver<VoiceStats> {
        self.stats_tx.subscribe()
    }

    pub fn record_transcription_stats(&self, text: &str, audio_duration: Duration) {
        let chars = count_non_whitespace_chars(text);
        let dur_ms = audio_duration.as_millis() as u64;
        let mut snapshot = VoiceStats::default();
        self.stats_tx.send_modify(|s| {
            s.sessions = s.sessions.saturating_add(1);
            s.chars = s.chars.saturating_add(chars as u64);
            s.audio_duration_ms = s.audio_duration_ms.saturating_add(dur_ms);
            s.last_text_chars = chars;
            s.last_audio_duration_ms = dur_ms;
            snapshot = *s;
        });
        save_persisted_stats(&self.stats_path, snapshot);
    }

    pub fn config_rx(&self) -> watch::Receiver<Config> {
        self.config_tx.subscribe()
    }

    pub fn current_config(&self) -> Config {
        self.config_tx.borrow().clone()
    }

    pub fn publish_config(&self, cfg: Config) {
        let old = self.config_tx.send_replace(cfg);
        let now = self.config_tx.borrow();
        let reset = old.voice.resay != now.voice.resay
            || old.voice.remember_resay != now.voice.remember_resay;
        let paused = old.voice.enabled && !now.voice.enabled
            || old.voice.project_memory && !now.voice.project_memory
            || old.voice.replacements != now.voice.replacements;
        drop(now);
        if reset {
            self.clear_resay();
        } else if paused {
            self.resay.lock().unwrap().invalidate_pending();
        }
    }

    pub fn commands(&self) -> std::borrow::Cow<'static, crate::voice_commands::CommandSet> {
        self.config_tx.borrow().voice.commands.active()
    }

    pub fn resay<'a>(&self, raw: &'a str) -> crate::resay::Retake<'a> {
        self.resay_in(raw, &self.commands(), &self.project_scope())
    }

    pub(crate) fn memory_epoch(&self) -> u64 {
        self.resay.lock().unwrap().epoch()
    }

    pub fn project_scope(&self) -> crate::project::Scope {
        let mut current = self.project.lock().unwrap().clone();
        current.epoch = self.memory_epoch();
        current
    }

    pub(crate) fn start_project(
        &self,
        cfg: &crate::VoiceConfig,
        hint: (String, String),
        epoch: u64,
    ) -> crate::project::Scope {
        let scope = crate::project::Scope::new(cfg, hint, epoch);
        *self.project.lock().unwrap() = scope.clone();
        self.words_changed.send_replace(());
        scope
    }

    pub fn words_changed(&self) -> watch::Receiver<()> {
        self.words_changed.subscribe()
    }

    pub fn word_list(&self) -> Vec<crate::project::Word> {
        self.resay.lock().unwrap().book.list()
    }

    pub fn set_word(&self, project: &str, alias: &str, term: &str) -> Result<(), String> {
        {
            let cfg = self.config_tx.borrow();
            if !cfg.voice.resay || !cfg.voice.enabled {
                return Err("请先启用语音输入和重说纠错。".into());
            }
            let mut memory = self.resay.lock().unwrap();
            memory.book.set(project, alias, term)?;
            memory.invalidate_pending();
        }
        if self.save_resay() {
            Ok(())
        } else {
            Err("词条本次可用，但无法写入本机。".into())
        }
    }

    pub fn remove_word(&self, row: &crate::project::Word) -> Result<(), String> {
        {
            let mut memory = self.resay.lock().unwrap();
            memory.book.remove(row)?;
            memory.invalidate_pending();
        }
        if self.save_resay() {
            Ok(())
        } else {
            Err("无法更新本地词库，请检查状态目录权限。".into())
        }
    }

    /// Reading a streaming hypothesis never contributes a learning sample.
    pub(crate) fn resay_in<'a>(
        &self,
        raw: &'a str,
        commands: &crate::voice_commands::CommandSet,
        scope: &crate::project::Scope,
    ) -> crate::resay::Retake<'a> {
        let cfg = self.config_tx.borrow();
        if !cfg.voice.enabled
            || !cfg.voice.resay
            || (!scope.name.is_empty() && !cfg.voice.project_memory)
        {
            return crate::resay::Retake::unchanged(raw);
        }
        self.resay
            .lock()
            .unwrap()
            .rewrite(raw, &cfg.voice.replacements, commands, scope)
    }

    pub(crate) fn accept_resay(&self, evidence: crate::resay::Evidence) {
        let changed = self.resay.lock().unwrap().accept(evidence);
        if changed {
            if self.config_tx.borrow().voice.remember_resay {
                self.save_resay();
            } else {
                self.words_changed.send_replace(());
            }
        }
    }

    // Read the latest snapshot *after* obtaining the writer lock, so a slow
    // output cannot resurrect cleared pairs. No disk I/O under the live lock.
    fn save_resay(&self) -> bool {
        self.words_changed.send_replace(());
        let _writer = self.resay_io.lock().unwrap();
        let (fixed, custom) = {
            let cfg = self.config_tx.borrow();
            if cfg.voice.resay && cfg.voice.remember_resay {
                let memory = self.resay.lock().unwrap();
                (memory.encoded(), memory.book.encoded())
            } else {
                (None, None)
            }
        };
        let mut ok = true;
        for (file, bytes) in [("resay.json", fixed), ("project-memory.json", custom)] {
            let path = self.stats_path.with_file_name(file);
            let result = match bytes {
                Some(raw) => write_file_atomic(&path, &raw),
                None => crate::resay::Memory::forget_file(&path),
            };
            if let Err(error) = result {
                tracing::warn!(%error, "could not update local resay memory");
                self.push_log("无法更新本地纠错记忆，请检查状态目录的写入权限。".into());
                ok = false;
            }
        }
        ok
    }

    pub fn clear_resay(&self) -> bool {
        self.resay.lock().unwrap().clear();
        self.save_resay()
    }

    pub fn log_rx(&self) -> broadcast::Receiver<String> {
        self.log_tx.subscribe()
    }

    pub fn push_log(&self, line: String) {
        if let Ok(mut buf) = self.log_buf.lock() {
            if buf.len() >= MAX_LOG_LINES {
                buf.pop_front();
            }
            buf.push_back(line.clone());
        }
        let _ = self.log_tx.send(line);
    }

    pub fn recent_logs(&self) -> Vec<String> {
        self.log_buf
            .lock()
            .map(|buf| buf.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn transcription_rx(&self) -> broadcast::Receiver<TranscriptionEvent> {
        self.transcription_tx.subscribe()
    }

    pub fn emit_transcription(&self, evt: TranscriptionEvent) {
        let trimmed = evt.text.trim();
        if !evt.local_only
            && !trimmed.is_empty()
            && let Ok(mut buf) = self.recent_transcriptions.lock()
        {
            buf.push_front(trimmed.to_string());
            buf.truncate(MAX_RECENT_TRANSCRIPTIONS);
        }
        let _ = self.transcription_tx.send(evt);
    }

    /// Seeds the in-memory recent transcription ring buffer (newest-first) at startup.
    pub fn seed_recent_transcriptions<I>(&self, newest_first: I)
    where
        I: IntoIterator<Item = String>,
    {
        if let Ok(mut buf) = self.recent_transcriptions.lock() {
            buf.clear();
            for raw in newest_first {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    buf.push_back(trimmed.to_string());
                    if buf.len() >= MAX_RECENT_TRANSCRIPTIONS {
                        break;
                    }
                }
            }
        }
    }

    /// Returns up to `limit` most recent transcriptions ordered newest-first for Doubao 2.0 `dialog_ctx`.
    pub fn recent_transcriptions(&self, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        self.recent_transcriptions
            .lock()
            .map(|buf| buf.iter().take(limit).cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_recent_transcriptions(&self) {
        if let Ok(mut buf) = self.recent_transcriptions.lock() {
            buf.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn app_state_stats_persists_non_whitespace_chars_and_reloads() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("stats.json");

        let state = AppState::new(Config::default(), stats_path.clone());
        state.record_transcription_stats("你好 世界\n", Duration::from_secs(2));

        let stats = *state.stats_rx().borrow();
        assert_eq!(stats.sessions, 1);
        assert_eq!(stats.chars, 4);
        assert_eq!(stats.audio_duration_ms, 2000);
        assert_eq!(stats.last_text_chars, 4);
        assert_eq!(stats.last_audio_duration_ms, 2000);

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert_eq!(raw["sessions"], 1);
        assert_eq!(raw["chars"], 4);
        assert_eq!(raw["audio_duration_ms"], 2000);

        let reloaded = AppState::new(Config::default(), stats_path);
        let reloaded_stats = *reloaded.stats_rx().borrow();
        assert_eq!(reloaded_stats.sessions, 1);
        assert_eq!(reloaded_stats.chars, 4);
        assert_eq!(reloaded_stats.audio_duration_ms, 2000);
    }

    #[test]
    fn app_state_log_ring_buffer_caps_at_200() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        for i in 0..250 {
            state.push_log(format!("line-{i}"));
        }
        let logs = state.recent_logs();
        assert_eq!(logs.len(), 200);
        assert_eq!(logs.first().unwrap(), "line-50");
        assert_eq!(logs.last().unwrap(), "line-249");
    }

    #[test]
    fn app_state_publish_config_updates_without_subscribers() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let mut updated = Config::default();
        updated.voice.push_to_talk = "F10".to_string();
        state.publish_config(updated);
        assert_eq!(state.current_config().voice.push_to_talk, "F10");
    }

    #[test]
    fn concurrent_stats_writes_are_atomic_and_leave_no_temp_files() {
        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("stats.json");
        let state = AppState::new(Config::default(), stats_path.clone());

        let mut handles = Vec::new();
        for _ in 0..8 {
            let st = state.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..20 {
                    st.record_transcription_stats("测试", Duration::from_millis(500));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert!(raw["sessions"].as_u64().unwrap() >= 1);
        assert!(raw["sessions"].as_u64().unwrap() <= 160);
        assert_eq!(state.stats_rx().borrow().sessions, 160);
        assert_eq!(state.stats_rx().borrow().chars, 320);

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn save_persisted_stats_uses_atomic_rename_and_cleans_up_temp_on_error() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempdir().unwrap();
        let stats_path = dir.path().join("stats.json");
        save_persisted_stats(
            &stats_path,
            VoiceStats {
                sessions: 1,
                chars: 2,
                audio_duration_ms: 300,
                ..Default::default()
            },
        );
        // Keep an open handle to the first file so the filesystem cannot reuse its inode immediately.
        let _pinned = std::fs::File::open(&stats_path).unwrap();
        let ino1 = std::fs::metadata(&stats_path).unwrap().ino();

        save_persisted_stats(
            &stats_path,
            VoiceStats {
                sessions: 2,
                chars: 5,
                audio_duration_ms: 900,
                ..Default::default()
            },
        );
        let ino2 = std::fs::metadata(&stats_path).unwrap().ino();
        assert_ne!(ino1, ino2, "atomic rename should replace stats.json inode");

        let target_as_dir = dir.path().join("stats_dir.json");
        std::fs::create_dir(&target_as_dir).unwrap();
        save_persisted_stats(
            &target_as_dir,
            VoiceStats {
                sessions: 1,
                chars: 2,
                audio_duration_ms: 300,
                ..Default::default()
            },
        );

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn state_dir_uses_koe_paths() {
        assert_eq!(
            state_dir_from(Some("/tmp/xdg-state"), Some("/home/alice")),
            PathBuf::from("/tmp/xdg-state/koe")
        );
        assert_eq!(
            state_dir_from(Some(" "), Some("/home/alice")),
            PathBuf::from("/home/alice/.local/state/koe")
        );
        assert_eq!(
            state_dir_from(None, Some("/home/alice")),
            PathBuf::from("/home/alice/.local/state/koe")
        );
        assert_eq!(
            state_dir_from(None, None),
            PathBuf::from(".local/state/koe")
        );
        assert_eq!(
            state_dir().file_name().and_then(|s| s.to_str()),
            Some("koe")
        );
        assert_eq!(
            stats_file_path()
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str()),
            Some("koe")
        );
    }

    #[test]
    fn partial_text_updates_and_clears_without_subscribers() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));

        assert_eq!(state.current_partial_text(), "");
        state.set_partial_text("正在说".to_string());
        assert_eq!(state.current_partial_text(), "正在说");

        state.set_partial_text(String::new());
        assert_eq!(state.current_partial_text(), "");

        let mut rx = state.partial_text_rx();
        state.set_partial_text("实时预览".to_string());
        assert!(rx.has_changed().unwrap());
        assert_eq!(&*rx.borrow_and_update(), "实时预览");
    }

    #[test]
    fn recent_transcriptions_ring_buffer_is_newest_first_and_bounded() {
        let dir = tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));

        state.seed_recent_transcriptions(vec![
            "上一句".to_string(),
            "  ".to_string(),
            "更早一句".to_string(),
        ]);
        assert_eq!(state.recent_transcriptions(5), vec!["上一句", "更早一句"]);
        assert_eq!(state.recent_transcriptions(1), vec!["上一句"]);
        assert!(state.recent_transcriptions(0).is_empty());

        state.emit_transcription(TranscriptionEvent {
            local_only: false,
            text: "  最新一句  ".to_string(),
            provider: "doubao".to_string(),
            duration_secs: 1.0,
        });
        assert_eq!(
            state.recent_transcriptions(3),
            vec!["最新一句", "上一句", "更早一句"]
        );

        for i in 0..30 {
            state.emit_transcription(TranscriptionEvent {
                local_only: false,
                text: format!("msg-{i}"),
                provider: "doubao".to_string(),
                duration_secs: 0.5,
            });
        }
        let latest = state.recent_transcriptions(25);
        assert_eq!(latest.len(), MAX_RECENT_TRANSCRIPTIONS);
        assert_eq!(latest[0], "msg-29");
        assert_eq!(latest[19], "msg-10");

        state.clear_recent_transcriptions();
        assert!(state.recent_transcriptions(5).is_empty());
    }
}

#[cfg(test)]
mod resay_storage_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    const FULL: &str = "备忘不要存，切换到微蓝，Wayland。";
    const SHORT: &str = "切换到微蓝。";

    #[test]
    fn resay_counts_survive_restarts_without_raw_transcripts_and_can_be_erased() {
        let dir = tempfile::tempdir().unwrap();
        let stats = dir.path().join("stats.json");
        let path = dir.path().join("resay.json");
        let open = || AppState::new(Config::default(), stats.clone());
        for _ in 0..2 {
            let session = open();
            assert_eq!(session.resay(SHORT).text, SHORT);
            session.accept_resay(session.resay(FULL).evidence);
        }
        let restored = open();
        assert_eq!(restored.resay(SHORT).text, "切换到 Wayland。");
        assert_eq!(restored.resay("使用微蓝。").text, "使用微蓝。");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("备忘不要存"));
        let stale = restored.resay(FULL).evidence;
        restored.clear_resay();
        restored.accept_resay(stale);
        assert!(!path.exists());
        assert_eq!(open().resay(SHORT).text, SHORT);
    }

    #[test]
    fn resay_short_term_mode_never_reuses_old_disk_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats.json");
        let mut cfg = Config::default();
        let state = AppState::new(cfg.clone(), path.clone());
        assert!(cfg.voice.remember_resay);
        for _ in 0..2 {
            state.accept_resay(state.resay(FULL).evidence);
        }
        let stale = state.resay(FULL).evidence;
        cfg.voice.remember_resay = false;
        state.publish_config(cfg.clone());
        state.accept_resay(stale);
        assert_eq!(state.resay(SHORT).text, SHORT);
        for _ in 0..2 {
            state.accept_resay(state.resay(FULL).evidence);
        }
        assert_eq!(state.resay(SHORT).text, "切换到 Wayland。");
        assert!(!dir.path().join("resay.json").exists());
        cfg.voice.remember_resay = true;
        state.publish_config(cfg.clone());
        assert_eq!(state.resay(SHORT).text, SHORT);
        for _ in 0..2 {
            state.accept_resay(state.resay(FULL).evidence);
        }
        cfg.voice.resay = false;
        state.publish_config(cfg.clone());
        assert!(!dir.path().join("resay.json").exists());
        cfg.voice.resay = true;
        assert_eq!(AppState::new(cfg, path).resay(SHORT).text, SHORT);
    }

    #[test]
    fn resay_rejects_malformed_unknown_or_oversized_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resay.json");
        for bad in [
            "{".to_owned(),
            "x".repeat(65_537),
            r#"{"version":1,"pairs":[["随便","微蓝",2],["切换到","微蓝",2]]}"#.to_owned(),
            r#"{"version":2,"pairs":[["切换到","微蓝",2]]}"#.to_owned(),
            r#"{"version":1,"pairs":[["切换到","微蓝",3]]}"#.to_owned(),
        ] {
            fs::write(&path, bad).unwrap();
            let state = AppState::new(Config::default(), dir.path().join("stats.json"));
            assert_eq!(state.resay(SHORT).text, SHORT);
            state.accept_resay(state.resay(FULL).evidence);
            assert_eq!(state.resay(SHORT).text, SHORT);
        }
    }
}
