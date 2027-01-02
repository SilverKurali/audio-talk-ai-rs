use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::crypto::{
    CryptoError, ENC_PREFIX, config_dir, decrypt_string, encrypt_string, key_file_path,
    load_existing_key_at, load_or_create_key_at,
};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid utf-8 in config: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    #[error("toml parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("toml serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("encryption round-trip verification failed")]
    MigrationVerificationFailed,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub app: AppConfig,
    #[serde(default)]
    pub voice: VoiceConfig,
    #[serde(default)]
    pub clipboard: ClipboardConfig,
    #[serde(default)]
    pub asr_providers: Vec<AsrProviderConfig>,
    #[serde(default)]
    pub debug: DebugConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TextReplacement {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_push_to_talk")]
    pub push_to_talk: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub gain: i32,
    #[serde(default)]
    pub stop_delay_ms: i32,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub auto_submit: bool,
    #[serde(default)]
    pub app_key: String,
    #[serde(default)]
    pub access_key: String,
    #[serde(default)]
    pub resource_id: String,
    #[serde(default)]
    pub hotwords: Vec<String>,
    #[serde(default = "default_true")]
    pub enable_ddc: bool,
    #[serde(default = "default_true")]
    pub tidy_text: bool,
    #[serde(default = "default_true")]
    pub resay: bool,
    #[serde(default = "default_true")]
    pub remember_resay: bool,
    #[serde(default = "default_true")]
    pub project_memory: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pinned_project: String,
    #[serde(
        default,
        skip_serializing_if = "crate::voice_commands::VoiceCommands::is_default"
    )]
    pub commands: crate::voice_commands::VoiceCommands,
    #[serde(default = "default_context_prompt")]
    pub context_prompt: String,
    #[serde(default = "default_recent_context_turns")]
    pub recent_context_turns: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backup_provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replacements: Vec<TextReplacement>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: default_mode(),
            push_to_talk: default_push_to_talk(),
            device: String::new(),
            gain: 0,
            stop_delay_ms: 0,
            language: default_language(),
            auto_submit: true,
            app_key: String::new(),
            access_key: String::new(),
            resource_id: String::new(),
            hotwords: Vec::new(),
            enable_ddc: true,
            tidy_text: true,
            resay: true,
            remember_resay: true,
            project_memory: true,
            pinned_project: String::new(),
            commands: Default::default(),
            context_prompt: default_context_prompt(),
            recent_context_turns: DEFAULT_RECENT_CONTEXT_TURNS,
            backup_provider: String::new(),
            replacements: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AsrProviderConfig {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub provider_type: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resource_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, alias = "endpoint", skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dwa: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub accent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lang: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_diarization_tags: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_header: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_empty_key: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub extra_env: String,
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DebugConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub hotkeys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "default_true")]
    pub notify_on_error: bool,
    #[serde(default = "default_true")]
    pub capsule_enabled: bool,
    #[serde(default = "default_capsule_position")]
    pub capsule_position: String,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            autostart: false,
            notify_on_error: true,
            capsule_enabled: true,
            capsule_position: default_capsule_position(),
            auto_check_updates: true,
        }
    }
}

/// Default maximum number of unpinned clipboard history items retained by KOE-CopyLite.
pub const DEFAULT_CLIPBOARD_MAX_ITEMS: usize = 50;

/// Minimum allowed value for `[clipboard].max_items`.
pub const MIN_CLIPBOARD_MAX_ITEMS: usize = 1;

/// Maximum allowed value for `[clipboard].max_items`.
pub const MAX_CLIPBOARD_MAX_ITEMS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    #[serde(default = "default_true")]
    pub takeover_super_v: bool,
    #[serde(
        default = "default_clipboard_max_items",
        deserialize_with = "deserialize_clamped_max_items"
    )]
    pub max_items: usize,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_paste: true,
            takeover_super_v: true,
            max_items: DEFAULT_CLIPBOARD_MAX_ITEMS,
        }
    }
}

impl ClipboardConfig {
    pub fn clamped_max_items(&self) -> usize {
        self.max_items
            .clamp(MIN_CLIPBOARD_MAX_ITEMS, MAX_CLIPBOARD_MAX_ITEMS)
    }
}

fn default_clipboard_max_items() -> usize {
    DEFAULT_CLIPBOARD_MAX_ITEMS
}

fn deserialize_clamped_max_items<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = usize::deserialize(deserializer)?;
    Ok(raw.clamp(MIN_CLIPBOARD_MAX_ITEMS, MAX_CLIPBOARD_MAX_ITEMS))
}

fn default_true() -> bool {
    true
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}
fn default_mode() -> String {
    "toggle".to_string()
}
fn default_push_to_talk() -> String {
    "F9".to_string()
}
fn default_language() -> String {
    "zh-CN".to_string()
}
/// Default Volcengine Doubao Streaming ASR 2.0 (Seed ASR 2.0) hourly resource ID.
pub const DEFAULT_DOUBAO_RESOURCE_ID: &str = "volc.seedasr.sauc.duration";

/// Default Doubao 2.0 `dialog_ctx` domain prompt tailored for Vibe Coding workflows.
pub const DEFAULT_VIBE_CODING_CONTEXT: &str = "当前场景为软件开发与 Vibe Coding（与 AI 编程助手对话、编写与调试代码），高频涉及中英文混说、编程语言、框架、命令行工具、Linux / Fedora / GNOME / Wayland 与 Git/Docker 技术术语。";

/// Default number of recent transcriptions sent in Doubao 2.0 `dialog_ctx`.
pub const DEFAULT_RECENT_CONTEXT_TURNS: i32 = 5;

/// Maximum number of recent transcriptions sent in Doubao 2.0 `dialog_ctx`.
pub const MAX_RECENT_CONTEXT_TURNS: i32 = 10;

fn default_resource_id() -> String {
    DEFAULT_DOUBAO_RESOURCE_ID.to_string()
}
fn default_context_prompt() -> String {
    DEFAULT_VIBE_CODING_CONTEXT.to_string()
}
fn default_recent_context_turns() -> i32 {
    DEFAULT_RECENT_CONTEXT_TURNS
}
fn default_capsule_position() -> String {
    "bottom-center".to_string()
}

impl Config {
    pub fn resolve_asr_providers(&self) -> Vec<AsrProviderConfig> {
        if !self.asr_providers.is_empty() {
            return self.asr_providers.clone();
        }
        if !self.voice.app_key.is_empty() || !self.voice.access_key.is_empty() {
            let resource_id = if self.voice.resource_id.is_empty() {
                default_resource_id()
            } else {
                self.voice.resource_id.clone()
            };
            return vec![AsrProviderConfig {
                name: "doubao".to_string(),
                provider_type: "doubao".to_string(),
                default: true,
                app_key: self.voice.app_key.clone(),
                access_key: self.voice.access_key.clone(),
                resource_id,
                ..Default::default()
            }];
        }
        Vec::new()
    }

    pub fn resolve_active_asr_provider(&self) -> Option<AsrProviderConfig> {
        let providers = self.resolve_asr_providers();
        if providers.is_empty() {
            return None;
        }
        let mut active = providers
            .iter()
            .find(|p| p.default && !p.provider_type.trim().is_empty())
            .or_else(|| providers.iter().find(|p| !p.provider_type.trim().is_empty()))
            .cloned()?;
        if active.provider_type == "doubao" && active.resource_id.trim().is_empty() {
            active.resource_id = default_resource_id();
        }
        Some(active)
    }

