pub mod backpack;
pub mod config;
pub mod crypto;
pub mod forms;
pub mod history;
pub mod hotkey;
pub mod project;
pub mod resay;
pub mod rewind;
pub mod state;
pub mod tidy;
pub mod tracker;
pub mod voice;
pub mod voice_clip;
pub mod voice_commands;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

pub use config::{
    AppConfig, AsrProviderConfig, ClipboardConfig, Config, ConfigError,
    DEFAULT_CLIPBOARD_MAX_ITEMS, DEFAULT_DOUBAO_RESOURCE_ID, DEFAULT_RECENT_CONTEXT_TURNS,
    DEFAULT_VIBE_CODING_CONTEXT, DebugConfig, MAX_CLIPBOARD_MAX_ITEMS, MAX_RECENT_CONTEXT_TURNS,
    MIN_CLIPBOARD_MAX_ITEMS, TextReplacement, VoiceConfig, default_config_path, find_config,
    has_encrypted_secrets, has_plaintext_secrets, load_config, load_config_raw,
    migrate_plaintext_secrets, save_config,
};
pub use crypto::{
    CryptoError, ENC_PREFIX, decrypt_string, encrypt_string, key_file_path, load_or_create_key_at,
};
pub use history::{HistoryEntry, HistoryStore};
pub use hotkey::{
    Combo, HotkeyEvent, HotkeyEventKind, HotkeyParseError, KeyCode, Modifier, parse_hotkey,
    parse_hotkeys, validate_voice_hotkey,
};
pub use state::{
    AppState, TranscriptionEvent, VoiceState, VoiceStats, VoiceStatus, count_non_whitespace_chars,
    state_dir, stats_file_path,
};
pub use tidy::{apply_text_replacements, tidy_transcription};
pub use tracker::KeyStateTracker;
pub use voice::{VoiceCoordinator, VoiceTimeouts};

#[derive(Debug, Error, Clone)]
pub enum AsrError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("authentication error: {0}")]
    Auth(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("unknown provider type: {0}")]
    UnknownProvider(String),
    #[error("closed")]
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AsrCommon {
    pub language: String,
    pub hotwords: Vec<String>,
    pub enable_ddc: bool,
    pub context_prompt: String,
    pub recent_context: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrResult {
    pub text: String,
    pub is_final: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Text,
    Secret,
    Select,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDef {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secret: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
    #[default]
    Streaming,
    ChinaCloud,
    GlobalCloud,
    LocalAndCustom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMeta {
    pub display_name: String,
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub is_streaming: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verification_badge: String,
    #[serde(default)]
    pub category: ProviderCategory,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub console_url: String,
}

#[async_trait]
pub trait AsrClient: Send + Sync {
    async fn connect(&self) -> Result<(), AsrError>;
    async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError>;
    fn results(&self) -> broadcast::Receiver<AsrResult>;
    async fn wait_final(&self) -> Result<(), AsrError>;
    fn last_text(&self) -> String;
    async fn close(&self) -> Result<(), AsrError>;
}

pub trait AsrRegistry: Send + Sync {
    fn provider_types(&self) -> Vec<String>;
    fn all_meta(&self) -> BTreeMap<String, ProviderMeta>;
    fn create(
        &self,
        provider_type: &str,
        common: AsrCommon,
        cfg: BTreeMap<String, String>,
    ) -> Result<Arc<dyn AsrClient>, AsrError>;
}

#[async_trait]
pub trait AudioRecorder: Send {
    fn backend_name(&self) -> &str;
    async fn read_chunk(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    async fn stop(self: Box<Self>) -> std::io::Result<Vec<u8>>;
}

pub trait AudioRecorderFactory: Send + Sync {
    fn start(&self, device: Option<&str>, gain: i32) -> std::io::Result<Box<dyn AudioRecorder>>;
    fn list_devices(&self) -> std::io::Result<Vec<String>>;
}

#[async_trait]
pub trait HotkeyRegistrar: Send + Sync {
    async fn register(&self, combo: Combo) -> Result<(), String>;
    async fn unregister(&self, combo: Combo) -> Result<(), String>;
}

#[async_trait]
pub trait OutputDispatcher: Send + Sync {
    /// Optional short editor labels, only consumed by the local corrector.
    async fn project_hint(&self) -> (String, String) {
        Default::default()
    }

    /// Return true only after a user-confirmed local delivery.
    async fn submit_preview(
        &self,
        _draft: &voice_clip::Draft,
        _options: voice_clip::PreviewOptions,
    ) -> Result<bool, String> {
        Err("需要新版 Koe 桌面扩展才能预览剪贴板".into())
    }

    async fn copy_clipboard(&self, text: &str) -> Result<(), String>;
    async fn paste_autotype(&self, text: &str) -> Result<(), String>;
}
