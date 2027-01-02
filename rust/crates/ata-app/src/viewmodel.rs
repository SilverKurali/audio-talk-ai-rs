use std::collections::HashSet;

use ata_asr::BuiltinAsrRegistry;
use ata_asr::deepgram::{DEEPGRAM_DEFAULT_MODEL, DEEPGRAM_DEFAULT_URL};
use ata_asr::doubao::DOUBAO_RESOURCE_PRESETS;
use ata_asr::mimo::{
    DASHSCOPE_QWEN_ASR_DEFAULT_MODEL, DASHSCOPE_QWEN_ASR_DEFAULT_URL, GEMINI_ASR_DEFAULT_MODEL,
    GEMINI_ASR_DEFAULT_URL, MIMO_DEFAULT_MODEL, MIMO_DEFAULT_URL, MIMO_TOKEN_PLAN_URL,
};
use ata_asr::openai_audio::{
    GROQ_DEFAULT_MODEL, GROQ_DEFAULT_URL, LOCAL_WHISPER_DEFAULT_MODEL, LOCAL_WHISPER_DEFAULT_URL,
    MISTRAL_VOXTRAL_DEFAULT_MODEL, MISTRAL_VOXTRAL_DEFAULT_URL, MOSS_DEFAULT_MODEL,
    MOSS_DEFAULT_URL, OPENAI_WHISPER_DEFAULT_MODEL, OPENAI_WHISPER_DEFAULT_URL,
    SILICONFLOW_DEFAULT_MODEL, SILICONFLOW_DEFAULT_URL,
};
use ata_asr::openai_realtime::{OPENAI_REALTIME_DEFAULT_MODEL, OPENAI_REALTIME_DEFAULT_URL};
use ata_core::{
    AsrProviderConfig, AsrRegistry, Combo, Config, DEFAULT_DOUBAO_RESOURCE_ID, HistoryEntry,
    KeyCode, MAX_RECENT_CONTEXT_TURNS, Modifier, ProviderCategory, ProviderMeta, TextReplacement,
    parse_hotkey, validate_voice_hotkey,
};
use ata_wayland::{DoctorReport, GnomeExtensionStatus, Severity};
use chrono::SecondsFormat;

pub const MAX_HOTWORDS: usize = 5000;

/// Canonical ordered list of all 16 built-in ASR provider types grouped by category.
pub const ASR_PROVIDER_ORDER: &[&str] = &[
    // Streaming
    "doubao",
    "xfyun-spark",
    "xfyun-iat",
    "openai-realtime",
    // ChinaCloud
    "moss",
    "xiaomi-mimo-asr",
    "xiaomi-mimo-asr-TokenPlan",
    "dashscope-qwen-asr",
    "siliconflow",
    // GlobalCloud
    "gemini-asr",
    "openai-whisper",
    "groq",
    "mistral-voxtral",
    "deepgram",
    // LocalAndCustom
    "local-whisper",
    "custom-command",
];

pub const DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS: u64 = 30_000;
pub const MIN_CUSTOM_COMMAND_TIMEOUT_MS: u64 = 3_000;
pub const MAX_CUSTOM_COMMAND_TIMEOUT_MS: u64 = 120_000;

/// Curated starter correction & snippet replacement rules for Vibe Coding dictation.
pub const VIBE_CODING_REPLACEMENTS: &[(&str, &str)] = &[
    ("AS2", "ASR"),
    ("GTP", "GPL"),
    ("箭头函数", "=>"),
    ("双冒号", "::"),
    ("反引号", "`"),
];

pub fn provider_category_label(category: ProviderCategory) -> &'static str {
    match category {
        ProviderCategory::Streaming => "实时流式",
        ProviderCategory::ChinaCloud => "国内云端",
        ProviderCategory::GlobalCloud => "国际云端",
        ProviderCategory::LocalAndCustom => "本地/扩展",
    }
}

pub fn provider_combo_label(meta: &ProviderMeta) -> String {
    format!(
        "[{}] {}",
        provider_category_label(meta.category),
        meta.display_name
    )
}

pub fn provider_default_url_and_model(provider_type: &str) -> (&'static str, &'static str) {
    match provider_type {
        "moss" => (MOSS_DEFAULT_URL, MOSS_DEFAULT_MODEL),
        "xiaomi-mimo-asr" => (MIMO_DEFAULT_URL, MIMO_DEFAULT_MODEL),
        "xiaomi-mimo-asr-TokenPlan" => (MIMO_TOKEN_PLAN_URL, MIMO_DEFAULT_MODEL),
        "dashscope-qwen-asr" => (
            DASHSCOPE_QWEN_ASR_DEFAULT_URL,
            DASHSCOPE_QWEN_ASR_DEFAULT_MODEL,
        ),
        "siliconflow" => (SILICONFLOW_DEFAULT_URL, SILICONFLOW_DEFAULT_MODEL),
        "gemini-asr" => (GEMINI_ASR_DEFAULT_URL, GEMINI_ASR_DEFAULT_MODEL),
        "openai-whisper" => (OPENAI_WHISPER_DEFAULT_URL, OPENAI_WHISPER_DEFAULT_MODEL),
        "groq" => (GROQ_DEFAULT_URL, GROQ_DEFAULT_MODEL),
        "mistral-voxtral" => (MISTRAL_VOXTRAL_DEFAULT_URL, MISTRAL_VOXTRAL_DEFAULT_MODEL),
        "deepgram" => (DEEPGRAM_DEFAULT_URL, DEEPGRAM_DEFAULT_MODEL),
        "openai-realtime" => (OPENAI_REALTIME_DEFAULT_URL, OPENAI_REALTIME_DEFAULT_MODEL),
        "local-whisper" => (LOCAL_WHISPER_DEFAULT_URL, LOCAL_WHISPER_DEFAULT_MODEL),
        _ => ("", ""),
    }
}

pub fn provider_default_strip_diarization(provider_type: &str) -> bool {
    provider_type == "moss"
}

pub fn backup_combo_index(cfg: &Config, backup_provider: &str) -> u32 {
    let trimmed = backup_provider.trim();
    if trimmed.is_empty() {
        return 0;
    }
    if let Some(i) = ASR_PROVIDER_ORDER.iter().position(|&p| p == trimmed) {
        return (i + 1) as u32;
    }
    if let Some(resolved) = cfg
        .resolve_asr_providers()
        .into_iter()
        .find(|p| p.name == trimmed && !p.provider_type.trim().is_empty())
        && let Some(i) = ASR_PROVIDER_ORDER
            .iter()
            .position(|&p| p == resolved.provider_type.trim())
    {
        return (i + 1) as u32;
    }
    0
}

pub fn backup_type_from_index(idx: u32) -> String {
    if idx == 0 {
        return String::new();
    }
    ASR_PROVIDER_ORDER
        .get((idx - 1) as usize)
        .copied()
        .unwrap_or_default()
        .to_string()
}

pub fn resolve_backup_provider_for_save(
    selected_idx: u32,
    original_backup: &str,
    user_changed: bool,
) -> String {
    let orig = original_backup.trim();
    if !orig.is_empty() && !user_changed {
        return orig.to_string();
    }
    backup_type_from_index(selected_idx)
}