    pub fn resolve_backup_asr_provider(&self) -> Option<AsrProviderConfig> {
        let backup_type = self.voice.backup_provider.trim();
        if backup_type.is_empty() {
            return None;
        }
        let active_type = self.resolve_active_asr_provider().map(|p| p.provider_type);
        let providers = self.resolve_asr_providers();
        let mut backup = providers
            .iter()
            .find(|p| !p.provider_type.trim().is_empty() && p.provider_type == backup_type)
            .or_else(|| {
                providers
                    .iter()
                    .find(|p| !p.provider_type.trim().is_empty() && p.name == backup_type)
            })
            .cloned()?;
        if active_type.as_deref() == Some(backup.provider_type.as_str()) {
            return None;
        }
        if backup.provider_type == "doubao" && backup.resource_id.trim().is_empty() {
            backup.resource_id = default_resource_id();
        }
        Some(backup)
    }

    pub fn upsert_asr_provider(&mut self, mut entry: AsrProviderConfig, set_default: bool) {
        if entry.provider_type == "doubao" && entry.resource_id.trim().is_empty() {
            entry.resource_id = default_resource_id();
        }

        let existing_idx = self
            .asr_providers
            .iter()
            .position(|p| p.provider_type == entry.provider_type && p.default)
            .or_else(|| {
                self.asr_providers
                    .iter()
                    .position(|p| p.provider_type == entry.provider_type)
            });

        if set_default {
            for p in &mut self.asr_providers {
                p.default = false;
            }
            entry.default = true;
        }

        if let Some(idx) = existing_idx {
            if entry.name.trim().is_empty() {
                entry.name = if self.asr_providers[idx].name.trim().is_empty() {
                    entry.provider_type.clone()
                } else {
                    self.asr_providers[idx].name.clone()
                };
            }
            if !set_default {
                entry.default = self.asr_providers[idx].default;
            }
            self.asr_providers[idx] = entry;
        } else {
            if entry.name.trim().is_empty() {
                entry.name = entry.provider_type.clone();
            }
            if !set_default {
                entry.default = false;
            }
            self.asr_providers.push(entry);
        }
    }

    pub fn resolve_doubao_provider(&self) -> Option<AsrProviderConfig> {
        let found = self
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "doubao" && p.default)
            .or_else(|| {
                self.asr_providers
                    .iter()
                    .find(|p| p.provider_type == "doubao")
            });
        if let Some(p) = found {
            let mut out = p.clone();
            if out.resource_id.trim().is_empty() {
                out.resource_id = default_resource_id();
            }
            return Some(out);
        }
        if !self.voice.app_key.is_empty() || !self.voice.access_key.is_empty() {
            let resource_id = if self.voice.resource_id.trim().is_empty() {
                default_resource_id()
            } else {
                self.voice.resource_id.clone()
            };
            return Some(AsrProviderConfig {
                name: "doubao".to_string(),
                provider_type: "doubao".to_string(),
                default: true,
                app_key: self.voice.app_key.clone(),
                access_key: self.voice.access_key.clone(),
                resource_id,
                ..Default::default()
            });
        }
        None
    }

    pub fn set_doubao_credentials(
        &mut self,
        app_key: String,
        access_key: String,
        resource_id: String,
    ) {
        self.set_doubao_auth(app_key, access_key, String::new(), resource_id);
    }

    pub fn set_doubao_auth(
        &mut self,
        app_key: String,
        access_key: String,
        api_key: String,
        resource_id: String,
    ) {
        let resource_id = if resource_id.trim().is_empty() {
            default_resource_id()
        } else {
            resource_id
        };

        let existing_idx = self
            .asr_providers
            .iter()
            .position(|p| p.provider_type == "doubao" && p.default)
            .or_else(|| {
                self.asr_providers
                    .iter()
                    .position(|p| p.provider_type == "doubao")
            });

        for p in &mut self.asr_providers {
            p.default = false;
        }

        if let Some(idx) = existing_idx {
            let entry = &mut self.asr_providers[idx];
            if entry.name.is_empty() {
                entry.name = "doubao".to_string();
            }
            entry.default = true;
            entry.app_key = app_key;
            entry.access_key = access_key;
            entry.api_key = api_key;
            entry.resource_id = resource_id;
        } else {
            self.asr_providers.push(AsrProviderConfig {
                name: "doubao".to_string(),
                provider_type: "doubao".to_string(),
                default: true,
                app_key,
                access_key,
                api_key,
                resource_id,
                ..Default::default()
            });
        }

        self.voice.app_key.clear();
        self.voice.access_key.clear();
        self.voice.resource_id.clear();
    }

    pub fn default_asr_provider(&self) -> Option<String> {
        let providers = self.resolve_asr_providers();
        if providers.is_empty() {
            return None;
        }
        for p in &providers {
            if p.default {
                return Some(p.name.clone());
            }
        }
        Some(providers[0].name.clone())
    }

    pub fn update_asr_default(&mut self, name: &str) {
        for p in &mut self.asr_providers {
            p.default = p.name == name;
        }
    }

    fn encrypt_secrets(&mut self, key: &[u8; 32]) -> Result<(), CryptoError> {
        for p in &mut self.asr_providers {
            encrypt_field(&mut p.app_key, key)?;
            encrypt_field(&mut p.access_key, key)?;
            encrypt_field(&mut p.resource_id, key)?;
            encrypt_field(&mut p.api_key, key)?;
            encrypt_field(&mut p.app_id, key)?;
            encrypt_field(&mut p.api_secret, key)?;
            encrypt_field(&mut p.dwa, key)?;
            encrypt_field(&mut p.extra_env, key)?;
            for value in p.extra.values_mut() {
                encrypt_field(value, key)?;
            }
        }
        encrypt_field(&mut self.voice.app_key, key)?;
        encrypt_field(&mut self.voice.access_key, key)?;
        encrypt_field(&mut self.voice.resource_id, key)?;
        Ok(())
    }

    fn decrypt_secrets(&mut self, key: &[u8; 32]) -> Result<(), CryptoError> {
        for p in &mut self.asr_providers {
            decrypt_field(&mut p.app_key, key)?;
            decrypt_field(&mut p.access_key, key)?;
            decrypt_field(&mut p.resource_id, key)?;
            decrypt_field(&mut p.api_key, key)?;
            // Decrypt legacy v0.4.0 `endpoint = "enc:..."` values deserialized via base_url alias.
            decrypt_field(&mut p.base_url, key)?;
            decrypt_field(&mut p.app_id, key)?;
            decrypt_field(&mut p.api_secret, key)?;
            decrypt_field(&mut p.dwa, key)?;
            decrypt_field(&mut p.extra_env, key)?;
            for value in p.extra.values_mut() {
                decrypt_field(value, key)?;
            }
        }
        decrypt_field(&mut self.voice.app_key, key)?;
        decrypt_field(&mut self.voice.access_key, key)?;
        decrypt_field(&mut self.voice.resource_id, key)?;
        Ok(())
    }
}

impl AsrProviderConfig {
    pub fn get(&self, key: &str) -> String {
        match key {
            "app_key" => self.app_key.clone(),
            "access_key" => self.access_key.clone(),
            "resource_id" => self.resource_id.clone(),
            "api_key" => self.api_key.clone(),
            "model" => self.model.clone(),
            "base_url" | "endpoint" => self.base_url.clone(),
            "app_id" => self.app_id.clone(),
            "api_secret" => self.api_secret.clone(),
            "dwa" => self.dwa.clone(),
            "domain" => self.domain.clone(),
            "accent" => self.accent.clone(),
            "pd" => self.pd.clone(),
            "lang" => self.lang.clone(),
            "strip_diarization_tags" => self
                .strip_diarization_tags
                .map(|v| v.to_string())
                .unwrap_or_default(),
            "auth_header" => self.auth_header.clone(),
            "auth_prefix" => self.auth_prefix.clone().unwrap_or_default(),
            "allow_empty_key" => {
                if self.allow_empty_key {
                    "true".to_string()
                } else {
                    String::new()
                }
            }
            "command" => self.command.clone(),
            "mode" => self.mode.clone(),
            "timeout_ms" => {
                if self.timeout_ms > 0 {
                    self.timeout_ms.to_string()
                } else {
                    String::new()
                }
            }
            "extra_env" => self.extra_env.clone(),
            other => self.extra.get(other).cloned().unwrap_or_default(),
        }
    }

