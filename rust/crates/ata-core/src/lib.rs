pub mod config;
pub mod crypto;
pub mod hotkey;
pub mod state;
pub mod tracker;

pub use config::{
    AsrProviderConfig, Config, ConfigError, DebugConfig, OverlayConfig, VoiceConfig, WebConfig,
    default_config_path, find_config, has_encrypted_secrets, has_plaintext_secrets, load_config,
    load_config_raw, migrate_plaintext_secrets, save_config,
};
pub use crypto::{
    CryptoError, ENC_PREFIX, decrypt_string, encrypt_string, key_file_path, load_or_create_key_at,
};
pub use hotkey::{
    Combo, HotkeyEvent, HotkeyEventKind, HotkeyParseError, KeyCode, Modifier, parse_hotkey,
    parse_hotkeys, validate_voice_hotkey,
};
pub use state::{
    AppState, TranscriptionEvent, VoiceState, VoiceStats, VoiceStatus, count_non_whitespace_chars,
    state_dir, stats_file_path,
};
pub use tracker::KeyStateTracker;
