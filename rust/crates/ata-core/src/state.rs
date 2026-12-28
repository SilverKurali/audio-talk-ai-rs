use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    pub text: String,
    pub provider: String,
    pub duration_secs: f64,
}

pub fn state_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("audio-talk-ai");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("audio-talk-ai");
    }
    PathBuf::from(".local/state/audio-talk-ai")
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

fn save_persisted_stats(path: &Path, stats: VoiceStats) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    let ps = PersistedStats {
        sessions: stats.sessions,
        chars: stats.chars,
        audio_duration_ms: stats.audio_duration_ms,
    };
    if let Ok(json) = serde_json::to_string_pretty(&ps) {
        let _ = fs::write(path, json);
    }
}

pub struct AppState {
    status_tx: watch::Sender<VoiceStatus>,
    stats_tx: watch::Sender<VoiceStats>,
    config_tx: watch::Sender<Config>,
    log_tx: broadcast::Sender<String>,
    log_buf: Mutex<VecDeque<String>>,
    transcription_tx: broadcast::Sender<TranscriptionEvent>,
    stats_path: PathBuf,
}

impl AppState {
    pub fn new(initial_cfg: Config, stats_path: PathBuf) -> Arc<Self> {
        let initial_stats = load_persisted_stats(&stats_path);
        let (status_tx, _) = watch::channel(VoiceStatus::default());
        let (stats_tx, _) = watch::channel(initial_stats);
        let (config_tx, _) = watch::channel(initial_cfg);
        let (log_tx, _) = broadcast::channel(256);
        let (transcription_tx, _) = broadcast::channel(64);
        Arc::new(Self {
            status_tx,
            stats_tx,
            config_tx,
            log_tx,
            log_buf: Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            transcription_tx,
            stats_path,
        })
    }

    pub fn status_rx(&self) -> watch::Receiver<VoiceStatus> {
        self.status_tx.subscribe()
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
        self.config_tx.send_replace(cfg);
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
        let _ = self.transcription_tx.send(evt);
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
}