    /// Sets a provider configuration field by key.
    ///
    /// For `"auth_prefix"`, an empty string clears `self.auth_prefix` to `None`
    /// (preserving lossless `get("auth_prefix") -> set("auth_prefix", "")` round-trips
    /// for adapters that default to `"Bearer "`). To explicitly override the prefix to
    /// an empty string (raw key with no prefix), assign `self.auth_prefix = Some(String::new())`
    /// directly; `to_cfg_map()` preserves `Some("")` verbatim.
    pub fn set(&mut self, key: &str, value: String) {
        match key {
            "app_key" => self.app_key = value,
            "access_key" => self.access_key = value,
            "resource_id" => self.resource_id = value,
            "api_key" => self.api_key = value,
            "model" => self.model = value,
            "base_url" | "endpoint" => self.base_url = value,
            "app_id" => self.app_id = value,
            "api_secret" => self.api_secret = value,
            "dwa" => self.dwa = value,
            "domain" => self.domain = value,
            "accent" => self.accent = value,
            "pd" => self.pd = value,
            "lang" => self.lang = value,
            "strip_diarization_tags" => {
                self.strip_diarization_tags = match value.trim().to_ascii_lowercase().as_str() {
                    "" => None,
                    "true" | "1" | "yes" => Some(true),
                    "false" | "0" | "no" => Some(false),
                    _ => None,
                };
            }
            "auth_header" => self.auth_header = value,
            "auth_prefix" => {
                self.auth_prefix = if value.is_empty() { None } else { Some(value) };
            }
            "allow_empty_key" => {
                self.allow_empty_key = matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "yes"
                );
            }
            "command" => self.command = value,
            "mode" => self.mode = value,
            "timeout_ms" => {
                self.timeout_ms = value.trim().parse::<u64>().unwrap_or(0);
            }
            "extra_env" => self.extra_env = value,
            other => {
                if value.is_empty() {
                    self.extra.remove(other);
                } else {
                    self.extra.insert(other.to_string(), value);
                }
            }
        }
    }

    pub fn to_cfg_map(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        map.insert("app_key".to_string(), self.app_key.clone());
        map.insert("access_key".to_string(), self.access_key.clone());
        map.insert("resource_id".to_string(), self.resource_id.clone());
        map.insert("api_key".to_string(), self.api_key.clone());
        map.insert("model".to_string(), self.model.clone());
        map.insert("base_url".to_string(), self.base_url.clone());
        map.insert("app_id".to_string(), self.app_id.clone());
        map.insert("api_secret".to_string(), self.api_secret.clone());
        map.insert("dwa".to_string(), self.dwa.clone());
        map.insert("domain".to_string(), self.domain.clone());
        map.insert("accent".to_string(), self.accent.clone());
        map.insert("pd".to_string(), self.pd.clone());
        map.insert("lang".to_string(), self.lang.clone());
        map.insert("language".to_string(), self.lang.clone());
        if let Some(strip) = self.strip_diarization_tags {
            map.insert("strip_diarization_tags".to_string(), strip.to_string());
        }
        if !self.auth_header.is_empty() {
            map.insert("auth_header".to_string(), self.auth_header.clone());
        }
        if let Some(ref prefix) = self.auth_prefix {
            map.insert("auth_prefix".to_string(), prefix.clone());
        }
        if self.allow_empty_key {
            map.insert("allow_empty_key".to_string(), "true".to_string());
        }
        if !self.command.is_empty() {
            map.insert("command".to_string(), self.command.clone());
        }
        if !self.mode.is_empty() {
            map.insert("mode".to_string(), self.mode.clone());
        }
        if self.timeout_ms > 0 {
            map.insert("timeout_ms".to_string(), self.timeout_ms.to_string());
        }
        if !self.extra_env.is_empty() {
            map.insert("extra_env".to_string(), self.extra_env.clone());
        }
        for (k, v) in &self.extra {
            map.insert(k.clone(), v.clone());
        }
        map
    }
}

fn encrypt_field(field: &mut String, key: &[u8; 32]) -> Result<(), CryptoError> {
    if field.is_empty() || field.starts_with(ENC_PREFIX) {
        return Ok(());
    }
    *field = encrypt_string(field, key)?;
    Ok(())
}

fn decrypt_field(field: &mut String, key: &[u8; 32]) -> Result<(), CryptoError> {
    if field.is_empty() || !field.starts_with(ENC_PREFIX) {
        return Ok(());
    }
    *field = decrypt_string(field, key)?;
    Ok(())
}

fn is_plaintext_secret(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(ENC_PREFIX)
}

pub fn has_plaintext_secrets(cfg: &Config) -> bool {
    for p in &cfg.asr_providers {
        if is_plaintext_secret(&p.app_key)
            || is_plaintext_secret(&p.access_key)
            || is_plaintext_secret(&p.resource_id)
            || is_plaintext_secret(&p.api_key)
            || is_plaintext_secret(&p.app_id)
            || is_plaintext_secret(&p.api_secret)
            || is_plaintext_secret(&p.dwa)
            || is_plaintext_secret(&p.extra_env)
        {
            return true;
        }
        if p.extra.values().any(|v| is_plaintext_secret(v)) {
            return true;
        }
    }
    is_plaintext_secret(&cfg.voice.app_key)
        || is_plaintext_secret(&cfg.voice.access_key)
        || is_plaintext_secret(&cfg.voice.resource_id)
}

pub fn has_encrypted_secrets(cfg: &Config) -> bool {
    for p in &cfg.asr_providers {
        if p.app_key.starts_with(ENC_PREFIX)
            || p.access_key.starts_with(ENC_PREFIX)
            || p.resource_id.starts_with(ENC_PREFIX)
            || p.api_key.starts_with(ENC_PREFIX)
            || p.base_url.starts_with(ENC_PREFIX)
            || p.app_id.starts_with(ENC_PREFIX)
            || p.api_secret.starts_with(ENC_PREFIX)
            || p.dwa.starts_with(ENC_PREFIX)
            || p.extra_env.starts_with(ENC_PREFIX)
        {
            return true;
        }
        if p.extra.values().any(|v| v.starts_with(ENC_PREFIX)) {
            return true;
        }
    }
    cfg.voice.app_key.starts_with(ENC_PREFIX)
        || cfg.voice.access_key.starts_with(ENC_PREFIX)
        || cfg.voice.resource_id.starts_with(ENC_PREFIX)
}

fn secrets_equal(a: &Config, b: &Config) -> bool {
    if a.asr_providers.len() != b.asr_providers.len() {
        return false;
    }
    for (x, y) in a.asr_providers.iter().zip(b.asr_providers.iter()) {
        if x.app_key != y.app_key
            || x.access_key != y.access_key
            || x.resource_id != y.resource_id
            || x.api_key != y.api_key
            || x.app_id != y.app_id
            || x.api_secret != y.api_secret
            || x.dwa != y.dwa
            || x.extra_env != y.extra_env
            || x.extra != y.extra
        {
            return false;
        }
    }
    a.voice.app_key == b.voice.app_key
        && a.voice.access_key == b.voice.access_key
        && a.voice.resource_id == b.voice.resource_id
}

pub fn default_config_path() -> PathBuf {
    config_dir().join("config.toml")
}

fn find_config_candidates(xdg: Option<&str>, home: Option<&str>) -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from("./config.toml")];
    if let Some(xdg) = xdg.filter(|s| !s.trim().is_empty()) {
        candidates.push(PathBuf::from(xdg).join("koe").join("config.toml"));
    }
    if let Some(home) = home.filter(|s| !s.trim().is_empty()) {
        candidates.push(
            PathBuf::from(home)
                .join(".config")
                .join("koe")
                .join("config.toml"),
        );
    }
    candidates
}