pub fn active_engine_display_subtitle(cfg: &Config) -> String {
    let Some(active) = cfg.resolve_active_asr_provider() else {
        return "尚未配置，点击前往设置语音引擎".to_string();
    };
    let metas = BuiltinAsrRegistry::new().all_meta();
    let display = |ptype: &str| {
        metas
            .get(ptype)
            .map(|m| m.display_name.as_str())
            .unwrap_or(ptype)
            .to_string()
    };
    let primary = display(&active.provider_type);
    if let Some(backup) = cfg.resolve_backup_asr_provider() {
        format!("{primary} · 备用：{}", display(&backup.provider_type))
    } else {
        primary
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrEngineForm {
    pub name: String,
    pub provider_type: String,
    pub backup_provider: String,
    // Doubao
    pub app_key: String,
    pub access_key: String,
    pub resource_id: String,
    // Shared auth / connection
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    // iFlytek
    pub app_id: String,
    pub api_secret: String,
    pub dwa: String,
    pub domain: String,
    pub accent: String,
    // OpenAI / MOSS / local-whisper tuning
    pub strip_diarization_tags: bool,
    pub auth_header: String,
    pub auth_prefix: Option<String>,
    pub allow_empty_key: bool,
    // Custom command plugin
    pub command: String,
    pub mode: String,
    pub timeout_ms: u64,
    pub extra_env: String,
}

impl AsrEngineForm {
    pub fn from_config(cfg: &Config, provider_type: &str) -> Self {
        let ptype = provider_type.trim();
        let providers = cfg.resolve_asr_providers();
        let existing = providers
            .iter()
            .find(|p| p.provider_type == ptype && p.default)
            .or_else(|| providers.iter().find(|p| p.provider_type == ptype));
        let (default_url, default_model) = provider_default_url_and_model(ptype);
        let default_strip = provider_default_strip_diarization(ptype);

        let backup_provider = cfg.voice.backup_provider.trim().to_string();

        let Some(p) = existing else {
            return Self {
                name: ptype.to_string(),
                provider_type: ptype.to_string(),
                backup_provider,
                app_key: String::new(),
                access_key: String::new(),
                resource_id: if ptype == "doubao" {
                    DEFAULT_DOUBAO_RESOURCE_ID.to_string()
                } else {
                    String::new()
                },
                api_key: String::new(),
                model: default_model.to_string(),
                base_url: default_url.to_string(),
                app_id: String::new(),
                api_secret: String::new(),
                dwa: String::new(),
                domain: if ptype == "xfyun-iat" {
                    "iat".to_string()
                } else {
                    String::new()
                },
                accent: if ptype == "xfyun-iat" {
                    "mandarin".to_string()
                } else {
                    String::new()
                },
                strip_diarization_tags: default_strip,
                auth_header: String::new(),
                auth_prefix: None,
                allow_empty_key: false,
                command: String::new(),
                mode: if ptype == "custom-command" {
                    "wav_file".to_string()
                } else {
                    String::new()
                },
                timeout_ms: DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS,
                extra_env: String::new(),
            };
        };

        let model = if p.model.trim().is_empty() && !default_model.is_empty() {
            default_model.to_string()
        } else {
            p.model.clone()
        };
        let base_url = if p.base_url.trim().is_empty() && !default_url.is_empty() {
            default_url.to_string()
        } else {
            p.base_url.clone()
        };
        let resource_id = if ptype == "doubao" && p.resource_id.trim().is_empty() {
            DEFAULT_DOUBAO_RESOURCE_ID.to_string()
        } else {
            p.resource_id.clone()
        };
        let domain = if ptype == "xfyun-iat" && p.domain.trim().is_empty() {
            "iat".to_string()
        } else {
            p.domain.clone()
        };
        let accent = if ptype == "xfyun-iat" && p.accent.trim().is_empty() {
            "mandarin".to_string()
        } else {
            p.accent.clone()
        };
        let mode = if ptype == "custom-command" && p.mode.trim().is_empty() {
            "wav_file".to_string()
        } else {
            p.mode.clone()
        };
        let timeout_ms = if p.timeout_ms == 0 {
            DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS
        } else {
            p.timeout_ms
                .clamp(MIN_CUSTOM_COMMAND_TIMEOUT_MS, MAX_CUSTOM_COMMAND_TIMEOUT_MS)
        };

        Self {
            name: if p.name.trim().is_empty() {
                ptype.to_string()
            } else {
                p.name.clone()
            },
            provider_type: ptype.to_string(),
            backup_provider,
            app_key: p.app_key.clone(),
            access_key: p.access_key.clone(),
            resource_id,
            api_key: p.api_key.clone(),
            model,
            base_url,
            app_id: p.app_id.clone(),
            api_secret: p.api_secret.clone(),
            dwa: p.dwa.clone(),
            domain,
            accent,
            strip_diarization_tags: p.strip_diarization_tags.unwrap_or(default_strip),
            auth_header: p.auth_header.clone(),
            auth_prefix: p.auth_prefix.clone(),
            allow_empty_key: p.allow_empty_key,
            command: p.command.clone(),
            mode,
            timeout_ms,
            extra_env: p.extra_env.clone(),
        }
    }

    pub fn to_provider_config(&self) -> AsrProviderConfig {
        let ptype = self.provider_type.trim();
        let name = if self.name.trim().is_empty() {
            ptype.to_string()
        } else {
            self.name.trim().to_string()
        };

        let mut cfg = AsrProviderConfig {
            name,
            provider_type: ptype.to_string(),
            default: true,
            ..Default::default()
        };

        match ptype {
            "doubao" => {
                cfg.app_key = self.app_key.trim().to_string();
                cfg.access_key = self.access_key.trim().to_string();
                cfg.api_key = self.api_key.trim().to_string();
                cfg.resource_id = if self.resource_id.trim().is_empty() {
                    DEFAULT_DOUBAO_RESOURCE_ID.to_string()
                } else {
                    self.resource_id.trim().to_string()
                };
            }
            "xfyun-spark" | "xfyun-iat" => {
                cfg.app_id = self.app_id.trim().to_string();
                cfg.api_key = self.api_key.trim().to_string();
                cfg.api_secret = self.api_secret.trim().to_string();
                cfg.dwa = self.dwa.trim().to_string();
                cfg.base_url = self.base_url.trim().to_string();
                if ptype == "xfyun-iat" {
                    cfg.domain = if self.domain.trim().is_empty() {
                        "iat".to_string()
                    } else {
                        self.domain.trim().to_string()
                    };
                    cfg.accent = if self.accent.trim().is_empty() {
                        "mandarin".to_string()
                    } else {
                        self.accent.trim().to_string()
                    };
                }
            }
            "custom-command" => {
                cfg.command = self.command.trim().to_string();
                cfg.mode = match self.mode.trim() {
                    "pcm_stream" => "pcm_stream".to_string(),
                    _ => "wav_file".to_string(),
                };
                cfg.api_key = self.api_key.trim().to_string();
                cfg.timeout_ms = self
                    .timeout_ms
                    .clamp(MIN_CUSTOM_COMMAND_TIMEOUT_MS, MAX_CUSTOM_COMMAND_TIMEOUT_MS);
                cfg.extra_env = self.extra_env.trim().to_string();
            }
            _ => {
                cfg.api_key = self.api_key.trim().to_string();
                cfg.model = self.model.trim().to_string();
                cfg.base_url = self.base_url.trim().to_string();
                if matches!(ptype, "moss" | "openai-whisper" | "local-whisper") {
                    cfg.strip_diarization_tags = Some(self.strip_diarization_tags);
                }
                if matches!(ptype, "openai-whisper" | "local-whisper") {
                    cfg.allow_empty_key = self.allow_empty_key;
                    cfg.auth_header = self.auth_header.trim().to_string();
                    // Preserve tri-state `Option<String>` verbatim (including `Some("")` and trailing space).
                    cfg.auth_prefix = self.auth_prefix.clone();
                }
            }
        }

        cfg
    }
}

pub fn apply_asr_provider_patch(cfg: &Config, form: &AsrEngineForm) -> Result<Config, String> {
    let ptype = form.provider_type.trim();
    if ptype.is_empty() || !ASR_PROVIDER_ORDER.contains(&ptype) {
        return Err(format!("不支持的语音引擎类型：{ptype}"));
    }

    let mut next = cfg.clone();
    let mut entry = form.to_provider_config();

    if let Some(prev) = next
        .asr_providers
        .iter()
        .find(|p| p.provider_type == ptype && p.default)
        .or_else(|| next.asr_providers.iter().find(|p| p.provider_type == ptype))
    {
        entry.pd = prev.pd.clone();
        entry.lang = prev.lang.clone();
        entry.extra = prev.extra.clone();
        if !matches!(ptype, "moss" | "openai-whisper" | "local-whisper") {
            entry.strip_diarization_tags = prev.strip_diarization_tags;
        }
        if !matches!(ptype, "openai-whisper" | "local-whisper") {
            entry.allow_empty_key = prev.allow_empty_key;
            entry.auth_header = prev.auth_header.clone();
            entry.auth_prefix = prev.auth_prefix.clone();
        }
        if ptype != "custom-command" {
            entry.timeout_ms = prev.timeout_ms;
        }
    }

    if next.asr_providers.is_empty()
        && ptype != "doubao"
        && let Some(mut legacy_doubao) = next.resolve_doubao_provider()
    {
        legacy_doubao.default = false;
        next.asr_providers.push(legacy_doubao);
        next.voice.app_key.clear();
        next.voice.access_key.clear();
        next.voice.resource_id.clear();
    }

    next.upsert_asr_provider(entry, true);
    if ptype == "doubao" {
        next.voice.app_key.clear();
        next.voice.access_key.clear();
        next.voice.resource_id.clear();
    }

    let backup = form.backup_provider.trim();
    next.voice.backup_provider = if backup.is_empty() || backup == ptype {
        String::new()
    } else {
        backup.to_string()
    };

    Ok(next)
}

/// Parses multi-line replacement rules (`from => to` or `from -> to`), ignoring blank lines
/// and `#` comments, deduplicating by `from` while preserving first occurrence order.
pub fn parse_replacements_text(raw: &str) -> Vec<TextReplacement> {
    parse_replacements_text_with_stats(raw).0
}

/// Parses multi-line replacement rules and also returns the count of non-empty, non-comment
/// lines dropped because they lacked `=>`/`->` or had an empty left-hand side.
pub fn parse_replacements_text_with_stats(raw: &str) -> (Vec<TextReplacement>, usize) {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut skipped_invalid = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = trimmed
            .split_once("=>")
            .or_else(|| trimmed.split_once("->"))
        else {
            skipped_invalid += 1;
            continue;
        };
        let from = lhs.trim();
        if from.is_empty() {
            skipped_invalid += 1;
            continue;
        }
        if seen.insert(from.to_string()) {
            out.push(TextReplacement {
                from: from.to_string(),
                to: rhs.trim().to_string(),
            });
        }
    }
    (out, skipped_invalid)
}

pub fn format_replacements_text(items: &[TextReplacement]) -> String {
    items
        .iter()
        .map(|r| format!("{} => {}", r.from, r.to))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Merges additional `(from, to)` pairs into an existing replacement text without overriding
/// or duplicating existing `from` keys. Returns `(normalized_text, newly_added_count)`.
pub fn merge_replacements_text(existing: &str, additions: &[(&str, &str)]) -> (String, usize) {
    let mut items = parse_replacements_text(existing);
    let mut seen: HashSet<String> = items.iter().map(|r| r.from.clone()).collect();
    let mut added = 0usize;
    for &(from_raw, to_raw) in additions {
        let from = from_raw.trim();
        if from.is_empty() {
            continue;
        }
        if seen.insert(from.to_string()) {
            items.push(TextReplacement {
                from: from.to_string(),
                to: to_raw.trim().to_string(),
            });
            added += 1;
        }
    }
    (format_replacements_text(&items), added)
}

pub fn apply_replacements_patch(cfg: &Config, items: Vec<TextReplacement>) -> Config {
    let mut next = cfg.clone();
    next.voice.replacements = items;
    next
}

/// Curated Vibe Coding hotword pack (AI coding agents, languages, Linux/Fedora/GNOME/Wayland,
/// Git/DevOps & web stack terms) for one-click import into Doubao 2.0 `corpus.context`.
pub const VIBE_CODING_HOTWORDS: &[&str] = &[
    // AI & Vibe Coding workflow
    "Vibe Coding",
    "Antigravity",
    "Claude",
    "Claude Code",
    "Gemini",
    "Codex",
    "Cursor",
    "Windsurf",
    "Copilot",
    "MCP",
    "Agent",
    "Subagent",
    "Prompt",
    "Token",
    "Context",
    "RAG",
    "Embedding",
    "Streaming",
    "ASR",
    "LLM",
    // Languages, build tools & core libraries
    "Rust",
    "Cargo",
    "Clippy",
    "Rustfmt",
    "Tokio",
    "Serde",
    "rustls",
    "TypeScript",
    "JavaScript",
    "Python",
    "Pytest",
    "Node.js",
    "pnpm",
    "Bun",
    "Go",
    "SQL",
    "GraphQL",
    "JSON",
    "TOML",
    "YAML",
    "Markdown",
    "Regex",
    // Fedora / GNOME / Wayland stack
    "Koe",
    "Fedora",
    "GNOME",
    "Wayland",
    "GTK4",
    "Libadwaita",
    "PipeWire",
    "WirePlumber",
    "D-Bus",
    "systemd",
    "RPM",
    "DNF",
    "evdev",
    "uinput",
    "Flatpak",
    "XKB",
    // Git, cloud, web & engineering terms
    "Git",
    "GitHub",
    "GitHub Actions",
    "PR",
    "Commit",
    "Rebase",
    "Merge",
    "Worktree",
    "Branch",
    "Docker",
    "Container",
    "Kubernetes",
    "Nginx",
    "Cloudflare",
    "Workers",
    "WebSocket",
    "TLS",
    "OAuth",
    "API",
    "REST",
    "gRPC",
    "CI/CD",
    "TDD",
    "Refactor",
    "Frontend",
    "Backend",
    "Fullstack",
    "Tailwind",
    "React",
    "Next.js",
    "Vite",
    "PostgreSQL",
    "Redis",
    "SQLite",
];

/// Parses a multi-line or comma/semicolon-separated hotword list (ignoring `#` comment lines),
/// deduplicating case-insensitively while preserving original casing, capped at `MAX_HOTWORDS`.
pub fn parse_hotwords_text(raw: &str) -> Vec<String> {
    let mut seen_lower = HashSet::new();
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }
        for piece in trimmed_line.split([',', '，', ';', '；']) {
            let word = piece.trim();
            if word.is_empty() {
                continue;
            }
            if seen_lower.insert(word.to_lowercase()) {
                out.push(word.to_string());
                if out.len() >= MAX_HOTWORDS {
                    return out;
                }
            }
        }
    }
    out
}