pub fn find_config() -> Option<PathBuf> {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    find_config_candidates(xdg.as_deref(), home.as_deref())
        .into_iter()
        .find(|p| p.exists())
}

pub fn load_config_raw(path: Option<&Path>) -> Result<Config, ConfigError> {
    let resolved = match path {
        Some(p) => Some(p.to_path_buf()),
        None => find_config(),
    };
    let Some(path) = resolved else {
        return Ok(Config::default());
    };
    let data = match fs::read_to_string(&path) {
        Ok(d) => d,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => return Err(ConfigError::Io(err)),
    };
    let cfg: Config = toml::from_str(&data)?;
    Ok(cfg)
}

pub fn load_config(path: Option<&Path>, key_path: Option<&Path>) -> Result<Config, ConfigError> {
    let mut cfg = load_config_raw(path)?;
    if has_encrypted_secrets(&cfg) {
        let kp = key_path
            .map(Path::to_path_buf)
            .unwrap_or_else(key_file_path);
        let key = load_existing_key_at(&kp)?;
        cfg.decrypt_secrets(&key)?;
    }
    Ok(cfg)
}

fn unique_tmp_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let mut rnd = [0u8; 8];
    OsRng.fill_bytes(&mut rnd);
    let suffix = u64::from_le_bytes(rnd);
    parent.join(format!(
        ".{file_name}.tmp.{}.{suffix:016x}",
        std::process::id()
    ))
}

fn write_file_0600_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let (tmp_path, mut file) = loop {
        let candidate = unique_tmp_path(path);
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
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
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

pub fn save_config(
    cfg: &Config,
    path: Option<&Path>,
    key_path: Option<&Path>,
) -> Result<(), ConfigError> {
    let target = path
        .map(Path::to_path_buf)
        .or_else(find_config)
        .unwrap_or_else(default_config_path);
    let kp = key_path
        .map(Path::to_path_buf)
        .unwrap_or_else(key_file_path);
    let key = load_or_create_key_at(&kp)?;

    let mut cloned = cfg.clone();
    cloned.clipboard.max_items = cloned.clipboard.clamped_max_items();
    cloned.encrypt_secrets(&key)?;
    let encoded = toml::to_string_pretty(&cloned)?;
    write_file_0600_atomic(&target, encoded.as_bytes())?;
    Ok(())
}

pub fn migrate_plaintext_secrets(path: &Path, key_path: &Path) -> Result<bool, ConfigError> {
    let raw_bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(ConfigError::Io(err)),
    };
    let raw_str = std::str::from_utf8(&raw_bytes)?;
    let raw_cfg: Config = toml::from_str(raw_str)?;
    if !has_plaintext_secrets(&raw_cfg) {
        return Ok(false);
    }

    let key = if has_encrypted_secrets(&raw_cfg) {
        load_existing_key_at(key_path)?
    } else {
        load_or_create_key_at(key_path)?
    };

    // Decrypt any existing enc: fields first; fail before touching disk if key is wrong.
    let mut live = raw_cfg;
    live.decrypt_secrets(&key)?;

    // Encrypt, serialize to TOML, then deserialize and decrypt to prove serialized round-trip.
    let mut encrypted = live.clone();
    encrypted.encrypt_secrets(&key)?;
    let encoded = toml::to_string_pretty(&encrypted)?;

    let mut verified: Config = toml::from_str(&encoded)?;
    if has_plaintext_secrets(&verified) {
        return Err(ConfigError::MigrationVerificationFailed);
    }
    verified.decrypt_secrets(&key)?;
    if !secrets_equal(&live, &verified) {
        return Err(ConfigError::MigrationVerificationFailed);
    }

    let backup_path = PathBuf::from(format!("{}.bak", path.display()));
    write_file_0600_atomic(&backup_path, &raw_bytes)?;
    write_file_0600_atomic(path, encoded.as_bytes())?;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::tempdir;

    use super::*;
    use crate::crypto::{ENC_PREFIX, encrypt_string, load_or_create_key_at};

    #[test]
    fn load_save_preserves_extra_fields_and_does_not_mutate_in_memory_plaintext() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        let mut provider = AsrProviderConfig {
            name: "local-whisper".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-plain-123".to_string(),
            ..Default::default()
        };
        provider.set(
            "custom_endpoint",
            "http://127.0.0.1:11434/v1/audio/transcriptions".to_string(),
        );

        let mut cfg = Config::default();
        cfg.asr_providers.push(provider);

        save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();

        // Caller's in-memory config stays plaintext
        assert_eq!(cfg.asr_providers[0].api_key, "sk-plain-123");
        assert_eq!(
            cfg.asr_providers[0].get("custom_endpoint"),
            "http://127.0.0.1:11434/v1/audio/transcriptions"
        );

        // On-disk config has encrypted api_key and encrypted extra["custom_endpoint"]
        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(raw.asr_providers[0].api_key.starts_with(ENC_PREFIX));
        assert!(
            raw.asr_providers[0]
                .get("custom_endpoint")
                .starts_with(ENC_PREFIX)
        );
        assert!(!has_plaintext_secrets(&raw));
        assert!(has_encrypted_secrets(&raw));

        // Reloading decrypts both typed and extra fields
        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(loaded.asr_providers[0].api_key, "sk-plain-123");
        assert_eq!(
            loaded.asr_providers[0].get("custom_endpoint"),
            "http://127.0.0.1:11434/v1/audio/transcriptions"
        );
    }

    #[test]
    fn legacy_voice_keys_synthesize_doubao_provider() {
        let mut cfg = Config::default();
        cfg.voice.app_key = "legacy-app".to_string();
        cfg.voice.access_key = "legacy-access".to_string();

        let providers = cfg.resolve_asr_providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name, "doubao");
        assert_eq!(providers[0].provider_type, "doubao");
        assert!(providers[0].default);
        assert_eq!(providers[0].app_key, "legacy-app");
        assert_eq!(providers[0].access_key, "legacy-access");
        assert_eq!(providers[0].resource_id, DEFAULT_DOUBAO_RESOURCE_ID);
        assert_eq!(cfg.default_asr_provider().as_deref(), Some("doubao"));
    }

    #[test]
    fn default_config_and_omitted_voice_section_have_no_plaintext_secrets() {
        assert!(!has_plaintext_secrets(&Config::default()));

        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let key = load_or_create_key_at(&key_path).unwrap();

        let enc_api_key = encrypt_string("sk-already-encrypted", &key).unwrap();
        let raw_toml = format!(
            r#"[[asr_providers]]
name = "whisper"
type = "openai-whisper"
default = true
api_key = "{enc_api_key}"
"#
        );
        std::fs::write(&cfg_path, &raw_toml).unwrap();

        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw));
        assert!(has_encrypted_secrets(&raw));

        let migrated = migrate_plaintext_secrets(&cfg_path, &key_path).unwrap();
        assert!(!migrated);
        let bak_path = PathBuf::from(format!("{}.bak", cfg_path.display()));
        assert!(!bak_path.exists());
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), raw_toml);
    }

    #[test]
    fn migrate_rejects_invalid_utf8_without_modifying_file() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        let invalid_bytes = b"[[asr_providers]]\nname = \"x\"\ntype = \"openai-whisper\"\napi_key = \"plain\"\n# bad bytes: \xff\xfe\n";
        std::fs::write(&cfg_path, invalid_bytes).unwrap();

        let res = migrate_plaintext_secrets(&cfg_path, &key_path);
        assert!(res.is_err(), "invalid UTF-8 must abort migration");
        assert_eq!(std::fs::read(&cfg_path).unwrap(), invalid_bytes);
        let bak_path = PathBuf::from(format!("{}.bak", cfg_path.display()));
        assert!(!bak_path.exists());
    }

    #[test]
    fn migrate_verifies_serialized_toml_roundtrip_with_special_chars() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        let raw_toml = r#"[[asr_providers]]
name = "special"
type = "openai-whisper"
default = true
api_key = "sk-\"quoted\"\nline2\\slash\t中文"
custom_extra = "extra-secret-value"
"#;
        std::fs::write(&cfg_path, raw_toml).unwrap();

        assert!(migrate_plaintext_secrets(&cfg_path, &key_path).unwrap());
        let raw_after = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw_after));
        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(
            loaded.asr_providers[0].api_key,
            "sk-\"quoted\"\nline2\\slash\t中文"
        );
        assert_eq!(
            loaded.asr_providers[0].get("custom_extra"),
            "extra-secret-value"
        );
    }

    #[test]
    fn concurrent_save_config_has_no_temp_collisions_or_leftovers() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let _ = load_or_create_key_at(&key_path).unwrap();

        let mut handles = Vec::new();
        for t in 0..16 {
            let cfg_path = cfg_path.clone();
            let key_path = key_path.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10 {
                    let mut cfg = Config::default();
                    cfg.asr_providers.push(AsrProviderConfig {
                        name: format!("p-{t}-{i}"),
                        provider_type: "openai-whisper".to_string(),
                        default: true,
                        api_key: format!("sk-{t}-{i}"),
                        ..Default::default()
                    });
                    save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(loaded.asr_providers.len(), 1);
        assert!(loaded.asr_providers[0].api_key.starts_with("sk-"));
        assert_eq!(
            std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn write_file_0600_atomic_cleans_up_temp_file_on_rename_error() {
        let dir = tempdir().unwrap();
        let target_as_dir = dir.path().join("config.toml");
        std::fs::create_dir(&target_as_dir).unwrap();

        let err = write_file_0600_atomic(&target_as_dir, b"test = true\n");
        assert!(err.is_err());

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }

    #[test]
    fn migrate_mixed_enc_and_plaintext_creates_0600_backup_and_roundtrips() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let key = load_or_create_key_at(&key_path).unwrap();

        let pre_enc_app_key = encrypt_string("already-encrypted-app", &key).unwrap();
        let raw_toml = format!(
            r#"[voice]
enabled = true
mode = "toggle"
push_to_talk = "F9"
resource_id = "volc.bigasr.sauc.duration"

[[asr_providers]]
name = "mixed"
type = "doubao"
default = true
app_key = "{pre_enc_app_key}"
api_key = "plain-api-key"
custom_token = "plain-extra-secret"
"#
        );
        std::fs::write(&cfg_path, &raw_toml).unwrap();

        let migrated = migrate_plaintext_secrets(&cfg_path, &key_path).unwrap();
        assert!(migrated);

        let bak_path = PathBuf::from(format!("{}.bak", cfg_path.display()));
        assert!(bak_path.exists());
        assert_eq!(std::fs::read_to_string(&bak_path).unwrap(), raw_toml);
        assert_eq!(
            std::fs::metadata(&bak_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let raw_after = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw_after));
        assert!(has_encrypted_secrets(&raw_after));

        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(loaded.asr_providers[0].app_key, "already-encrypted-app");
        assert_eq!(loaded.asr_providers[0].api_key, "plain-api-key");
        assert_eq!(
            loaded.asr_providers[0].get("custom_token"),
            "plain-extra-secret"
        );

        // Second migration call is a no-op
        assert!(!migrate_plaintext_secrets(&cfg_path, &key_path).unwrap());
    }

    #[test]
    fn migrate_leaves_original_untouched_on_bad_key() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key1_path = dir.path().join("key1");
        let key2_path = dir.path().join("key2");
        let key1 = load_or_create_key_at(&key1_path).unwrap();
        let _key2 = load_or_create_key_at(&key2_path).unwrap();

        let enc_with_key1 = encrypt_string("secret-under-key1", &key1).unwrap();
        let raw_toml = format!(
            r#"[[asr_providers]]
name = "broken"
type = "doubao"
app_key = "{enc_with_key1}"
api_key = "new-plaintext"
"#
        );
        std::fs::write(&cfg_path, &raw_toml).unwrap();

        let res = migrate_plaintext_secrets(&cfg_path, &key2_path);
        assert!(res.is_err());
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), raw_toml);
        let bak_path = PathBuf::from(format!("{}.bak", cfg_path.display()));
        assert!(!bak_path.exists());
    }

    #[test]
    fn default_and_candidate_config_paths_use_koe() {
        let def = default_config_path();
        assert_eq!(
            def.file_name().and_then(|s| s.to_str()),
            Some("config.toml")
        );
        assert_eq!(
            def.parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str()),
            Some("koe")
        );

        let candidates = find_config_candidates(Some("/tmp/xdg-cfg"), Some("/home/alice"));
        assert_eq!(
            candidates,
            vec![
                PathBuf::from("./config.toml"),
                PathBuf::from("/tmp/xdg-cfg/koe/config.toml"),
                PathBuf::from("/home/alice/.config/koe/config.toml"),
            ]
        );
        assert_eq!(
            find_config_candidates(None, Some("/home/alice")),
            vec![
                PathBuf::from("./config.toml"),
                PathBuf::from("/home/alice/.config/koe/config.toml"),
            ]
        );
    }

    #[test]
    fn doubao_save_preserves_legacy_non_doubao_providers_and_clears_voice_secrets() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let key = load_or_create_key_at(&key_path).unwrap();

        let enc_whisper_key = encrypt_string("sk-legacy-whisper", &key).unwrap();
        let enc_legacy_app = encrypt_string("legacy-voice-app", &key).unwrap();
        let enc_legacy_access = encrypt_string("legacy-voice-access", &key).unwrap();
        let raw_toml = format!(
            r#"[voice]
enabled = true
mode = "toggle"
push_to_talk = "F9"
app_key = "{enc_legacy_app}"
access_key = "{enc_legacy_access}"

[[asr_providers]]
name = "whisper"
type = "openai-whisper"
default = true
api_key = "{enc_whisper_key}"
"#
        );
        std::fs::write(&cfg_path, &raw_toml).unwrap();

        let mut cfg = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        let initial_doubao = cfg
            .resolve_doubao_provider()
            .expect("should fall back to legacy [voice] Doubao credentials");
        assert_eq!(initial_doubao.provider_type, "doubao");
        assert_eq!(initial_doubao.app_key, "legacy-voice-app");
        assert_eq!(initial_doubao.access_key, "legacy-voice-access");
        assert_eq!(initial_doubao.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);

        cfg.set_doubao_credentials(
            "new-doubao-app".to_string(),
            "new-doubao-access".to_string(),
            "volc.seedasr.sauc.concurrent".to_string(),
        );
        save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();

        let on_disk_text = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(!on_disk_text.contains("new-doubao-app"));
        assert!(!on_disk_text.contains("new-doubao-access"));
        assert!(!on_disk_text.contains("sk-legacy-whisper"));
        assert!(!on_disk_text.contains("legacy-voice-app"));
        assert!(!on_disk_text.contains("legacy-voice-access"));

        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw));
        assert!(has_encrypted_secrets(&raw));

        let mut reloaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        let doubao = reloaded
            .resolve_doubao_provider()
            .expect("should resolve saved Doubao provider");
        assert_eq!(doubao.name, "doubao");
        assert_eq!(doubao.provider_type, "doubao");
        assert!(doubao.default);
        assert_eq!(doubao.app_key, "new-doubao-app");
        assert_eq!(doubao.access_key, "new-doubao-access");
        assert_eq!(doubao.resource_id, "volc.seedasr.sauc.concurrent");

        let whisper = reloaded
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "openai-whisper")
            .expect("legacy openai-whisper entry must be preserved");
        assert!(!whisper.default);
        assert_eq!(whisper.api_key, "sk-legacy-whisper");

        assert!(reloaded.voice.app_key.is_empty());
        assert!(reloaded.voice.access_key.is_empty());
        assert!(reloaded.voice.resource_id.is_empty());

        // Updating Doubao auth with X-Api-Key mutates the existing entry in-place, encrypts api_key,
        // and defaults empty resource_id to Seed ASR 2.0.
        reloaded.set_doubao_auth(
            "updated-app".to_string(),
            "updated-access".to_string(),
            "volc-single-api-key".to_string(),
            String::new(),
        );
        assert_eq!(reloaded.asr_providers.len(), 2);
        save_config(&reloaded, Some(&cfg_path), Some(&key_path)).unwrap();
        assert!(
            !std::fs::read_to_string(&cfg_path)
                .unwrap()
                .contains("volc-single-api-key")
        );
        let reloaded_again = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        let updated = reloaded_again.resolve_doubao_provider().unwrap();
        assert_eq!(updated.app_key, "updated-app");
        assert_eq!(updated.access_key, "updated-access");
        assert_eq!(updated.api_key, "volc-single-api-key");
        assert_eq!(updated.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);
    }

    #[test]
    fn app_config_defaults_and_ignores_legacy_web_and_overlay_tables() {
        let legacy_toml = r#"[voice]
enabled = true
push_to_talk = "F9"

[web]
enabled = true
port = 8391

[overlay]
enabled = false
position = "top-right"
idle_visible = true
scale = 1.5
"#;
        let cfg: Config = toml::from_str(legacy_toml).unwrap();
        assert_eq!(cfg.app, AppConfig::default());
        assert!(!cfg.app.autostart);
        assert!(cfg.app.notify_on_error);
        assert!(cfg.app.capsule_enabled);
        assert_eq!(cfg.app.capsule_position, "bottom-center");

        let explicit_toml = r#"[app]
autostart = true
notify_on_error = false
capsule_enabled = false
capsule_position = "top-center"
"#;
        let explicit: Config = toml::from_str(explicit_toml).unwrap();
        assert!(explicit.app.autostart);
        assert!(!explicit.app.notify_on_error);
        assert!(!explicit.app.capsule_enabled);
        assert_eq!(explicit.app.capsule_position, "top-center");
    }

    #[test]
    fn example_config_toml_parses_with_doubao_provider() {
        let example = include_str!("../../../../config.toml.example");
        let cfg: Config = toml::from_str(example).expect("config.toml.example must parse cleanly");
        assert!(!cfg.app.autostart);
        assert!(cfg.app.notify_on_error);
        assert!(cfg.app.capsule_enabled);
        assert_eq!(cfg.app.capsule_position, "bottom-center");
        assert!(cfg.voice.enabled);
        assert_eq!(cfg.voice.mode, "toggle");
        assert_eq!(cfg.voice.push_to_talk, "F9");
        assert!(cfg.voice.auto_submit);
        let doubao = cfg
            .resolve_doubao_provider()
            .expect("config.toml.example must define a valid doubao provider");
        assert_eq!(doubao.provider_type, "doubao");
        assert!(!doubao.app_key.is_empty());
        assert!(!doubao.access_key.is_empty());
        assert_eq!(cfg.clipboard, ClipboardConfig::default());
        assert!(cfg.clipboard.enabled);
        assert!(cfg.clipboard.auto_paste);
        assert!(cfg.clipboard.takeover_super_v);
        assert_eq!(cfg.clipboard.max_items, 50);
    }

    #[test]
    fn clipboard_config_defaults_when_section_omitted_and_roundtrips_with_clamping() {
        let legacy_toml = r#"[app]
autostart = false

[voice]
enabled = true
push_to_talk = "F9"
"#;
        let legacy: Config = toml::from_str(legacy_toml).unwrap();
        assert_eq!(
            legacy.clipboard,
            ClipboardConfig {
                enabled: true,
                auto_paste: true,
                takeover_super_v: true,
                max_items: 50,
            }
        );

        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        let mut cfg = Config {
            clipboard: ClipboardConfig {
                enabled: false,
                auto_paste: false,
                takeover_super_v: false,
                max_items: 120,
            },
            ..Default::default()
        };
        cfg.set_doubao_auth(
            "app-1".to_string(),
            "access-1".to_string(),
            "api-1".to_string(),
            String::new(),
        );
        save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();

        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(has_encrypted_secrets(&raw));
        assert!(!has_plaintext_secrets(&raw));
        assert_eq!(raw.clipboard, cfg.clipboard);

        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(loaded.clipboard, cfg.clipboard);
        let doubao = loaded.resolve_doubao_provider().unwrap();
        assert_eq!(doubao.api_key, "api-1");

        let low_toml = "[clipboard]\nmax_items = 0\n";
        let low: Config = toml::from_str(low_toml).unwrap();
        assert_eq!(low.clipboard.max_items, 1);

        let high_toml = "[clipboard]\nmax_items = 9999\n";
        let high: Config = toml::from_str(high_toml).unwrap();
        assert_eq!(high.clipboard.max_items, 500);

        let mut unclamped = Config::default();
        unclamped.clipboard.max_items = 0;
        save_config(&unclamped, Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(
            load_config(Some(&cfg_path), Some(&key_path))
                .unwrap()
                .clipboard
                .max_items,
            1
        );
    }

    #[test]
    fn resolve_active_asr_provider_prefers_default_then_first_then_legacy_voice() {
        // Empty config resolves to None.
        assert!(Config::default().resolve_active_asr_provider().is_none());

        // Legacy [voice] app_key/access_key synthesizes doubao with default resource_id.
        let mut legacy = Config::default();
        legacy.voice.app_key = "legacy-app".to_string();
        legacy.voice.access_key = "legacy-access".to_string();
        let active_legacy = legacy
            .resolve_active_asr_provider()
            .expect("legacy [voice] must synthesize doubao");
        assert_eq!(active_legacy.provider_type, "doubao");
        assert_eq!(active_legacy.name, "doubao");
        assert!(active_legacy.default);
        assert_eq!(active_legacy.app_key, "legacy-app");
        assert_eq!(active_legacy.access_key, "legacy-access");
        assert_eq!(active_legacy.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);

        // First entry wins when no entry is marked default = true.
        let mut no_default = Config::default();
        no_default.asr_providers.push(AsrProviderConfig {
            name: "moss".to_string(),
            provider_type: "moss".to_string(),
            default: false,
            api_key: "sk-moss".to_string(),
            ..Default::default()
        });
        no_default.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: false,
            app_key: "app-1".to_string(),
            ..Default::default()
        });
        let active_first = no_default.resolve_active_asr_provider().unwrap();
        assert_eq!(active_first.name, "moss");
        assert_eq!(active_first.provider_type, "moss");

        // Entry with default = true wins over earlier entries.
        let mut with_default = no_default.clone();
        with_default.asr_providers[1].default = true;
        let active_def = with_default.resolve_active_asr_provider().unwrap();
        assert_eq!(active_def.name, "doubao");
        assert_eq!(active_def.provider_type, "doubao");
        assert_eq!(active_def.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);
    }

    #[test]
    fn upsert_asr_provider_preserves_siblings_and_toggles_single_default() {
        let mut cfg = Config::default();
        cfg.upsert_asr_provider(
            AsrProviderConfig {
                name: "doubao".to_string(),
                provider_type: "doubao".to_string(),
                app_key: "app-orig".to_string(),
                access_key: "acc-orig".to_string(),
                ..Default::default()
            },
            true,
        );
        assert_eq!(cfg.asr_providers.len(), 1);
        assert!(cfg.asr_providers[0].default);
        assert_eq!(cfg.asr_providers[0].resource_id, DEFAULT_DOUBAO_RESOURCE_ID);

        // Upserting moss with set_default = true clears doubao.default and preserves doubao creds.
        cfg.upsert_asr_provider(
            AsrProviderConfig {
                name: "moss".to_string(),
                provider_type: "moss".to_string(),
                api_key: "sk-moss".to_string(),
                ..Default::default()
            },
            true,
        );
        assert_eq!(cfg.asr_providers.len(), 2);
        let doubao = cfg
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "doubao")
            .unwrap();
        let moss = cfg
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "moss")
            .unwrap();
        assert!(!doubao.default);
        assert_eq!(doubao.app_key, "app-orig");
        assert_eq!(doubao.access_key, "acc-orig");
        assert!(moss.default);
        assert_eq!(moss.api_key, "sk-moss");

        // Subsequent upsert of doubao restores default = true without duplicating entries.
        cfg.upsert_asr_provider(
            AsrProviderConfig {
                name: "doubao".to_string(),
                provider_type: "doubao".to_string(),
                app_key: "app-updated".to_string(),
                access_key: "acc-updated".to_string(),
                ..Default::default()
            },
            true,
        );
        assert_eq!(cfg.asr_providers.len(), 2);
        assert_eq!(cfg.asr_providers.iter().filter(|p| p.default).count(), 1);
        let doubao = cfg
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "doubao")
            .unwrap();
        let moss = cfg
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "moss")
            .unwrap();
        assert!(doubao.default);
        assert_eq!(doubao.app_key, "app-updated");
        assert_eq!(doubao.access_key, "acc-updated");
        assert!(!moss.default);
        assert_eq!(moss.api_key, "sk-moss");

        // Upserting moss with set_default = false updates in place without stealing default.
        cfg.upsert_asr_provider(
            AsrProviderConfig {
                name: "moss".to_string(),
                provider_type: "moss".to_string(),
                api_key: "sk-moss-2".to_string(),
                ..Default::default()
            },
            false,
        );
        assert_eq!(cfg.asr_providers.len(), 2);
        assert!(cfg.asr_providers[0].default);
        assert!(!cfg.asr_providers[1].default);
        assert_eq!(cfg.asr_providers[1].api_key, "sk-moss-2");
    }

    #[test]
    fn typed_non_secret_fields_stay_plaintext_while_extra_env_and_extra_encrypt() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        let raw_toml = r#"[[asr_providers]]