pub fn format_hotwords_multiline(words: &[String]) -> String {
    words.join("\n")
}

/// Merges additional hotwords into an existing hotword text without duplicating existing terms.
/// Returns `(normalized_multiline_text, newly_added_count)`.
pub fn merge_hotwords_text(existing: &str, additions: &[&str]) -> (String, usize) {
    let mut words = parse_hotwords_text(existing);
    let mut seen_lower: HashSet<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let mut added = 0usize;

    for raw in additions {
        if words.len() >= MAX_HOTWORDS {
            break;
        }
        for item in parse_hotwords_text(raw) {
            if words.len() >= MAX_HOTWORDS {
                break;
            }
            if seen_lower.insert(item.to_lowercase()) {
                words.push(item);
                added += 1;
            }
        }
    }

    (format_hotwords_multiline(&words), added)
}

/// Returns the preset dropdown index matching `resource_id`, or `DOUBAO_RESOURCE_PRESETS.len()`
/// ("自定义 Resource ID") when the value does not match any built-in preset.
pub fn doubao_resource_preset_index(resource_id: &str) -> u32 {
    let trimmed = resource_id.trim();
    let effective = if trimmed.is_empty() {
        DEFAULT_DOUBAO_RESOURCE_ID
    } else {
        trimmed
    };
    DOUBAO_RESOURCE_PRESETS
        .iter()
        .position(|(id, _)| *id == effective)
        .unwrap_or(DOUBAO_RESOURCE_PRESETS.len()) as u32
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceDoubaoForm {
    pub enabled: bool,
    pub auto_submit: bool,
    pub push_to_talk: String,
    pub mode: String,
    pub device: String,
    pub gain: i32,
    pub stop_delay_ms: i32,
    pub hotwords_text: String,
    pub enable_ddc: bool,
    pub tidy_text: bool,
    pub context_prompt: String,
    pub recent_context_turns: i32,
    pub capsule_enabled: bool,
    pub capsule_position: String,
    pub autostart: bool,
    pub notify_on_error: bool,
    pub app_key: String,
    pub access_key: String,
    pub api_key: String,
    pub resource_id: String,
}

impl VoiceDoubaoForm {
    pub fn from_config(cfg: &Config) -> Self {
        let doubao = cfg.resolve_doubao_provider();
        let (app_key, access_key, api_key, resource_id) = match doubao {
            Some(p) => (
                p.app_key,
                p.access_key,
                p.api_key,
                if p.resource_id.trim().is_empty() {
                    DEFAULT_DOUBAO_RESOURCE_ID.to_string()
                } else {
                    p.resource_id
                },
            ),
            None => (
                String::new(),
                String::new(),
                String::new(),
                DEFAULT_DOUBAO_RESOURCE_ID.to_string(),
            ),
        };

        Self {
            enabled: cfg.voice.enabled,
            auto_submit: cfg.voice.auto_submit,
            push_to_talk: cfg.voice.push_to_talk.clone(),
            mode: if cfg.voice.mode == "hold" {
                "hold".to_string()
            } else {
                "toggle".to_string()
            },
            device: cfg.voice.device.clone(),
            gain: cfg.voice.gain.clamp(0, 10),
            stop_delay_ms: cfg.voice.stop_delay_ms.clamp(0, 5000),
            hotwords_text: format_hotwords_multiline(&cfg.voice.hotwords),
            enable_ddc: cfg.voice.enable_ddc,
            tidy_text: cfg.voice.tidy_text,
            context_prompt: cfg.voice.context_prompt.clone(),
            recent_context_turns: cfg
                .voice
                .recent_context_turns
                .clamp(0, MAX_RECENT_CONTEXT_TURNS),
            capsule_enabled: cfg.app.capsule_enabled,
            capsule_position: if cfg.app.capsule_position == "top-center" {
                "top-center".to_string()
            } else {
                "bottom-center".to_string()
            },
            autostart: cfg.app.autostart,
            notify_on_error: cfg.app.notify_on_error,
            app_key,
            access_key,
            api_key,
            resource_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorSummary {
    pub healthy: bool,
    pub passed: usize,
    pub warnings: usize,
    pub failures: usize,
    pub headline: String,
}

/// UTF-8 char-safe tail truncation with leading `"…"` for the live GNOME OSD capsule.
pub fn truncate_capsule_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let clean = text
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= max_chars {
        return clean;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let keep = max_chars - 1;
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{tail}")
}

pub fn filter_history(entries: &[HistoryEntry], query: &str) -> Vec<HistoryEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|entry| entry.text.to_lowercase().contains(&q))
        .cloned()
        .collect()
}

pub fn format_history_export_txt(entries: &[HistoryEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let ts = entry.created_at.to_rfc3339_opts(SecondsFormat::Secs, true);
        out.push_str(&format!(
            "[{ts}] ({}, {:.1}s) {}\n",
            entry.provider, entry.duration_sec, entry.text
        ));
    }
    out
}

pub fn format_history_export_json(entries: &[HistoryEntry]) -> String {
    serde_json::to_string_pretty(entries).unwrap_or_else(|_| "[]".to_string())
}

fn map_gdk_modifier_keyval(name: &str) -> Option<Modifier> {
    match name {
        "Control_L" | "Control_R" => Some(Modifier::CTRL),
        // On Linux XKB (pc105), Shift + Alt_L produces Meta_L / Meta_R (level 2 of Alt).
        "Alt_L" | "Alt_R" | "Meta_L" | "Meta_R" | "ISO_Level3_Shift" => Some(Modifier::ALT),
        "Shift_L" | "Shift_R" => Some(Modifier::SHIFT),
        "Super_L" | "Super_R" | "Hyper_L" | "Hyper_R" => Some(Modifier::SUPER),
        _ => None,
    }
}

fn map_gdk_keyval_to_keycode(name: &str) -> Option<KeyCode> {
    if name.len() == 1 {
        let ch = name.chars().next()?;
        return match ch.to_ascii_lowercase() {
            'a' => Some(KeyCode::A),
            'b' => Some(KeyCode::B),
            'c' => Some(KeyCode::C),
            'd' => Some(KeyCode::D),
            'e' => Some(KeyCode::E),
            'f' => Some(KeyCode::F),
            'g' => Some(KeyCode::G),
            'h' => Some(KeyCode::H),
            'i' => Some(KeyCode::I),
            'j' => Some(KeyCode::J),
            'k' => Some(KeyCode::K),
            'l' => Some(KeyCode::L),
            'm' => Some(KeyCode::M),
            'n' => Some(KeyCode::N),
            'o' => Some(KeyCode::O),
            'p' => Some(KeyCode::P),
            'q' => Some(KeyCode::Q),
            'r' => Some(KeyCode::R),
            's' => Some(KeyCode::S),
            't' => Some(KeyCode::T),
            'u' => Some(KeyCode::U),
            'v' => Some(KeyCode::V),
            'w' => Some(KeyCode::W),
            'x' => Some(KeyCode::X),
            'y' => Some(KeyCode::Y),
            'z' => Some(KeyCode::Z),
            '0' => Some(KeyCode::Digit0),
            '1' => Some(KeyCode::Digit1),
            '2' => Some(KeyCode::Digit2),
            '3' => Some(KeyCode::Digit3),
            '4' => Some(KeyCode::Digit4),
            '5' => Some(KeyCode::Digit5),
            '6' => Some(KeyCode::Digit6),
            '7' => Some(KeyCode::Digit7),
            '8' => Some(KeyCode::Digit8),
            '9' => Some(KeyCode::Digit9),
            _ => None,
        };
    }

    match name {
        "F1" | "f1" => Some(KeyCode::F1),
        "F2" | "f2" => Some(KeyCode::F2),
        "F3" | "f3" => Some(KeyCode::F3),
        "F4" | "f4" => Some(KeyCode::F4),
        "F5" | "f5" => Some(KeyCode::F5),
        "F6" | "f6" => Some(KeyCode::F6),
        "F7" | "f7" => Some(KeyCode::F7),
        "F8" | "f8" => Some(KeyCode::F8),
        "F9" | "f9" => Some(KeyCode::F9),
        "F10" | "f10" => Some(KeyCode::F10),
        "F11" | "f11" => Some(KeyCode::F11),
        "F12" | "f12" => Some(KeyCode::F12),
        "F13" | "f13" => Some(KeyCode::F13),
        "F14" | "f14" => Some(KeyCode::F14),
        "F15" | "f15" => Some(KeyCode::F15),
        "F16" | "f16" => Some(KeyCode::F16),
        "F17" | "f17" => Some(KeyCode::F17),
        "F18" | "f18" => Some(KeyCode::F18),
        "F19" | "f19" => Some(KeyCode::F19),
        "F20" | "f20" => Some(KeyCode::F20),
        "F21" | "f21" => Some(KeyCode::F21),
        "F22" | "f22" => Some(KeyCode::F22),
        "F23" | "f23" => Some(KeyCode::F23),
        "F24" | "f24" => Some(KeyCode::F24),
        "KP_0" => Some(KeyCode::Num0),
        "KP_1" => Some(KeyCode::Num1),
        "KP_2" => Some(KeyCode::Num2),
        "KP_3" => Some(KeyCode::Num3),
        "KP_4" => Some(KeyCode::Num4),
        "KP_5" => Some(KeyCode::Num5),
        "KP_6" => Some(KeyCode::Num6),
        "KP_7" => Some(KeyCode::Num7),
        "KP_8" => Some(KeyCode::Num8),
        "KP_9" => Some(KeyCode::Num9),
        "KP_Multiply" => Some(KeyCode::NumMultiply),
        "KP_Add" => Some(KeyCode::NumAdd),
        "KP_Subtract" => Some(KeyCode::NumSubtract),
        "KP_Divide" => Some(KeyCode::NumDivide),
        "KP_Decimal" => Some(KeyCode::NumDecimal),
        "KP_Enter" => Some(KeyCode::NumEnter),
        "Num_Lock" => Some(KeyCode::NumLock),
        "space" | "Space" => Some(KeyCode::Space),
        "grave" | "asciitilde" => Some(KeyCode::Backtick),
        "minus" | "underscore" => Some(KeyCode::Minus),
        "equal" | "plus" => Some(KeyCode::Equal),
        "bracketleft" | "braceleft" => Some(KeyCode::LeftBracket),
        "bracketright" | "braceright" => Some(KeyCode::RightBracket),
        "backslash" | "bar" => Some(KeyCode::Backslash),
        "semicolon" | "colon" => Some(KeyCode::Semicolon),
        "apostrophe" | "quotedbl" => Some(KeyCode::Quote),
        "comma" | "less" => Some(KeyCode::Comma),
        "period" | "greater" => Some(KeyCode::Period),
        "slash" | "question" => Some(KeyCode::Slash),
        "Tab" | "ISO_Left_Tab" => Some(KeyCode::Tab),
        "Return" | "Enter" => Some(KeyCode::Enter),
        "Escape" => Some(KeyCode::Escape),
        "BackSpace" => Some(KeyCode::Backspace),
        "Caps_Lock" => Some(KeyCode::CapsLock),
        "Print" | "Sys_Req" => Some(KeyCode::PrintScreen),
        "Scroll_Lock" => Some(KeyCode::ScrollLock),
        "Pause" | "Break" => Some(KeyCode::Pause),
        "Insert" => Some(KeyCode::Insert),
        "Delete" => Some(KeyCode::Delete),
        "Home" => Some(KeyCode::Home),
        "End" => Some(KeyCode::End),
        "Page_Up" | "Prior" => Some(KeyCode::PageUp),
        "Page_Down" | "Next" => Some(KeyCode::PageDown),
        "Up" => Some(KeyCode::ArrowUp),
        "Down" => Some(KeyCode::ArrowDown),
        "Left" => Some(KeyCode::ArrowLeft),
        "Right" => Some(KeyCode::ArrowRight),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GdkCaptureOutcome {
    /// Complete, validated global voice hotkey ready to apply (e.g. `F9`, `Alt+F8`, `Alt+Super`).
    Captured(Combo),
    /// User pressed a single modifier (e.g. `Alt`); waiting for a second modifier or non-text key.
    PendingModifier(Modifier),
}

pub fn capture_gdk_hotkey(
    keyval_name: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    super_mod: bool,
) -> Result<GdkCaptureOutcome, String> {
    let trimmed = keyval_name.trim();
    if trimmed.is_empty() {
        return Err("按键名称为空".to_string());
    }

    let mut mods = Modifier::NONE;
    if ctrl {
        mods |= Modifier::CTRL;
    }
    if alt {
        mods |= Modifier::ALT;
    }
    if shift {
        mods |= Modifier::SHIFT;
    }
    if super_mod {
        mods |= Modifier::SUPER;
    }

    let combo = if let Some(mod_key) = map_gdk_modifier_keyval(trimmed) {
        mods |= mod_key;
        if mods.bits().count_ones() < 2 {
            return Ok(GdkCaptureOutcome::PendingModifier(mods));
        }
        Combo { mods, key: None }
    } else if let Some(kc) = map_gdk_keyval_to_keycode(trimmed) {
        Combo {
            mods,
            key: Some(kc),
        }
    } else {
        return Err(format!("不支持的按键：{trimmed}"));
    };

    validate_voice_hotkey(combo).map_err(|e| e.to_string())?;
    Ok(GdkCaptureOutcome::Captured(combo))
}

pub fn gdk_key_to_combo(
    keyval_name: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    super_mod: bool,
) -> Result<Combo, String> {
    match capture_gdk_hotkey(keyval_name, ctrl, alt, shift, super_mod)? {
        GdkCaptureOutcome::Captured(combo) => Ok(combo),
        GdkCaptureOutcome::PendingModifier(m) => Err(format!(
            "单独的修饰键 {m} 不能作为全局热键，请再按一个修饰键（如 Super）或功能键"
        )),
    }
}

pub fn apply_voice_and_doubao_form(cfg: &Config, form: VoiceDoubaoForm) -> Result<Config, String> {
    let combo = parse_hotkey(&form.push_to_talk).map_err(|e| e.to_string())?;
    validate_voice_hotkey(combo).map_err(|e| e.to_string())?;

    let mode = match form.mode.trim() {
        "toggle" => "toggle".to_string(),
        "hold" => "hold".to_string(),
        other => return Err(format!("不支持的录音模式：{other}")),
    };

    let capsule_position = match form.capsule_position.trim() {
        "top-center" => "top-center".to_string(),
        "bottom-center" | "" => "bottom-center".to_string(),
        other => return Err(format!("不支持的胶囊位置：{other}")),
    };

    let mut next = cfg.clone();
    next.voice.enabled = form.enabled;
    next.voice.auto_submit = form.auto_submit;
    next.voice.push_to_talk = combo.to_string();
    next.voice.mode = mode;
    next.voice.device = form.device.trim().to_string();
    next.voice.gain = form.gain.clamp(0, 10);
    next.voice.stop_delay_ms = form.stop_delay_ms.clamp(0, 5000);
    next.voice.hotwords = parse_hotwords_text(&form.hotwords_text);
    next.voice.enable_ddc = form.enable_ddc;
    next.voice.tidy_text = form.tidy_text;
    next.voice.context_prompt = form.context_prompt.trim().to_string();
    next.voice.recent_context_turns = form.recent_context_turns.clamp(0, MAX_RECENT_CONTEXT_TURNS);

    next.app.capsule_enabled = form.capsule_enabled;
    next.app.capsule_position = capsule_position;
    next.app.autostart = form.autostart;
    next.app.notify_on_error = form.notify_on_error;

    next.set_doubao_auth(
        form.app_key.trim().to_string(),
        form.access_key.trim().to_string(),
        form.api_key.trim().to_string(),
        form.resource_id.trim().to_string(),
    );

    Ok(next)
}

pub fn apply_voice_control_patch(
    cfg: &Config,
    enabled: bool,
    auto_submit: bool,
    push_to_talk: &str,
    mode: &str,
) -> Result<Config, String> {
    let combo = parse_hotkey(push_to_talk).map_err(|e| e.to_string())?;
    validate_voice_hotkey(combo).map_err(|e| e.to_string())?;
    let canonical_mode = match mode.trim() {
        "toggle" => "toggle".to_string(),
        "hold" => "hold".to_string(),
        other => return Err(format!("不支持的录音模式：{other}")),
    };
    let mut next = cfg.clone();
    next.voice.enabled = enabled;
    next.voice.auto_submit = auto_submit;
    next.voice.push_to_talk = combo.to_string();
    next.voice.mode = canonical_mode;
    Ok(next)
}

pub fn apply_audio_patch(cfg: &Config, device: &str, gain: i32, stop_delay_ms: i32) -> Config {
    let mut next = cfg.clone();
    next.voice.device = device.trim().to_string();
    next.voice.gain = gain.clamp(0, 10);
    next.voice.stop_delay_ms = stop_delay_ms.clamp(0, 5000);
    next
}

pub fn apply_accuracy_patch(
    cfg: &Config,
    enable_ddc: bool,
    tidy_text: bool,
    recent_context_turns: i32,
) -> Config {
    let mut next = cfg.clone();
    next.voice.enable_ddc = enable_ddc;
    next.voice.tidy_text = tidy_text;
    next.voice.recent_context_turns = recent_context_turns.clamp(0, MAX_RECENT_CONTEXT_TURNS);
    next
}

pub fn apply_context_prompt_patch(cfg: &Config, context_prompt: &str) -> Config {
    let mut next = cfg.clone();
    next.voice.context_prompt = context_prompt.trim().to_string();
    next
}

pub fn apply_hotwords_patch(cfg: &Config, hotwords_text: &str) -> Config {
    let mut next = cfg.clone();
    next.voice.hotwords = parse_hotwords_text(hotwords_text);
    next
}

pub fn apply_doubao_patch(
    cfg: &Config,
    app_key: &str,
    access_key: &str,
    api_key: &str,
    resource_id: &str,
) -> Config {
    let mut next = cfg.clone();
    next.set_doubao_auth(
        app_key.trim().to_string(),
        access_key.trim().to_string(),
        api_key.trim().to_string(),
        resource_id.trim().to_string(),
    );
    next
}

pub fn apply_system_appearance_patch(
    cfg: &Config,
    capsule_enabled: bool,
    capsule_position: &str,
    autostart: bool,
    notify_on_error: bool,
) -> Result<Config, String> {
    let canonical_pos = match capsule_position.trim() {
        "top-center" => "top-center".to_string(),
        "bottom-center" | "" => "bottom-center".to_string(),
        other => return Err(format!("不支持的胶囊位置：{other}")),
    };
    let mut next = cfg.clone();
    next.app.capsule_enabled = capsule_enabled;
    next.app.capsule_position = canonical_pos;
    next.app.autostart = autostart;
    next.app.notify_on_error = notify_on_error;
    Ok(next)
}

pub fn apply_about_update_patch(cfg: &Config, auto_check_updates: bool) -> Config {
    let mut next = cfg.clone();
    next.app.auto_check_updates = auto_check_updates;
    next
}

pub fn summarize_doctor_report(report: &DoctorReport) -> DoctorSummary {
    let mut passed = 0usize;
    let mut warnings = 0usize;
    let mut failures = 0usize;
    for check in &report.checks {
        if check.ok {
            passed += 1;
        } else if check.severity == Severity::Required {
            failures += 1;
        } else {
            warnings += 1;
        }
    }
    let healthy = failures == 0;
    let headline = if !healthy {
        format!("发现 {failures} 项必需问题，语音引擎已暂停")
    } else if warnings > 0 {
        format!("环境就绪（{warnings} 项可选建议）")
    } else {
        "环境检查全部通过".to_string()
    };
    DoctorSummary {
        healthy,
        passed,
        warnings,
        failures,
        headline,
    }
}

pub fn can_offer_enable_extension(status: GnomeExtensionStatus) -> bool {
    matches!(status, GnomeExtensionStatus::InstalledDisabled)
}

#[cfg(test)]
mod tests {
    use ata_core::{AsrProviderConfig, KeyCode, Modifier};
    use ata_wayland::Check;
    use chrono::{TimeZone, Utc};

    use super::*;

    #[test]
    fn truncate_capsule_text_handles_multibyte_cjk_without_panic() {
        let fifty_cjk: String = (0..50).map(|i| if i % 2 == 0 { '你' } else { '好' }).collect();
        assert_eq!(fifty_cjk.chars().count(), 50);

        let truncated = truncate_capsule_text(&fifty_cjk, 20);
        assert!(truncated.starts_with('…'));
        assert_eq!(truncated.chars().count(), 20);
        assert!(truncated.ends_with("你好你好"));

        assert_eq!(truncate_capsule_text("短文本", 20), "短文本");
        assert_eq!(truncate_capsule_text("你好世界", 0), "");
        assert_eq!(truncate_capsule_text("你好世界", 1), "…");
    }

    #[test]
    fn gdk_key_capture_rejects_plain_text_and_accepts_f9_and_mod_combo() {
        assert!(gdk_key_to_combo("a", false, false, false, false).is_err());
        assert!(gdk_key_to_combo("A", true, false, false, false).is_err());
        assert!(gdk_key_to_combo("space", false, false, false, false).is_err());

        let f9 = gdk_key_to_combo("F9", false, false, false, false).unwrap();
        assert_eq!(
            f9,
            Combo {
                mods: Modifier::NONE,
                key: Some(KeyCode::F9)
            }
        );

        let alt_f8 = gdk_key_to_combo("F8", false, true, false, false).unwrap();
        assert_eq!(
            alt_f8,
            Combo {
                mods: Modifier::ALT,
                key: Some(KeyCode::F8)
            }
        );

        let alt_super = gdk_key_to_combo("Super_L", false, true, false, true).unwrap();
        assert_eq!(
            alt_super,
            Combo {
                mods: Modifier::ALT | Modifier::SUPER,
                key: None
            }
        );

        // Reverse capture order: holding Super then pressing Alt.
        let super_then_alt = gdk_key_to_combo("Alt_L", false, false, false, true).unwrap();
        assert_eq!(super_then_alt, alt_super);

        // On Linux XKB (pc105), Shift + Alt_L emits Meta_L; it must map to Alt+Shift, not Shift+Super.
        let shift_alt = gdk_key_to_combo("Meta_L", false, false, true, false).unwrap();
        assert_eq!(
            shift_alt,
            Combo {
                mods: Modifier::ALT | Modifier::SHIFT,
                key: None
            }
        );

        // Single bare modifiers are pending in live capture and rejected as complete voice hotkeys.
        assert_eq!(
            capture_gdk_hotkey("Alt_L", false, false, false, false).unwrap(),
            GdkCaptureOutcome::PendingModifier(Modifier::ALT)
        );
        assert_eq!(
            capture_gdk_hotkey("Super_L", false, false, false, false).unwrap(),
            GdkCaptureOutcome::PendingModifier(Modifier::SUPER)
        );
        assert!(gdk_key_to_combo("Alt_L", false, false, false, false).is_err());
        assert!(gdk_key_to_combo("Control_L", false, false, false, false).is_err());
        assert!(gdk_key_to_combo("Shift_L", false, false, false, false).is_err());
        assert!(gdk_key_to_combo("Super_L", false, false, false, false).is_err());
    }

    #[test]
    fn history_filter_and_export_txt_json_roundtrip() {
        let entries = vec![
            HistoryEntry {
                local_only: false,
                id: 2,
                text: "Hello Rust GNOME".to_string(),
                provider: "doubao".to_string(),
                duration_sec: 2.5,
                chars: 16,
                created_at: Utc.with_ymd_and_hms(2026, 12, 28, 10, 30, 0).unwrap(),
            },
            HistoryEntry {
                local_only: false,
                id: 1,
                text: "中文转写测试".to_string(),
                provider: "doubao".to_string(),
                duration_sec: 1.2,
                chars: 6,
                created_at: Utc.with_ymd_and_hms(2026, 12, 28, 9, 0, 0).unwrap(),
            },
        ];

        assert_eq!(filter_history(&entries, "").len(), 2);
        let filtered = filter_history(&entries, "rust");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, 2);

        let filtered_zh = filter_history(&entries, "转写");
        assert_eq!(filtered_zh.len(), 1);
        assert_eq!(filtered_zh[0].id, 1);

        let txt = format_history_export_txt(&entries);
        assert!(txt.contains("Hello Rust GNOME"));
        assert!(txt.contains("中文转写测试"));
        assert!(txt.contains("2026-12-28"));

        let json = format_history_export_json(&entries);
        let roundtrip: Vec<HistoryEntry> = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, entries);
    }

    #[test]
    fn hotword_parser_and_vibe_coding_preset_merger_deduplicate_and_ignore_comments() {
        let parsed = parse_hotwords_text(
            "# Vibe Coding dictionary\nKoe, pipewire\nPipeWire；Wayland\n\n# comment\nRust\n",
        );
        assert_eq!(parsed, vec!["Koe", "pipewire", "Wayland", "Rust"]);

        let (merged, added) = merge_hotwords_text("koe\nCustomProj", VIBE_CODING_HOTWORDS);
        assert!(added >= 50, "expected curated Vibe Coding pack, added={added}");
        let words = parse_hotwords_text(&merged);
        // Existing casing for "koe" and "CustomProj" must be preserved without duplicating "Koe".
        assert_eq!(words[0], "koe");
        assert_eq!(words[1], "CustomProj");
        assert_eq!(
            words.iter().filter(|w| w.eq_ignore_ascii_case("koe")).count(),
            1
        );

        // Merging again adds zero duplicates.
        let (merged_again, added_again) = merge_hotwords_text(&merged, VIBE_CODING_HOTWORDS);
        assert_eq!(added_again, 0);
        assert_eq!(merged_again, merged);
    }

    #[test]
    fn apply_voice_and_doubao_form_validates_hotkey_and_preserves_legacy_providers() {
        let mut cfg = Config::default();
        cfg.voice.app_key = "legacy-app".to_string();
        cfg.voice.access_key = "legacy-access".to_string();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "old-whisper".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-keep-me".to_string(),
            ..Default::default()
        });

        let bad_form = VoiceDoubaoForm {
            enabled: true,
            auto_submit: true,
            push_to_talk: "A".to_string(),
            mode: "toggle".to_string(),
            device: String::new(),
            gain: 2,
            stop_delay_ms: 200,
            hotwords_text: "Koe\nPipeWire".to_string(),
            enable_ddc: true,
            tidy_text: true,
            context_prompt: "Vibe Coding 提示".to_string(),
            recent_context_turns: 6,
            capsule_enabled: true,
            capsule_position: "bottom-center".to_string(),
            autostart: false,
            notify_on_error: true,
            app_key: "new-app".to_string(),
            access_key: "new-access".to_string(),
            api_key: String::new(),
            resource_id: String::new(),
        };
        assert!(apply_voice_and_doubao_form(&cfg, bad_form.clone()).is_err());

        let mut good_form = bad_form;
        good_form.push_to_talk = "Alt+F8".to_string();
        good_form.capsule_position = "top-center".to_string();
        good_form.autostart = true;
        good_form.enable_ddc = false;
        good_form.tidy_text = false;
        good_form.context_prompt = "  Rust + Fedora 开发  ".to_string();
        good_form.recent_context_turns = 99;
        good_form.hotwords_text = "# note\nKoe, PipeWire， Wayland , \n".to_string();

        let next = apply_voice_and_doubao_form(&cfg, good_form).unwrap();
        assert_eq!(next.voice.push_to_talk, "Alt+F8");
        assert_eq!(next.voice.hotwords, vec!["Koe", "PipeWire", "Wayland"]);
        assert!(!next.voice.enable_ddc);
        assert!(!next.voice.tidy_text);
        assert_eq!(next.voice.context_prompt, "Rust + Fedora 开发");
        assert_eq!(next.voice.recent_context_turns, MAX_RECENT_CONTEXT_TURNS);
        assert_eq!(next.app.capsule_position, "top-center");
        assert!(next.app.autostart);
        assert!(next.voice.app_key.is_empty());
        assert!(next.voice.access_key.is_empty());

        let doubao = next.resolve_doubao_provider().unwrap();
        assert!(doubao.default);
        assert_eq!(doubao.app_key, "new-app");
        assert_eq!(doubao.access_key, "new-access");
        assert!(doubao.api_key.is_empty());
        assert_eq!(doubao.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);

        let preserved = next
            .asr_providers
            .iter()
            .find(|p| p.provider_type == "openai-whisper")
            .unwrap();
        assert!(!preserved.default);
        assert_eq!(preserved.api_key, "sk-keep-me");

        // Round-trip via VoiceDoubaoForm::from_config
        let mut roundtrip_form = VoiceDoubaoForm::from_config(&next);
        assert_eq!(roundtrip_form.push_to_talk, "Alt+F8");
        assert_eq!(roundtrip_form.app_key, "new-app");
        assert_eq!(roundtrip_form.access_key, "new-access");
        assert!(roundtrip_form.api_key.is_empty());
        assert_eq!(roundtrip_form.resource_id, DEFAULT_DOUBAO_RESOURCE_ID);
        assert_eq!(roundtrip_form.hotwords_text, "Koe\nPipeWire\nWayland");
        assert!(!roundtrip_form.enable_ddc);
        assert!(!roundtrip_form.tidy_text);
        assert_eq!(roundtrip_form.context_prompt, "Rust + Fedora 开发");
        assert_eq!(roundtrip_form.recent_context_turns, MAX_RECENT_CONTEXT_TURNS);

        // New-console single X-Api-Key round-trip & preset dropdown index lookup.
        roundtrip_form.app_key.clear();
        roundtrip_form.access_key.clear();
        roundtrip_form.api_key = "vk-single-api-key".to_string();
        roundtrip_form.resource_id = "volc.bigasr.sauc.duration".to_string();
        let next_api_key = apply_voice_and_doubao_form(&next, roundtrip_form).unwrap();
        let form_api_key = VoiceDoubaoForm::from_config(&next_api_key);
        assert_eq!(form_api_key.api_key, "vk-single-api-key");
        assert_eq!(form_api_key.resource_id, "volc.bigasr.sauc.duration");

        assert_eq!(doubao_resource_preset_index(""), 0);
        assert_eq!(
            doubao_resource_preset_index("volc.seedasr.sauc.duration"),
            0
        );
        assert_eq!(
            doubao_resource_preset_index("volc.seedasr.sauc.concurrent"),
            1
        );
        assert_eq!(doubao_resource_preset_index("volc.bigasr.sauc.duration"), 2);
        assert_eq!(
            doubao_resource_preset_index("volc.bigasr.sauc.concurrent"),
            3
        );
        assert_eq!(
            doubao_resource_preset_index("volc.custom.sauc.exp"),
            DOUBAO_RESOURCE_PRESETS.len() as u32
        );
    }

    #[test]
    fn doctor_summary_and_extension_enable_offer_reflect_status() {
        let report = DoctorReport {
            info: Vec::new(),
            checks: vec![
                Check {
                    name: "os".to_string(),
                    ok: true,
                    severity: Severity::Required,
                    detail: "ok".to_string(),
                    notes: Vec::new(),
                    fix: String::new(),
                },
                Check {
                    name: "ext".to_string(),
                    ok: false,
                    severity: Severity::Warning,
                    detail: "disabled".to_string(),
                    notes: Vec::new(),
                    fix: "enable".to_string(),
                },
                Check {
                    name: "evdev".to_string(),
                    ok: false,
                    severity: Severity::Required,
                    detail: "no access".to_string(),
                    notes: Vec::new(),
                    fix: "usermod".to_string(),
                },
            ],
        };
        let summary = summarize_doctor_report(&report);
        assert!(!summary.healthy);
        assert_eq!(summary.passed, 1);
        assert_eq!(summary.warnings, 1);
        assert_eq!(summary.failures, 1);
        assert!(summary.headline.contains("1"));

        assert!(!can_offer_enable_extension(GnomeExtensionStatus::Enabled));
        assert!(can_offer_enable_extension(
            GnomeExtensionStatus::InstalledDisabled
        ));
        assert!(!can_offer_enable_extension(
            GnomeExtensionStatus::NotInstalled
        ));
    }

    #[test]
    fn per_slice_config_patches_isolate_other_pages_and_validate_inputs() {
        let mut base = Config::default();
        base.voice.gain = 6;
        base.voice.stop_delay_ms = 320;
        base.voice.device = "alsa_input.usb".to_string();
        base.app.autostart = true;
        base.clipboard.enabled = true;
        base.set_doubao_auth(
            "app-1".to_string(),
            "acc-1".to_string(),
            "api-1".to_string(),
            "volc.seedasr.sauc.duration".to_string(),
        );

        let voice_next = apply_voice_control_patch(&base, false, false, "Alt+Super", "hold")
            .expect("valid voice control patch");
        assert!(!voice_next.voice.enabled);
        assert!(!voice_next.voice.auto_submit);
        assert_eq!(voice_next.voice.push_to_talk, "Alt+Super");
        assert_eq!(voice_next.voice.mode, "hold");
        assert_eq!(voice_next.voice.gain, 6);
        assert_eq!(voice_next.voice.device, "alsa_input.usb");
        assert!(voice_next.app.autostart);
        assert_eq!(VoiceDoubaoForm::from_config(&voice_next).app_key, "app-1");

        assert!(apply_voice_control_patch(&base, true, true, "bad-key-xyz", "toggle").is_err());
        assert!(apply_voice_control_patch(&base, true, true, "F9", "invalid").is_err());

        let audio_next = apply_audio_patch(&base, "  pw-mic  ", 99, 9999);
        assert_eq!(audio_next.voice.device, "pw-mic");
        assert_eq!(audio_next.voice.gain, 10);
        assert_eq!(audio_next.voice.stop_delay_ms, 5000);
        assert_eq!(VoiceDoubaoForm::from_config(&audio_next).app_key, "app-1");

        let acc_next = apply_accuracy_patch(&base, false, false, 999);
        assert!(!acc_next.voice.enable_ddc);
        assert!(!acc_next.voice.tidy_text);
        assert_eq!(acc_next.voice.recent_context_turns, MAX_RECENT_CONTEXT_TURNS);

        let prompt_next = apply_context_prompt_patch(&base, "  Rust GNOME  ");
        assert_eq!(prompt_next.voice.context_prompt, "Rust GNOME");
        let hw_next = apply_hotwords_patch(&base, "Rust\nGNOME\nrust");
        assert_eq!(hw_next.voice.hotwords, vec!["Rust", "GNOME"]);

        let doubao_next = apply_doubao_patch(&base, "app-2", "acc-2", "api-2", "volc.custom");
        assert_eq!(VoiceDoubaoForm::from_config(&doubao_next).app_key, "app-2");
        assert_eq!(doubao_next.voice.gain, 6);
        assert!(doubao_next.app.autostart);

        let sys_next =
            apply_system_appearance_patch(&base, false, "top-center", false, false).unwrap();
        assert!(!sys_next.app.capsule_enabled);
        assert_eq!(sys_next.app.capsule_position, "top-center");
        assert!(!sys_next.app.autostart);
        assert!(!sys_next.app.notify_on_error);
        assert_eq!(sys_next.voice.gain, 6);
        assert!(apply_system_appearance_patch(&base, true, "left", false, true).is_err());
    }

    #[test]
    fn asr_engine_form_switches_providers_and_preserves_doubao_credentials() {
        assert_eq!(ASR_PROVIDER_ORDER.len(), 16);

        let mut cfg = Config::default();
        cfg.set_doubao_auth(
            "doubao-app-id".to_string(),
            "doubao-access-token".to_string(),
            String::new(),
            "volc.seedasr.sauc.concurrent".to_string(),
        );

        // Switch to MOSS with Doubao set as backup failover.
        let mut moss_form = AsrEngineForm::from_config(&cfg, "moss");
        assert_eq!(moss_form.provider_type, "moss");
        assert!(!moss_form.model.is_empty());
        assert!(!moss_form.base_url.is_empty());
        assert!(moss_form.strip_diarization_tags);
        moss_form.api_key = "sk-moss-123".to_string();
        moss_form.backup_provider = "doubao".to_string();

        let with_moss = apply_asr_provider_patch(&cfg, &moss_form).expect("save moss");
        assert_eq!(
            with_moss.resolve_active_asr_provider().unwrap().provider_type,
            "moss"
        );
        assert_eq!(with_moss.voice.backup_provider, "doubao");
        assert_eq!(
            with_moss.resolve_backup_asr_provider().unwrap().provider_type,
            "doubao"
        );

        // Doubao secrets must remain completely intact inside cfg.asr_providers.
        let doubao_form = AsrEngineForm::from_config(&with_moss, "doubao");
        assert_eq!(doubao_form.app_key, "doubao-app-id");
        assert_eq!(doubao_form.access_key, "doubao-access-token");
        assert_eq!(doubao_form.resource_id, "volc.seedasr.sauc.concurrent");

        // Saving Doubao as primary when backup_provider == "doubao" clears backup_provider.
        let back_to_doubao =
            apply_asr_provider_patch(&with_moss, &doubao_form).expect("switch back to doubao");
        assert_eq!(
            back_to_doubao
                .resolve_active_asr_provider()
                .unwrap()
                .provider_type,
            "doubao"
        );
        assert!(back_to_doubao.voice.backup_provider.is_empty());

        // Lossless tri-state auth_prefix round-trip (None vs Some("") vs Some("Token ")).
        let mut oai_form = AsrEngineForm::from_config(&back_to_doubao, "openai-whisper");
        assert_eq!(oai_form.auth_prefix, None);
        oai_form.auth_prefix = Some(String::new());
        let with_raw_prefix = apply_asr_provider_patch(&back_to_doubao, &oai_form).unwrap();
        assert_eq!(
            with_raw_prefix
                .resolve_active_asr_provider()
                .unwrap()
                .auth_prefix,
            Some(String::new())
        );
        assert_eq!(
            AsrEngineForm::from_config(&with_raw_prefix, "openai-whisper").auth_prefix,
            Some(String::new())
        );
    }

    #[test]
    fn apply_asr_provider_patch_preserves_unedited_typed_fields_on_key_rotation() {
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "deepgram".to_string(),
            provider_type: "deepgram".to_string(),
            default: true,
            api_key: "dg-old".to_string(),
            auth_header: "X-Custom-Key".to_string(),
            auth_prefix: Some(String::new()),
            allow_empty_key: true,
            strip_diarization_tags: Some(true),
            timeout_ms: 45_000,
            pd: "medical".to_string(),
            lang: "en-US".to_string(),
            extra: std::collections::BTreeMap::from([("custom_opt".to_string(), "1".to_string())]),
            ..Default::default()
        });

        let mut form = AsrEngineForm::from_config(&cfg, "deepgram");
        form.api_key = "dg-new".to_string();
        let next = apply_asr_provider_patch(&cfg, &form).expect("rotate deepgram key");
        let saved = next.resolve_active_asr_provider().unwrap();

        assert_eq!(saved.api_key, "dg-new");
        assert_eq!(saved.auth_header, "X-Custom-Key");
        assert_eq!(saved.auth_prefix, Some(String::new()));
        assert!(saved.allow_empty_key);
        assert_eq!(saved.strip_diarization_tags, Some(true));
        assert_eq!(saved.timeout_ms, 45_000);
        assert_eq!(saved.pd, "medical");
        assert_eq!(saved.lang, "en-US");
        assert_eq!(saved.extra.get("custom_opt").map(String::as_str), Some("1"));
    }

    #[test]
    fn apply_asr_provider_patch_migrates_legacy_voice_doubao_when_switching_away() {
        let mut legacy = Config::default();
        legacy.voice.app_key = "legacy-app-id".to_string();
        legacy.voice.access_key = "legacy-access-token".to_string();
        legacy.voice.resource_id = "volc.bigasr.sauc.duration".to_string();

        let mut moss_form = AsrEngineForm::from_config(&legacy, "moss");
        moss_form.api_key = "sk-moss-xyz".to_string();
        moss_form.backup_provider = "doubao".to_string();

        let migrated = apply_asr_provider_patch(&legacy, &moss_form).expect("switch to moss");
        assert!(migrated.voice.app_key.is_empty());
        assert!(migrated.voice.access_key.is_empty());
        assert!(migrated.voice.resource_id.is_empty());
        assert_eq!(
            migrated.resolve_active_asr_provider().unwrap().provider_type,
            "moss"
        );

        let doubao_form = AsrEngineForm::from_config(&migrated, "doubao");
        assert_eq!(doubao_form.app_key, "legacy-app-id");
        assert_eq!(doubao_form.access_key, "legacy-access-token");
        assert_eq!(doubao_form.resource_id, "volc.bigasr.sauc.duration");

        let backup = migrated
            .resolve_backup_asr_provider()
            .expect("legacy doubao must remain available as backup");
        assert_eq!(backup.provider_type, "doubao");
        assert!(!backup.default);
        assert_eq!(backup.app_key, "legacy-app-id");
        assert_eq!(backup.access_key, "legacy-access-token");
        assert_eq!(backup.resource_id, "volc.bigasr.sauc.duration");
    }

    #[test]
    fn parse_and_format_replacements_roundtrip_and_dedup() {
        let raw = "# 纠错规则\n\nAS2 => ASR\nGTP -> GPL\nAS2 => DUPLICATE\n箭头函数 => =>\n无箭头无效行\n双冒号 => ::\n";
        let parsed = parse_replacements_text(raw);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].from, "AS2");
        assert_eq!(parsed[0].to, "ASR");
        assert_eq!(parsed[1].from, "GTP");
        assert_eq!(parsed[1].to, "GPL");
        assert_eq!(parsed[2].from, "箭头函数");
        assert_eq!(parsed[2].to, "=>");
        assert_eq!(parsed[3].from, "双冒号");
        assert_eq!(parsed[3].to, "::");

        let formatted = format_replacements_text(&parsed);
        assert_eq!(formatted, "AS2 => ASR\nGTP => GPL\n箭头函数 => =>\n双冒号 => ::");
        assert_eq!(parse_replacements_text(&formatted), parsed);

        let (merged, added) = merge_replacements_text(&formatted, VIBE_CODING_REPLACEMENTS);
        assert_eq!(added, 1, "only 反引号 should be newly added");
        assert!(merged.contains("反引号 => `"));

        let patched = apply_replacements_patch(&Config::default(), parsed.clone());
        assert_eq!(patched.voice.replacements, parsed);

        let (parsed_stats, skipped) = parse_replacements_text_with_stats(
            "# comment\n\nAS2 => ASR\nbad line\n=> empty lhs\nAS2 => dup\n",
        );
        assert_eq!(parsed_stats.len(), 1);
        assert_eq!(skipped, 2);
    }

    #[test]
    fn backup_combo_index_resolves_custom_provider_name_and_preserves_unrecognized() {
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "my-custom-mimo".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            default: false,
            ..Default::default()
        });
        let expected_mimo_idx = ASR_PROVIDER_ORDER
            .iter()
            .position(|&p| p == "xiaomi-mimo-asr")
            .unwrap() as u32
            + 1;
        assert_eq!(backup_combo_index(&cfg, "my-custom-mimo"), expected_mimo_idx);
        assert_eq!(backup_combo_index(&cfg, "xiaomi-mimo-asr"), expected_mimo_idx);
        assert_eq!(backup_combo_index(&cfg, "unknown-backup"), 0);
        assert_eq!(backup_combo_index(&cfg, ""), 0);

        // Untouched custom or unrecognized backup stays preserved on save.
        assert_eq!(
            resolve_backup_provider_for_save(expected_mimo_idx, "my-custom-mimo", false),
            "my-custom-mimo"
        );
        assert_eq!(
            resolve_backup_provider_for_save(0, "unknown-backup", false),
            "unknown-backup"
        );
        // Explicitly changing the combo updates or disables backup_provider.
        assert_eq!(
            resolve_backup_provider_for_save(0, "my-custom-mimo", true),
            ""
        );
        assert_eq!(
            resolve_backup_provider_for_save(1, "unknown-backup", true),
            ASR_PROVIDER_ORDER[0]
        );
    }
}