name = "custom"
type = "custom-command"
default = true
endpoint = "http://127.0.0.1:8080/v1/audio/transcriptions"
strip_diarization_tags = false
auth_header = "X-Custom-Key"
auth_prefix = ""
allow_empty_key = true
command = "/usr/local/bin/my-asr"
mode = "pcm_stream"
timeout_ms = 25000
api_key = "sk-secret-key"
extra_env = "FOO=bar\nTOKEN=xyz"
custom_extra = "extra-secret-123"
"#;
        std::fs::write(&cfg_path, raw_toml).unwrap();

        // Deserializes endpoint alias into base_url and populates all typed fields.
        let mut cfg = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(has_plaintext_secrets(&cfg));
        let p = &cfg.asr_providers[0];
        assert_eq!(p.base_url, "http://127.0.0.1:8080/v1/audio/transcriptions");
        assert_eq!(p.strip_diarization_tags, Some(false));
        assert_eq!(p.auth_header, "X-Custom-Key");
        assert_eq!(p.auth_prefix, Some(String::new()));
        assert!(p.allow_empty_key);
        assert_eq!(p.command, "/usr/local/bin/my-asr");
        assert_eq!(p.mode, "pcm_stream");
        assert_eq!(p.timeout_ms, 25000);
        assert_eq!(p.api_key, "sk-secret-key");
        assert_eq!(p.extra_env, "FOO=bar\nTOKEN=xyz");
        assert_eq!(p.get("custom_extra"), "extra-secret-123");

        // Save encrypted config; caller's in-memory values remain plaintext.
        save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(cfg.asr_providers[0].extra_env, "FOO=bar\nTOKEN=xyz");
        assert_eq!(cfg.asr_providers[0].api_key, "sk-secret-key");

        let disk_text = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(disk_text.contains("base_url = \"http://127.0.0.1:8080/v1/audio/transcriptions\""));
        assert!(disk_text.contains("strip_diarization_tags = false"));
        assert!(disk_text.contains("auth_header = \"X-Custom-Key\""));
        assert!(disk_text.contains("auth_prefix = \"\""));
        assert!(disk_text.contains("allow_empty_key = true"));
        assert!(disk_text.contains("command = \"/usr/local/bin/my-asr\""));
        assert!(disk_text.contains("mode = \"pcm_stream\""));
        assert!(disk_text.contains("timeout_ms = 25000"));
        assert!(!disk_text.contains("sk-secret-key"));
        assert!(!disk_text.contains("FOO=bar"));
        assert!(!disk_text.contains("extra-secret-123"));

        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw));
        assert!(has_encrypted_secrets(&raw));
        assert!(raw.asr_providers[0].api_key.starts_with(ENC_PREFIX));
        assert!(raw.asr_providers[0].extra_env.starts_with(ENC_PREFIX));
        assert!(raw.asr_providers[0].get("custom_extra").starts_with(ENC_PREFIX));

        // Reload decrypts secrets and round-trips identically.
        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        let lp = &loaded.asr_providers[0];
        assert_eq!(lp.base_url, "http://127.0.0.1:8080/v1/audio/transcriptions");
        assert_eq!(lp.strip_diarization_tags, Some(false));
        assert_eq!(lp.auth_header, "X-Custom-Key");
        assert_eq!(lp.auth_prefix, Some(String::new()));
        assert!(lp.allow_empty_key);
        assert_eq!(lp.command, "/usr/local/bin/my-asr");
        assert_eq!(lp.mode, "pcm_stream");
        assert_eq!(lp.timeout_ms, 25000);
        assert_eq!(lp.api_key, "sk-secret-key");
        assert_eq!(lp.extra_env, "FOO=bar\nTOKEN=xyz");
        assert_eq!(lp.get("custom_extra"), "extra-secret-123");

        // to_cfg_map exports typed keys verbatim, including empty Some("") auth_prefix.
        let map = lp.to_cfg_map();
        assert_eq!(
            map.get("strip_diarization_tags").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            map.get("auth_header").map(String::as_str),
            Some("X-Custom-Key")
        );
        assert_eq!(map.get("auth_prefix").map(String::as_str), Some(""));
        assert_eq!(
            map.get("allow_empty_key").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            map.get("command").map(String::as_str),
            Some("/usr/local/bin/my-asr")
        );
        assert_eq!(map.get("mode").map(String::as_str), Some("pcm_stream"));
        assert_eq!(map.get("timeout_ms").map(String::as_str), Some("25000"));
        assert_eq!(
            map.get("extra_env").map(String::as_str),
            Some("FOO=bar\nTOKEN=xyz")
        );
        assert_eq!(
            map.get("custom_extra").map(String::as_str),
            Some("extra-secret-123")
        );

        // get()/set() stay consistent with new typed fields.
        cfg.asr_providers[0].set("auth_prefix", "Token ".to_string());
        cfg.asr_providers[0].set("strip_diarization_tags", "true".to_string());
        cfg.asr_providers[0].set("timeout_ms", "1234".to_string());
        cfg.asr_providers[0].set("allow_empty_key", "false".to_string());
        assert_eq!(cfg.asr_providers[0].get("auth_prefix"), "Token ");
        assert_eq!(cfg.asr_providers[0].get("strip_diarization_tags"), "true");
        assert_eq!(cfg.asr_providers[0].get("timeout_ms"), "1234");
        assert_eq!(cfg.asr_providers[0].get("allow_empty_key"), "");
        let map2 = cfg.asr_providers[0].to_cfg_map();
        assert!(!map2.contains_key("allow_empty_key"));
    }

    #[test]
    fn auth_prefix_get_set_roundtrip_preserves_none_and_direct_empty_override() {
        let mut p = AsrProviderConfig {
            name: "test".to_string(),
            provider_type: "moss".to_string(),
            ..Default::default()
        };
        assert_eq!(p.auth_prefix, None);

        // Default get("") -> set("") round-trip keeps None and omits auth_prefix from TOML/cfg map.
        let initial = p.get("auth_prefix");
        assert_eq!(initial, "");
        p.set("auth_prefix", initial);
        assert_eq!(p.auth_prefix, None);
        assert!(!p.to_cfg_map().contains_key("auth_prefix"));
        assert!(!toml::to_string_pretty(&p).unwrap().contains("auth_prefix"));

        // Non-empty set stores Some(...).
        p.set("auth_prefix", "Token ".to_string());
        assert_eq!(p.auth_prefix.as_deref(), Some("Token "));
        assert_eq!(p.get("auth_prefix"), "Token ");
        assert_eq!(
            p.to_cfg_map().get("auth_prefix").map(String::as_str),
            Some("Token ")
        );

        // Empty set clears back to None.
        p.set("auth_prefix", String::new());
        assert_eq!(p.auth_prefix, None);
        assert!(!p.to_cfg_map().contains_key("auth_prefix"));

        // Direct Some("") override serializes `auth_prefix = ""` and emits `auth_prefix -> ""`.
        p.auth_prefix = Some(String::new());
        let encoded = toml::to_string_pretty(&p).unwrap();
        assert!(encoded.contains("auth_prefix = \"\""));
        assert_eq!(
            p.to_cfg_map().get("auth_prefix").map(String::as_str),
            Some("")
        );
    }

    #[test]
    fn voice_config_backup_provider_and_replacements_roundtrip_and_default_empty() {
        let def = Config::default();
        assert!(def.voice.backup_provider.is_empty());
        assert!(def.voice.replacements.is_empty());
        let serialized_def = toml::to_string_pretty(&def).unwrap();
        assert!(!serialized_def.contains("backup_provider"));
        assert!(!serialized_def.contains("replacements"));

        let raw_toml = r#"[voice]
enabled = true
push_to_talk = "F9"
backup_provider = "xiaomi-mimo-asr"

[[voice.replacements]]
from = "AS2"
to = "ASR"

[[voice.replacements]]
from = "箭头函数"
to = "=>"
"#;
        let parsed: Config = toml::from_str(raw_toml).unwrap();
        assert_eq!(parsed.voice.backup_provider, "xiaomi-mimo-asr");
        assert_eq!(
            parsed.voice.replacements,
            vec![
                TextReplacement {
                    from: "AS2".to_string(),
                    to: "ASR".to_string(),
                },
                TextReplacement {
                    from: "箭头函数".to_string(),
                    to: "=>".to_string(),
                },
            ]
        );

        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        save_config(&parsed, Some(&cfg_path), Some(&key_path)).unwrap();
        let reloaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(reloaded.voice.backup_provider, "xiaomi-mimo-asr");
        assert_eq!(reloaded.voice.replacements, parsed.voice.replacements);
    }

    #[test]
    fn resolve_backup_asr_provider_matches_type_or_name_skips_same_as_active_and_defaults_doubao() {
        let mut cfg = Config::default();
        assert!(cfg.resolve_backup_asr_provider().is_none());

        cfg.asr_providers.push(AsrProviderConfig {
            name: "primary-doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            app_key: "app".to_string(),
            access_key: "acc".to_string(),
            ..Default::default()
        });
        cfg.asr_providers.push(AsrProviderConfig {
            name: "mimo-fallback".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            api_key: "sk-mimo".to_string(),
            ..Default::default()
        });

        // Empty backup_provider -> None
        assert!(cfg.resolve_backup_asr_provider().is_none());

        // Same provider_type as active -> None
        cfg.voice.backup_provider = "doubao".to_string();
        assert!(cfg.resolve_backup_asr_provider().is_none());
        cfg.voice.backup_provider = "primary-doubao".to_string();
        assert!(cfg.resolve_backup_asr_provider().is_none());

        // Match by provider_type
        cfg.voice.backup_provider = "xiaomi-mimo-asr".to_string();
        let by_type = cfg.resolve_backup_asr_provider().unwrap();
        assert_eq!(by_type.name, "mimo-fallback");
        assert_eq!(by_type.provider_type, "xiaomi-mimo-asr");

        // Match by name
        cfg.voice.backup_provider = "mimo-fallback".to_string();
        let by_name = cfg.resolve_backup_asr_provider().unwrap();
        assert_eq!(by_name.name, "mimo-fallback");

        // Unknown backup -> None
        cfg.voice.backup_provider = "nonexistent".to_string();
        assert!(cfg.resolve_backup_asr_provider().is_none());

        // Doubao as backup fills DEFAULT_DOUBAO_RESOURCE_ID when blank
        cfg.asr_providers[0].default = false;
        cfg.asr_providers[1].default = true;
        cfg.voice.backup_provider = "doubao".to_string();
        let doubao_backup = cfg.resolve_backup_asr_provider().unwrap();
        assert_eq!(doubao_backup.provider_type, "doubao");
        assert_eq!(doubao_backup.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);
    }

    #[test]
    fn resolve_active_asr_provider_skips_blank_provider_type_on_fallback() {
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "broken-blank".to_string(),
            provider_type: "   ".to_string(),
            default: false,
            ..Default::default()
        });
        cfg.asr_providers.push(AsrProviderConfig {
            name: "valid-moss".to_string(),
            provider_type: "moss".to_string(),
            default: false,
            api_key: "sk-moss".to_string(),
            ..Default::default()
        });

        let active = cfg
            .resolve_active_asr_provider()
            .expect("should skip blank provider_type and pick valid-moss");
        assert_eq!(active.name, "valid-moss");
        assert_eq!(active.provider_type, "moss");

        // If every entry has blank provider_type, return None.
        let mut all_blank = Config::default();
        all_blank.asr_providers.push(AsrProviderConfig {
            name: "empty".to_string(),
            provider_type: "".to_string(),
            ..Default::default()
        });
        assert!(all_blank.resolve_active_asr_provider().is_none());
    }

    #[test]
    fn legacy_encrypted_endpoint_decrypts_on_load_and_migrate() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let key = load_or_create_key_at(&key_path).unwrap();

        let enc_endpoint = encrypt_string("https://legacy.example.com/v1/audio", &key).unwrap();
        let raw_toml = format!(
            r#"[[asr_providers]]
name = "legacy-whisper"
type = "openai-whisper"
default = true
endpoint = "{enc_endpoint}"
api_key = "plain-sk-123"
"#
        );
        std::fs::write(&cfg_path, &raw_toml).unwrap();

        // load_config decrypts legacy endpoint = "enc:..." into base_url.
        let raw = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(has_encrypted_secrets(&raw));
        assert!(raw.asr_providers[0].base_url.starts_with(ENC_PREFIX));

        let loaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(
            loaded.asr_providers[0].base_url,
            "https://legacy.example.com/v1/audio"
        );
        assert_eq!(loaded.asr_providers[0].api_key, "plain-sk-123");

        // migrate_plaintext_secrets decrypts legacy endpoint and encrypts api_key cleanly.
        assert!(migrate_plaintext_secrets(&cfg_path, &key_path).unwrap());
        let raw_after = load_config_raw(Some(&cfg_path)).unwrap();
        assert!(!has_plaintext_secrets(&raw_after));
        assert_eq!(
            raw_after.asr_providers[0].base_url,
            "https://legacy.example.com/v1/audio"
        );
        assert!(raw_after.asr_providers[0].api_key.starts_with(ENC_PREFIX));

        let reloaded = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert_eq!(
            reloaded.asr_providers[0].base_url,
            "https://legacy.example.com/v1/audio"
        );
        assert_eq!(reloaded.asr_providers[0].api_key, "plain-sk-123");
    }
}
