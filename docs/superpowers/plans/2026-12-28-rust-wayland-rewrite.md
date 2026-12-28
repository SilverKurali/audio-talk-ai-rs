# Audio Talk AI (Rust / Arch Linux Wayland) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild Audio Talk AI from 0 to 100 in Rust as a clean, Arch Linux / Wayland-only layered Cargo workspace (`rust/`) with full feature parity and on-disk config/key/history compatibility.

**Architecture:** Split into five crates inside `rust/`: `ata-core` (domain types, TOML config + AES-256-GCM encryption, hotkey state machine, voice pipeline, Tokio event bus), `ata-wayland` (evdev async hotkeys, `pw-record`/`arecord` recorder, `wl-clipboard`, `wtype`/`/dev/uinput` auto-submit, pure-Rust `zwlr_layer_shell_v1` overlay, Arch doctor), `ata-asr` (unified async `AsrClient` trait, metadata registry, all 12 ASR providers), `ata-ui` (Axum embedded WebUI + history store, Ratatui TUI), and `ata-cli` (`audio-talk-ai` binary with `clap`, `flock`, `notify`, `--install`, and Unix PTY `--d`/`--di` sessions). The legacy Go codebase in the repository root is kept strictly as a read-only wire-protocol and behavior reference during migration and must never be imported or executed by the Rust workspace.

**Tech Stack:** Rust (edition 2024, `rustc >= 1.85`), `tokio`, `serde` / `toml` / `serde_json`, `aes-gcm` + `base64` + `rand`, `reqwest` (`rustls`), `tokio-tungstenite` (`rustls`), `wayland-client` + `wayland-protocols-wlr`, `libc` / `nix`, `axum` + `rust-embed`, `ratatui` + `crossterm`, `clap`, `notify`, `tracing` + `tracing-subscriber`, `thiserror`, `async-trait`, `flate2`, `hmac` + `sha1` + `sha2` + `md-5`.

**Spec:** [docs/superpowers/specs/2026-12-28-rust-wayland-rewrite-design.md](../specs/2026-12-28-rust-wayland-rewrite-design.md)

## Global Constraints

- **Workspace location & independence:** Standalone Cargo workspace in `rust/`; zero runtime or build dependency on legacy Go files.
- **Platform exclusivity:** Linux Wayland ONLY (Arch Linux target). Do not add X11, XWayland clipboard fallback, macOS, or Windows code, `#[cfg]` branches, or dependencies.
- **Pure-Rust Wayland overlay:** Use `wayland-client` + `wayland-protocols-wlr` (`zwlr_layer_shell_v1`) + SHM pixel buffer; no cgo, no C protocol glue, no GTK/Qt.
- **TLS stack:** Use `rustls` everywhere (`reqwest` and `tokio-tungstenite`); no OpenSSL system linkage.
- **No process-wide mutable globals:** All cross-component state (`VoiceStatus`, `VoiceStats`, logs, live `Config`, transcription events) flows through `Arc<AppState>` Tokio channels (`watch` / `broadcast`).
- **Evdev safety:** Open `/dev/input/event*` with `O_RDONLY | O_NONBLOCK`; never issue `EVIOCGRAB`.
- **TUI terminal hygiene:** Never log to stdout or stderr while TUI raw mode is active; file-only tracing in TUI mode, file + stderr in `--no-tui` daemon mode.
- **On-disk compatibility:**
  - Config discovery order: explicit `--config`, `./config.toml`, `$XDG_CONFIG_HOME/audio-talk-ai/config.toml`, `~/.config/audio-talk-ai/config.toml`.
  - Key file: `$XDG_CONFIG_HOME/audio-talk-ai/key` (fallback `~/.config/audio-talk-ai/key`), 32 raw random bytes, permissions `0600`.
  - Encrypted value format: `enc:<standard-base64(nonce_12B || ciphertext || gcm_tag_16B)>` using AES-256-GCM (byte-for-byte compatible with Go `crypto/cipher.NewGCM`).
  - State files: `$XDG_STATE_HOME/audio-talk-ai/history.json` and `stats.json` (fallback `~/.local/state/audio-talk-ai/`).
  - WebUI default bind: `127.0.0.1:<port>` (default port `8391`).
- **License compatibility:** GPL-3.0 (avoid dependencies with incompatible licenses).

## Review Focus

1. **Go-encrypted `config.toml` round-trip & partial-plaintext migration safety:** A config containing Go-generated `enc:` values mixed with newly added plaintext secrets and unknown `extra` keys must decrypt cleanly, verify round-trip before overwriting, create a `0600` `.bak` backup, and leave the original file untouched on any verification failure *(pinned in Task 2)*.
2. **Typematic auto-repeat, 2ms cross-device duplicates & hold-released-before-connect race:** Repeated `KeyDown` while held must never re-fire toggle events, releasing a hold hotkey before ASR connect finishes must trigger immediate stop-delay once connected, and concurrent `Final`/`Done`/timeout paths must dispatch output at most once *(pinned in Task 3, Task 4, Task 6)*.
3. **Odd-byte PCM chunks & high-gain saturation:** Pipe reads returning odd byte lengths or extreme `i16` values with `gain > 1` must clamp safely to `i16::MIN..=i16::MAX` without panicking or shifting sample alignment *(pinned in Task 5)*.
4. **Missing `zwlr_layer_shell_v1` & KDE Plasma Wayland differences:** Compositors without layer-shell (e.g. GNOME Mutter) must degrade to a no-op overlay without aborting startup; KDE Plasma must skip `wtype` and `--primary` selection and route directly to `/dev/uinput` `Shift+Insert` *(pinned in Task 6, Task 11)*.
5. **WebUI partial updates, default-provider reassignment & invalid history inputs:** `PUT /api/config/voice` must preserve `asr_providers`, deleting the default provider must promote the first remaining provider, and malformed `from`/`to` dates on `DELETE /api/history` must return HTTP 400 without corrupting `history.json` *(pinned in Task 12)*.

---

## File Structure

```text
rust/
├── Cargo.toml
└── crates/
    ├── ata-core/
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs          # Public exports + core traits (AsrClient, AsrRegistry, HotkeyBackend, AudioRecorder, OutputDispatcher)
    │       ├── hotkey.rs       # Modifier bitflags, KeyCode, Combo, HotkeyEvent, parse_hotkey, is_text_key
    │       ├── tracker.rs      # KeyStateTracker (pure state machine)
    │       ├── crypto.rs       # AES-256-GCM enc: format, key loading/creation (0600)
    │       ├── config.rs       # Config, VoiceConfig, AsrProviderConfig (+ extra), load/load_raw/save/migrate
    │       ├── state.rs        # AppState, VoiceState, VoiceStatus, VoiceStats, TranscriptionEvent, stats.json I/O
    │       └── voice.rs        # VoiceCoordinator state machine, stop-delay, transient Escape/R, dedup finish task
    ├── ata-wayland/
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs
    │       ├── env.rs          # Wayland & KDE Plasma session detection helpers
    │       ├── recorder.rs     # pw-record / arecord capture, device listing, software gain (s16le clamp)
    │       ├── clipboard.rs    # wl-copy / wl-paste UTF-8 wrapper
    │       ├── autotype.rs     # wtype + /dev/uinput Shift+Insert + clipboard save/restore
    │       ├── hotkey.rs       # Async /dev/input/event* reader, EVIOCGBIT probe, 2ms dedup
    │       ├── overlay.rs      # Pure-Rust zwlr_layer_shell_v1 + wl_shm ARGB8888 capsule renderer
    │       └── doctor.rs       # Arch Linux Wayland environment checks & formatted report
    ├── ata-asr/
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs          # BuiltinAsrRegistry::new() registering all 12 provider types + metadata
    │       ├── util.rs         # 16kHz mono WAV encoder, 16->24kHz linear resampler, HTTP/WS rustls builders
    │       ├── doubao.rs       # Volcengine binary WebSocket + gzip + hotwords
    │       ├── openai_realtime.rs
    │       ├── openai_whisper.rs
    │       ├── mimo.rs         # xiaomi-mimo-asr + xiaomi-mimo-asr-TokenPlan
    │       ├── xfyun_common.rs # RFC1123 HMAC-SHA256, MD5+HMAC-SHA1 signing, wpgs segment assembler
    │       ├── xfyun_spark.rs
    │       ├── xfyun_iat.rs
    │       ├── xfyun_rtasr.rs
    │       ├── xfyun_rtasr_std.rs
    │       └── xfyun_lfasr.rs  # xfyun-lfasr, xfyun-lfasr-llm, xfyun-lfasr-fast
    ├── ata-ui/
    │   ├── Cargo.toml
    │   ├── static/             # Copied & embedded SPA assets: index.html, style.css, app.js, datepicker.js
    │   └── src/
    │       ├── lib.rs
    │       ├── history.rs      # HistoryStore (history.json CRUD, stats, date stats, export)
    │       ├── webui.rs        # Axum router + all 14 REST API handlers + rust-embed static serving
    │       └── tui.rs          # Ratatui + Crossterm interactive config/status/log UI
    └── ata-cli/
        ├── Cargo.toml
        └── src/
            ├── main.rs         # clap CLI, tracing setup, single-instance lock, config watcher, wiring
            ├── lock.rs         # flock single-instance lock ($XDG_RUNTIME_DIR/audio-talk-ai.lock)
            ├── install.rs      # Atomic self-install to ~/.local/bin/audio-talk-ai
            └── session.rs      # Unix PTY detachable session server/attach (--d/--di/--list/--detach)
```

---

## Milestone 1: Workspace & `ata-core`

### Task 1: Workspace Scaffold & `ata-core` Hotkey Types + Parser

**Files:**
- Create: `rust/Cargo.toml`
- Create: `rust/crates/ata-core/Cargo.toml`
- Create: `rust/crates/ata-core/src/lib.rs`
- Create: `rust/crates/ata-core/src/hotkey.rs`
- Test: `rust/crates/ata-core/src/hotkey.rs` (`#[cfg(test)]`)

**Interfaces:**
- Consumes: none (first task).
- Produces:
  - `pub struct Modifier(u8)` (bitflags: `NONE`, `CTRL`, `ALT`, `SHIFT`, `SUPER`, `Display`)
  - `pub enum KeyCode` (A–Z, Digit0–Digit9, Num0–Num9, F1–F24, Space/Punctuation/Navigation/Numpad ops, Ctrl/Alt/Shift/Super; methods `is_modifier(&self) -> bool`, `is_function_key(&self) -> bool`, `is_text_key(&self) -> bool`, `to_modifier(&self) -> Modifier`, `Display`)
  - `pub struct Combo { pub mods: Modifier, pub key: Option<KeyCode> }` (`is_modifier_only()`, `is_key_only()`, `Display`)
  - `pub enum HotkeyEventKind { KeyDown, KeyUp }`
  - `pub struct HotkeyEvent { pub combo: Combo, pub kind: HotkeyEventKind, pub at: std::time::Instant }`
  - `pub fn parse_hotkey(input: &str) -> Result<Combo, HotkeyParseError>`
  - `pub fn validate_voice_hotkey(combo: Combo) -> Result<(), HotkeyParseError>`

- [ ] **Step 1: Scaffold workspace manifest and empty `ata-core` crate**

Create `rust/Cargo.toml` defining workspace members (`crates/ata-core`, later adding `ata-wayland`, `ata-asr`, `ata-ui`, `ata-cli`), `edition = "2024"`, and shared workspace dependencies (`tokio`, `serde`, `serde_json`, `toml`, `thiserror`, `tracing`, `async-trait`, `bitflags`, `aes-gcm`, `base64`, `rand`, `chrono`).

- [ ] **Step 2: Write failing unit tests in `rust/crates/ata-core/src/hotkey.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_function_key_modifier_only_and_combo() {
        assert_eq!(parse_hotkey("F9").unwrap(), Combo { mods: Modifier::NONE, key: Some(KeyCode::F9) });
        assert_eq!(parse_hotkey("Alt+Super").unwrap(), Combo { mods: Modifier::ALT | Modifier::SUPER, key: None });
        assert_eq!(parse_hotkey("Ctrl+Alt+Tab").unwrap(), Combo { mods: Modifier::CTRL | Modifier::ALT, key: Some(KeyCode::Tab) });
        assert_eq!(parse_hotkey("Option+Command").unwrap(), Combo { mods: Modifier::ALT | Modifier::SUPER, key: None });
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("F1+F2").is_err());
        assert!(parse_hotkey("NotAKey").is_err());
    }

    #[test]
    fn validate_voice_hotkey_rejects_text_keys_and_allows_function_or_mod_combos() {
        assert!(validate_voice_hotkey(parse_hotkey("F9").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("Alt+Super").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl+Alt+Tab").unwrap()).is_ok());
        assert!(validate_voice_hotkey(parse_hotkey("A").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Ctrl+A").unwrap()).is_err());
        assert!(validate_voice_hotkey(parse_hotkey("Space").unwrap()).is_err());
    }
}
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core hotkey::tests`
Expected: FAIL (compile error / unimplemented).

- [ ] **Step 4: Implement `Modifier`, `KeyCode`, `Combo`, `parse_hotkey`, and `validate_voice_hotkey` in `rust/crates/ata-core/src/hotkey.rs`**

Match the exact key set and `IsTextKey()` definition from legacy `hotkey/keycodes.go` and `config/config.go` (`ParseHotkey`): letters, digits, numpad digits/operators, space, and punctuation return `is_text_key() == true`; `validate_voice_hotkey` rejects any combo where `combo.key.is_some_and(|k| k.is_text_key())`.

- [ ] **Step 5: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core hotkey::tests`
Expected: PASS (2 passed).

- [ ] **Step 6: Commit**

```bash
git add rust/Cargo.toml rust/crates/ata-core
git commit -m "feat(ata-core): scaffold workspace and hotkey parser"
```

---

### Task 2: `ata-core` Config Schema, AES-256-GCM Compatibility & Safe Migration

**Files:**
- Create: `rust/crates/ata-core/src/crypto.rs`
- Create: `rust/crates/ata-core/src/config.rs`
- Modify: `rust/crates/ata-core/src/lib.rs`
- Test: `rust/crates/ata-core/src/crypto.rs`, `rust/crates/ata-core/src/config.rs`

**Interfaces:**
- Consumes: `crate::hotkey` (for optional validation helpers).
- Produces:
  - `pub const ENC_PREFIX: &str = "enc:";`
  - `pub fn encrypt_string(plain: &str, key: &[u8; 32]) -> Result<String, CryptoError>`
  - `pub fn decrypt_string(value: &str, key: &[u8; 32]) -> Result<String, CryptoError>`
  - `pub fn key_file_path() -> PathBuf`
  - `pub fn load_or_create_key_at(path: &Path) -> Result<[u8; 32], CryptoError>` (creates parent dirs and writes `0600` file if absent)
  - `pub struct Config { pub voice: VoiceConfig, pub asr_providers: Vec<AsrProviderConfig>, pub debug: DebugConfig, pub overlay: OverlayConfig, pub web: WebConfig }`
  - `pub struct VoiceConfig`, `pub struct AsrProviderConfig` (typed fields + `#[serde(flatten)] pub extra: BTreeMap<String, String>`), `pub struct DebugConfig`, `pub struct OverlayConfig`, `pub struct WebConfig`
  - `Config::default()`, `Config::resolve_asr_providers(&self) -> Vec<AsrProviderConfig>`, `Config::default_asr_provider(&self) -> Option<String>`, `Config::update_asr_default(&mut self, name: &str)`
  - `AsrProviderConfig::get(&self, key: &str) -> String`, `set(&mut self, key: &str, value: String)`, `to_cfg_map(&self) -> BTreeMap<String, String>`
  - `pub fn find_config() -> Option<PathBuf>`
  - `pub fn load_config(path: Option<&Path>, key_path: Option<&Path>) -> Result<Config, ConfigError>`
  - `pub fn load_config_raw(path: Option<&Path>) -> Result<Config, ConfigError>`
  - `pub fn save_config(cfg: &Config, path: Option<&Path>, key_path: Option<&Path>) -> Result<(), ConfigError>`
  - `pub fn has_plaintext_secrets(cfg: &Config) -> bool`
  - `pub fn has_encrypted_secrets(cfg: &Config) -> bool`
  - `pub fn migrate_plaintext_secrets(path: &Path, key_path: &Path) -> Result<bool, ConfigError>`

- [ ] **Step 1: Write failing unit tests covering crypto interop, extra keys, legacy fallback, and Review Focus #1 (partial-plaintext migration + `.bak` + non-destructive failure)**

In `crypto.rs` and `config.rs` tests assert:
1. `encrypt_decrypt_roundtrip_and_empty_passthrough`: empty string stays `""`, non-empty starts with `"enc:"`, raw Base64 decodes to `12 + plain.len() + 16` bytes, decrypting with wrong key returns `Err`.
2. `go_gcm_wire_vector_compatibility`: known 32-byte key + 12-byte nonce + AES-256-GCM ciphertext encoded with `enc:` prefix decrypts identically to Go `cipher.NewGCM`.
3. `load_save_preserves_extra_fields_and_does_not_mutate_in_memory_plaintext`: `extra["endpoint"]` is encrypted on disk and decrypted on reload while caller's `cfg` stays plaintext.
4. `legacy_voice_keys_synthesize_doubao_provider`: empty `asr_providers` with `voice.app_key`/`voice.access_key` resolves to one default `"doubao"` provider.
5. `migrate_mixed_enc_and_plaintext_creates_0600_backup_and_roundtrips`: on-disk TOML containing an already-encrypted `enc:` field, a plaintext `api_key`, and a plaintext `extra` field creates `<path>.bak` with mode `0600`, rewrites `<path>` with mode `0600` with zero plaintext secrets remaining, and reloads identically to original plaintext.
6. `migrate_leaves_original_untouched_on_bad_key`: if an existing `enc:` field cannot decrypt with the key, `migrate_plaintext_secrets` returns `Err` and the original file bytes are unchanged and no `.bak` overwrites valid data.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: FAIL.

- [ ] **Step 3: Implement `crypto.rs` and `config.rs`**

Use `aes_gcm::Aes256Gcm` with 12-byte random nonce prepended to ciphertext+tag, standard Base64 (`base64::engine::general_purpose::STANDARD`), `0600` permissions via `std::os::unix::fs::OpenOptionsExt::mode(0o600)`. Mirror defaults from legacy `config/config.go` (`mode="toggle"`, `push_to_talk="F9"`, `language="zh-CN"`, `auto_submit=true`, `resource_id="volc.bigasr.sauc.duration"`, `overlay: enabled=true, position="bottom-center", scale=1.0`, `web: enabled=true, port=8391`). Note: `VoiceConfig.stop_delay_ms` defaults to `0` in TOML when omitted (matching Go zero-value `int`, while `VoiceCoordinator` uses `800ms` default if not explicitly overridden — verify exact behavior with legacy `voice.go`: in Go `NewVoicePlugin()` sets `stopDelayMs = 800`, then `OnConfigReload` assigns `p.stopDelayMs = vc.StopDelayMs`, so `Config::default()` should set `stop_delay_ms = 0` or match Go's `Default()`).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-core
git commit -m "feat(ata-core): add TOML config, AES-256-GCM crypto, and safe migration"
```

---

### Task 3: `ata-core` `KeyStateTracker` & `AppState` Async Event Bus

**Files:**
- Create: `rust/crates/ata-core/src/tracker.rs`
- Create: `rust/crates/ata-core/src/state.rs`
- Modify: `rust/crates/ata-core/src/lib.rs`
- Test: `rust/crates/ata-core/src/tracker.rs`, `rust/crates/ata-core/src/state.rs`

**Interfaces:**
- Consumes: `crate::hotkey::{Combo, HotkeyEvent, HotkeyEventKind, KeyCode, Modifier}`, `crate::config::Config`.
- Produces:
  - `pub struct KeyStateTracker` with `new()`, `watch(&mut self, combo: Combo)`, `unwatch(&mut self, combo: Combo)`, `key_down(&mut self, key: KeyCode, now: Instant) -> Vec<HotkeyEvent>`, `key_up(&mut self, key: KeyCode, now: Instant) -> Vec<HotkeyEvent>`, `active_mods(&self) -> Modifier`, `is_pressed(&self, key: KeyCode) -> bool`, `reset(&mut self)`
  - `pub enum VoiceState { Idle, Connecting, Recording, StoppingDelayed, Stopping, Error }` (serializes to `"idle"`, `"connecting"`, `"recording"`, `"stopping_delayed"`, `"stopping"`, `"error"`)
  - `pub struct VoiceStatus { pub state: VoiceState, pub detail: String, pub recording: bool, pub stopping: bool, pub stop_at: Option<Instant>, pub error_until: Option<Instant>, pub session_id: u64, pub pending_finishes: usize, pub updated_at: Instant }`
  - `pub struct VoiceStats { pub sessions: u64, pub chars: u64, pub audio_duration_ms: u64, pub last_text_chars: usize, pub last_audio_duration_ms: u64 }`
  - `pub struct TranscriptionEvent { pub text: String, pub provider: String, pub duration_secs: f64 }`
  - `pub struct AppState` with:
    - `new(initial_cfg: Config, stats_path: PathBuf) -> Arc<Self>`
    - `status_rx(&self) -> watch::Receiver<VoiceStatus>`, `update_status(&self, f: impl FnOnce(&mut VoiceStatus))`
    - `stats_rx(&self) -> watch::Receiver<VoiceStats>`, `record_transcription_stats(&self, text: &str, audio_duration: Duration)`
    - `config_rx(&self) -> watch::Receiver<Config>`, `current_config(&self) -> Config`, `publish_config(&self, cfg: Config)`
    - `log_rx(&self) -> broadcast::Receiver<String>`, `push_log(&self, line: String)`, `recent_logs(&self) -> Vec<String>` (ring buffer capped at 200)
    - `transcription_rx(&self) -> broadcast::Receiver<TranscriptionEvent>`, `emit_transcription(&self, evt: TranscriptionEvent)`

- [ ] **Step 1: Write failing unit tests in `tracker.rs` and `state.rs` (includes Review Focus #2 auto-repeat test)**

Tests:
1. `tracker_ignores_typematic_auto_repeat_on_held_key`: watching `F9` and `Ctrl+Alt+Tab`, calling `key_down` 10 times before `key_up` emits exactly one `KeyDown` and one `KeyUp`.
2. `tracker_modifier_only_and_standard_release_on_any_member`: watching `Alt+Super` emits `KeyDown` when both pressed, `KeyUp` as soon as either releases; watching `Ctrl+F9` emits `KeyUp` if `Ctrl` is released before `F9`.
3. `tracker_key_only_does_not_fire_twice`: watching `F9` with no modifiers emits exactly one `KeyDown` event (never duplicated between standard loop and solo loop).
4. `app_state_stats_persists_non_whitespace_chars_and_reloads`: `record_transcription_stats("你好 世界\n", Duration::from_secs(2))` counts 4 chars, persists `stats.json` matching legacy schema (`sessions`, `chars`, `audio_duration_ms`), and reloads on new `AppState`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: FAIL.

- [ ] **Step 3: Implement `tracker.rs` and `state.rs`**

Port exact transition semantics from legacy `hotkey/tracker.go` without internal mutexes (callers serialize events). Implement `AppState` with `tokio::sync::watch` for status/stats/config, `tokio::sync::broadcast` for logs/transcriptions, and a small `Mutex<VecDeque<String>>` for the 200-line TUI log ring buffer.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-core
git commit -m "feat(ata-core): implement KeyStateTracker and AppState event bus"
```

---

### Task 4: `ata-core` Voice Coordinator State Machine & Single-Dispatch Pipeline

**Files:**
- Create: `rust/crates/ata-core/src/voice.rs`
- Modify: `rust/crates/ata-core/src/lib.rs`
- Test: `rust/crates/ata-core/src/voice.rs`

**Interfaces:**
- Consumes: `crate::config::Config`, `crate::hotkey::*`, `crate::state::*`.
- Produces (core traits in `lib.rs` + coordinator in `voice.rs`):
  - `pub struct AsrCommon { pub language: String, pub hotwords: Vec<String> }`
  - `pub struct AsrResult { pub text: String, pub is_final: bool, pub error: Option<String> }`
  - `pub enum FieldType { Text, Secret, Select }`, `pub struct FieldDef`, `pub struct ProviderMeta`
  - `#[async_trait] pub trait AsrClient: Send + Sync { async fn connect(&self) -> Result<(), AsrError>; async fn send_audio(&self, pcm: &[u8], is_last: bool) -> Result<(), AsrError>; fn results(&self) -> broadcast::Receiver<AsrResult>; async fn wait_final(&self) -> Result<(), AsrError>; fn last_text(&self) -> String; async fn close(&self) -> Result<(), AsrError>; }`
  - `pub trait AsrRegistry: Send + Sync { fn provider_types(&self) -> Vec<String>; fn all_meta(&self) -> BTreeMap<String, ProviderMeta>; fn create(&self, provider_type: &str, common: AsrCommon, cfg: BTreeMap<String, String>) -> Result<Arc<dyn AsrClient>, AsrError>; }`
  - `#[async_trait] pub trait AudioRecorder: Send { fn backend_name(&self) -> &str; async fn read_chunk(&mut self, buf: &mut [u8]) -> std::io::Result<usize>; async fn stop(self: Box<Self>) -> std::io::Result<Vec<u8>>; }`
  - `pub trait AudioRecorderFactory: Send + Sync { fn start(&self, device: Option<&str>, gain: i32) -> std::io::Result<Box<dyn AudioRecorder>>; fn list_devices(&self) -> std::io::Result<Vec<String>>; }`
  - `#[async_trait] pub trait HotkeyRegistrar: Send + Sync { async fn register(&self, combo: Combo) -> Result<(), String>; async fn unregister(&self, combo: Combo) -> Result<(), String>; }`
  - `#[async_trait] pub trait OutputDispatcher: Send + Sync { async fn copy_clipboard(&self, text: &str) -> Result<(), String>; async fn paste_autotype(&self, text: &str) -> Result<(), String>; }`
  - `pub struct VoiceCoordinator` with `new(...) -> Self` and `pub async fn run(self, hotkey_rx: mpsc::Receiver<HotkeyEvent>, shutdown: CancellationToken)`

- [ ] **Step 1: Write failing unit tests in `voice.rs` using mock traits (includes Review Focus #2)**

Tests:
1. `toggle_mode_records_stops_and_dispatches_once`: `KeyDown` starts recorder + connects mock ASR → `KeyDown` stops after `stop_delay_ms = 20` → mock ASR signals final `"你好"` → mock `OutputDispatcher` receives `"你好"` **exactly once**, `AppState` emits 1 `TranscriptionEvent`, status returns to `Idle`.
2. `hold_mode_released_before_asr_connect_still_stops_and_dispatches`: mock ASR `connect()` delays 80ms; user sends `KeyDown` then `KeyUp` at 10ms → after connect completes, coordinator immediately enters stop-delay, finishes, and dispatches text once without hanging.
3. `escape_cancels_active_recording_and_suppresses_output`: pressing `Escape` during recording or pending finish cancels session, unregisters `Escape`, and ensures delayed ASR final text is **not** dispatched.
4. `error_state_registers_retry_r_and_expires_after_timeout`: failing recorder start transitions to `Error`, registers `Escape` and `R`; pressing `R` clears error and starts a fresh recording attempt.
5. `toggle_during_stop_delay_detaches_old_and_starts_new_session`: pressing hotkey again while in `StoppingDelayed` finishes session 1 in background while immediately recording session 2; both sessions dispatch independently with distinct `session_id`s.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core voice::tests`
Expected: FAIL.

- [ ] **Step 3: Implement core traits in `lib.rs` and `VoiceCoordinator` in `voice.rs`**

Follow legacy `plugins/voice/voice.go` behavior faithfully: non-blocking hotkey receiver, async ASR connect off the state lock, `3s` send-final timeout, `15s` wait-final timeout, `2s` close timeout, `10s` error hold duration, monotonic `session_id` + `claimed_sessions` / `canceled_sessions` sets for single-dispatch safety, and config hot-reload listener on `AppState::config_rx()` that re-registers hotkey when combo/enabled changes.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: PASS (all `ata-core` tests green).

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-core
git commit -m "feat(ata-core): implement VoiceCoordinator state machine and dedup pipeline"
```

---

## Milestone 2: `ata-wayland` Core (Audio, Clipboard, Autotype, Evdev Hotkeys, Doctor)

### Task 5: `ata-wayland` Audio Recorder (`pw-record` / `arecord` + Gain) & Wayland Clipboard

**Files:**
- Create: `rust/crates/ata-wayland/Cargo.toml`
- Create: `rust/crates/ata-wayland/src/lib.rs`
- Create: `rust/crates/ata-wayland/src/env.rs`
- Create: `rust/crates/ata-wayland/src/recorder.rs`
- Create: `rust/crates/ata-wayland/src/clipboard.rs`
- Modify: `rust/Cargo.toml` (add `crates/ata-wayland` to workspace members)
- Test: `rust/crates/ata-wayland/src/recorder.rs`, `rust/crates/ata-wayland/src/env.rs`

**Interfaces:**
- Consumes: `ata_core::{AudioRecorder, AudioRecorderFactory}`.
- Produces:
  - `pub fn is_wayland_session() -> bool`, `pub fn is_kde_plasma() -> bool`, `pub fn desktop_info() -> String`
  - `pub fn apply_gain_s16le(pcm: &mut [u8], gain: i32)`
  - `pub fn parse_alsa_devices(output: &str) -> Vec<String>`, `pub fn parse_pactl_sources(output: &str) -> Vec<String>`
  - `pub struct WaylandRecorderFactory` implementing `ata_core::AudioRecorderFactory`
  - `pub async fn clipboard_read() -> Result<String, String>` (`wl-paste --no-newline`)
  - `pub async fn clipboard_write(text: &str, include_primary: bool) -> Result<(), String>` (`wl-copy --type text/plain;charset=utf-8` + optional `--primary`)

- [ ] **Step 1: Write failing unit tests in `recorder.rs` and `env.rs` (includes Review Focus #3 odd-byte PCM & saturation)**

Tests:
1. `apply_gain_clamps_extremes_and_handles_odd_length_safely`: input `[0x00, 0x40, 0x00, 0xC0, 0x7F]` (`+16384`, `-16384`, trailing odd byte `0x7F`) with `gain = 4` produces `[0xFF, 0x7F, 0x00, 0x80, 0x7F]` (`i16::MAX`, `i16::MIN`, trailing byte untouched, no panic); `gain <= 1` is a no-op.
2. `backend_selection_routes_alsa_device_to_arecord_and_defaults_to_pw_record`: given `pw-record` and `arecord` both available, `device = Some("hw:1,0")` picks `arecord -r 16000 -f S16_LE -c 1 -t raw -D hw:1,0 -`; `device = None` picks `pw-record --rate 16000 --channels 1 --format s16 --raw -`.
3. `parse_alsa_and_pactl_device_lists`: parses realistic `arecord -L` and `pactl list short sources` output, filtering out `.monitor` loopback sources from `pactl`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: FAIL.

- [ ] **Step 3: Implement `env.rs`, `recorder.rs`, and `clipboard.rs`**

Spawn recorder child via `tokio::process::Command` with `Stdio::piped()` stdout and `Stdio::null()` stderr; on `stop()`, send `SIGINT`/`kill`, drain remaining buffered stdout bytes, and apply gain consistently (preserving odd-byte carry across chunks if needed). Implement `clipboard_read`/`clipboard_write` using `wl-paste` and `wl-copy` with UTF-8 MIME type `text/plain;charset=utf-8`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/crates/ata-wayland
git commit -m "feat(ata-wayland): add pw-record/arecord recorder and wl-clipboard wrapper"
```

---

### Task 6: `ata-wayland` Auto-Submit (`wtype` / `/dev/uinput`) & Evdev Async Global Hotkeys

**Files:**
- Create: `rust/crates/ata-wayland/src/autotype.rs`
- Create: `rust/crates/ata-wayland/src/hotkey.rs`
- Modify: `rust/crates/ata-wayland/src/lib.rs`
- Test: `rust/crates/ata-wayland/src/autotype.rs`, `rust/crates/ata-wayland/src/hotkey.rs`

**Interfaces:**
- Consumes: `ata_core::{Combo, HotkeyEvent, HotkeyRegistrar, KeyCode, KeyStateTracker, OutputDispatcher}`, `crate::clipboard`, `crate::env`.
- Produces:
  - `pub struct WaylandOutputDispatcher` implementing `ata_core::OutputDispatcher`
  - `pub enum PasteStrategy { Wtype, Uinput }` and `pub fn select_paste_strategy(is_kde: bool, has_wtype: bool) -> PasteStrategy`
  - `pub fn evdev_code_to_keycode(code: u16) -> Option<KeyCode>`
  - `pub struct EvdevHotkeyBackend` + `EvdevHotkeyHandle` (implements `ata_core::HotkeyRegistrar`), with `pub fn start(self, shutdown: CancellationToken) -> (EvdevHotkeyHandle, mpsc::Receiver<HotkeyEvent>, JoinHandle<Result<(), String>>)`

- [ ] **Step 1: Write failing unit tests in `autotype.rs` and `hotkey.rs` (includes Review Focus #2 & #4)**

Tests:
1. `kde_plasma_bypasses_wtype_for_uinput`: `select_paste_strategy(true, true) == PasteStrategy::Uinput`; `select_paste_strategy(false, true) == PasteStrategy::Wtype`; `select_paste_strategy(false, false) == PasteStrategy::Uinput`.
2. `evdev_code_mapping_covers_modifiers_fkeys_escape_and_r`: verifies `KEY_LEFTCTRL(29)`/`KEY_RIGHTCTRL(97)` → `Ctrl`, `KEY_LEFTMETA(125)` → `Super`, `KEY_F9(67)` → `F9`, `KEY_ESC(1)` → `Escape`, `KEY_R(19)` → `R`, unknown code → `None`.
3. `evdev_dedup_suppresses_identical_event_within_2ms`: feeding two identical `(code=67, value=1)` events 500µs apart produces only one `KeyDown`; 5ms apart processes normally.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: FAIL.

- [ ] **Step 3: Implement `autotype.rs` and `hotkey.rs`**

- In `autotype.rs`: read prior clipboard (`wl-paste --no-newline`), write new text (`wl-copy` + `--primary` unless KDE Plasma), sleep 50ms, run `wtype -M shift -k Insert -m shift` (non-KDE) or open `/dev/uinput`, configure virtual keyboard (`UI_SET_EVBIT` `EV_KEY`, `UI_SET_KEYBIT` `KEY_LEFTSHIFT`/`KEY_INSERT`, `UI_DEV_SETUP`, `UI_DEV_CREATE`), wait 80ms, emit `Shift` down → 15ms → `Insert` down → 15ms → `Insert` up → 15ms → `Shift` up (with `EV_SYN`/`SYN_REPORT` after each), `UI_DEV_DESTROY`, sleep 300ms, restore prior clipboard if non-empty and different.
- In `hotkey.rs`: scan `/dev/input/event*`, probe `EVIOCGBIT(EV_KEY)` bit 14 (`KEY_BACKSPACE`) via `libc::ioctl` (optimistic on permission error), open `O_RDONLY | O_NONBLOCK` (NO `EVIOCGRAB`), wrap in `tokio::io::unix::AsyncFd`, read `libc::input_event`, run 2ms dedup + `KeyStateTracker`, and accept runtime `Register`/`Unregister` commands over an unbounded channel.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-wayland
git commit -m "feat(ata-wayland): implement wtype/uinput autotype and async evdev hotkeys"
```

---

### Task 7: `ata-wayland` Arch Linux Wayland Doctor

**Files:**
- Create: `rust/crates/ata-wayland/src/doctor.rs`
- Modify: `rust/crates/ata-wayland/src/lib.rs`
- Test: `rust/crates/ata-wayland/src/doctor.rs`

**Interfaces:**
- Consumes: `ata_core::config::{Config, has_plaintext_secrets, has_encrypted_secrets, key_file_path, load_config_raw}`, `crate::env`.
- Produces:
  - `pub enum Severity { Required, Warning }`
  - `pub struct Check { pub name: String, pub ok: bool, pub severity: Severity, pub detail: String, pub notes: Vec<String>, pub fix: String }`
  - `pub struct DoctorReport { pub info: Vec<String>, pub checks: Vec<Check> }` with `healthy(&self) -> bool`, `format_report(&self) -> String`
  - `pub fn run_doctor(cfg: &Config, config_path: Option<&Path>) -> DoctorReport`

- [ ] **Step 1: Write failing unit tests in `doctor.rs`**

Tests:
1. `report_healthy_fails_only_on_required_checks`: a failed `Warning` leaves `healthy() == true`; a failed `Required` makes `healthy() == false`.
2. `asr_check_validates_required_fields_for_all_12_types`: checks `doubao` (`app_key` + `access_key`), `openai-*`/`xiaomi-*` (`api_key`), `xfyun-rtasr-std` (`app_id` + `api_key`), and all other `xfyun-*` (`app_id` + `api_key` + `api_secret`).
3. `secret_encryption_check_flags_plaintext_and_loose_key_permissions`: temp config with plaintext secret yields warning; temp key with mode `0644` flags permission fix `chmod 600`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland doctor::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `doctor.rs`**

Check: Wayland session (`WAYLAND_DISPLAY`/`XDG_SESSION_TYPE`), `/dev/input/event*` readability & `input` group membership, `pw-record` or `arecord` (`sudo pacman -S pipewire-audio` / `alsa-utils`), `wl-copy` & `wl-paste` (`sudo pacman -S wl-clipboard`), `wtype` (`sudo pacman -S wtype`) or writable `/dev/uinput` (with Arch KDE Plasma udev rule guidance), on-disk secret encryption & `0600` key file, and ASR provider required fields.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-wayland
git commit -m "feat(ata-wayland): add Arch Linux Wayland environment doctor"
```

---

## Milestone 3: `ata-asr` All 12 ASR Providers

### Task 8: `ata-asr` Shared Utilities, Metadata Registry & OpenAI Providers (`openai-realtime`, `openai-whisper`)

**Files:**
- Create: `rust/crates/ata-asr/Cargo.toml`
- Create: `rust/crates/ata-asr/src/lib.rs`
- Create: `rust/crates/ata-asr/src/util.rs`
- Create: `rust/crates/ata-asr/src/openai_realtime.rs`
- Create: `rust/crates/ata-asr/src/openai_whisper.rs`
- Modify: `rust/Cargo.toml` (add `crates/ata-asr`)
- Test: `rust/crates/ata-asr/src/util.rs`, `openai_realtime.rs`, `openai_whisper.rs`

**Interfaces:**
- Consumes: `ata_core::{AsrClient, AsrCommon, AsrError, AsrRegistry, AsrResult, FieldDef, FieldType, ProviderMeta}`.
- Produces:
  - `pub fn encode_wav_16k_mono_s16le(pcm: &[u8]) -> Vec<u8>`
  - `pub fn resample_16k_to_24k_s16le(pcm: &[u8]) -> Vec<u8>`
  - `pub struct BuiltinAsrRegistry` implementing `ata_core::AsrRegistry` (registers `openai-realtime` and `openai-whisper` in this task, extended in Tasks 9–10).

- [ ] **Step 1: Write failing unit tests in `util.rs`, `openai_realtime.rs`, and `openai_whisper.rs`**

Tests:
1. `wav_encoder_writes_valid_44_byte_riff_header`: verifies `"RIFF"`, `"WAVE"`, `"fmt "`, PCM format 1, 1 channel, 16000 Hz, 16-bit, `"data"`, and exact payload size.
2. `resample_16k_to_24k_scales_sample_count_by_1_5x`: 320 bytes (160 samples @ 16kHz) → 480 bytes (240 samples @ 24kHz) with linear interpolation matching legacy `asr/openairealtime/util_test.go`.
3. `openai_whisper_endpoint_normalization`: respects custom `endpoint` / `base_url` (e.g. Ollama `http://localhost:11434/v1/audio/transcriptions`), defaults to `https://api.openai.com/v1/audio/transcriptions`, parses JSON `{"text": "..."}`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL.

- [ ] **Step 3: Implement `util.rs`, `openai_realtime.rs`, `openai_whisper.rs`, and `BuiltinAsrRegistry` in `lib.rs`**

Reference exact wire protocol, JSON messages, headers, and `ProviderMeta` fields from legacy `asr/openairealtime/client.go` and `asr/openaiwhisper/client.go`. Use `reqwest` (`rustls-tls`) and `tokio-tungstenite` (`rustls-tls-webpki-roots`).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/crates/ata-asr
git commit -m "feat(ata-asr): add shared audio utils, registry, and OpenAI providers"
```

---

### Task 9: `ata-asr` Doubao Binary WebSocket & Xiaomi MiMo Providers (`doubao`, `xiaomi-mimo-asr`, `xiaomi-mimo-asr-TokenPlan`)

**Files:**
- Create: `rust/crates/ata-asr/src/doubao.rs`
- Create: `rust/crates/ata-asr/src/mimo.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs` (register all 3 types)
- Test: `rust/crates/ata-asr/src/doubao.rs`, `rust/crates/ata-asr/src/mimo.rs`

**Interfaces:**
- Consumes: `ata_core::*`, `crate::util::encode_wav_16k_mono_s16le`.
- Produces: registered provider types `"doubao"`, `"xiaomi-mimo-asr"`, `"xiaomi-mimo-asr-TokenPlan"` with exact `ProviderMeta`.

- [ ] **Step 1: Write failing unit tests in `doubao.rs` and `mimo.rs`**

Tests:
1. `doubao_binary_frame_encode_and_parse_response`: round-trips 4-byte Volcengine header + sequence + gzipped JSON payload, builds hotword context JSON matching legacy `asr/doubao/hotwords_test.go`, and decodes server full-response frames (partial & final).
2. `mimo_builds_chat_completions_audio_payload_and_parses_response`: encodes WAV base64 into `input_audio` message payload, targets both standard and TokenPlan endpoints, extracts transcribed text matching legacy `asr/mimoasr/util_test.go`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL.

- [ ] **Step 3: Implement `doubao.rs` and `mimo.rs` and register in `lib.rs`**

Port exact binary WebSocket framing, gzip compression (`flate2`), Volcengine headers (`X-Api-App-Key`, `X-Api-Access-Key`, `X-Api-Resource-Id`, `X-Api-Connect-Id`), and Xiaomi MiMo request/response handling from legacy `asr/doubao/client.go` and `asr/mimoasr/client.go`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-asr
git commit -m "feat(ata-asr): implement Doubao and Xiaomi MiMo providers"
```

---

### Task 10: `ata-asr` All 7 iFlytek Providers (`xfyun-spark`, `xfyun-iat`, `xfyun-rtasr`, `xfyun-rtasr-std`, `xfyun-lfasr`, `xfyun-lfasr-llm`, `xfyun-lfasr-fast`)

**Files:**
- Create: `rust/crates/ata-asr/src/xfyun_common.rs`
- Create: `rust/crates/ata-asr/src/xfyun_spark.rs`
- Create: `rust/crates/ata-asr/src/xfyun_iat.rs`
- Create: `rust/crates/ata-asr/src/xfyun_rtasr.rs`
- Create: `rust/crates/ata-asr/src/xfyun_rtasr_std.rs`
- Create: `rust/crates/ata-asr/src/xfyun_lfasr.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs` (register all 7 types; verify total = 12 types)
- Test: `rust/crates/ata-asr/src/xfyun_common.rs`, `xfyun_rtasr.rs`, `xfyun_lfasr.rs`, `lib.rs`

**Interfaces:**
- Consumes: `ata_core::*`, `crate::util::encode_wav_16k_mono_s16le`.
- Produces: all 12 built-in provider types registered in `BuiltinAsrRegistry::new()`.

- [ ] **Step 1: Write failing unit tests for signing, `wpgs` dynamic correction, and 12-provider registry completeness**

Tests:
1. `xfyun_hmac_sha256_auth_url_matches_spec`: deterministic timestamp/host/path produces exact expected `authorization`, `date`, `host` query params.
2. `xfyun_wpgs_assembler_handles_apd_and_rpl_segments`: appending `sn=1,2` then replacing `rg=[1,2]` with `sn=3` produces exact corrected text (matching legacy `asr/xfyunspark/util_test.go`).
3. `xfyun_rtasr_and_lfasr_signatures_match_reference_vectors`: mirrors test vectors from legacy `asr/xfyunrtasr/sign_test.go` and `asr/xfyunlfasr/sign_test.go`.
4. `builtin_registry_exposes_all_12_provider_types`: asserts exact sorted list of all 12 provider IDs and non-empty `display_name` + `fields` metadata for each.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL.

- [ ] **Step 3: Implement `xfyun_common.rs` and the 5 iFlytek provider modules, registering all 7 types in `lib.rs`**

Port exact auth signing, WebSocket/HTTP payloads, polling loops, and metadata definitions from legacy `asr/xfyunspark/client.go`, `asr/xfyuniat/client.go`, `asr/xfyunrtasr/client.go`, `asr/xfyunrtasrstd/client.go`, and `asr/xfyunlfasr/client.go`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-asr
git commit -m "feat(ata-asr): implement all 7 iFlytek ASR providers"
```

---

## Milestone 4: Pure-Rust Wayland Overlay

### Task 11: `ata-wayland` Pure-Rust `zwlr_layer_shell_v1` Status Capsule Overlay

**Files:**
- Create: `rust/crates/ata-wayland/src/overlay.rs`
- Modify: `rust/crates/ata-wayland/Cargo.toml` (add `wayland-client`, `wayland-protocols-wlr`)
- Modify: `rust/crates/ata-wayland/src/lib.rs`
- Test: `rust/crates/ata-wayland/src/overlay.rs`

**Interfaces:**
- Consumes: `ata_core::{AppState, OverlayConfig, VoiceState, VoiceStatus}`.
- Produces:
  - `pub struct OverlayVisual { pub label: &'static str, pub rgb: (u8, u8, u8), pub visible: bool }`
  - `pub fn visual_for_status(state: VoiceState, idle_visible: bool) -> OverlayVisual`
  - `pub fn render_capsule_argb8888(buf: &mut [u8], w: u32, h: u32, label: &str, dot_rgb: (u8, u8, u8), scale: f64)`
  - `pub fn spawn_overlay_task(state: Arc<AppState>, shutdown: CancellationToken) -> tokio::task::JoinHandle<()>`

- [ ] **Step 1: Write failing unit tests in `overlay.rs` (includes Review Focus #4 graceful fallback)**

Tests:
1. `visual_for_status_maps_all_six_states`: verifies `Connecting`→`"CON"`, `Recording`→`"REC"`, `StoppingDelayed`→`"STP"`, `Stopping`→`"WAI"`, `Error`→`"ERR"`, `Idle`→`"IDL"` (visible only when `idle_visible == true`).
2. `render_capsule_argb8888_draws_transparent_corners_and_opaque_center`: corner `(0,0)` has alpha `0`, interior pill pixel has premultiplied dark background, status dot & glyph pixels are non-background.
3. `overlay_degrades_gracefully_without_wayland_display`: calling `connect_wayland_overlay` with unset/invalid `WAYLAND_DISPLAY` returns a typed unavailable error that `spawn_overlay_task` logs as a warning and exits cleanly without panicking.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland overlay::tests`
Expected: FAIL.

- [ ] **Step 3: Implement pure-Rust `zwlr_layer_shell_v1` overlay in `overlay.rs`**

Connect via `wayland_client::Connection::connect_to_env()`, bind `wl_compositor`, `wl_shm`, and `zwlr_layer_shell_v1` (return `OverlayUnavailable` if `zwlr_layer_shell_v1` is absent). Configure `Layer::Overlay`, namespace `"audio-talk-ai-overlay"`, `KeyboardInteractivity::None`, `exclusive_zone(0)`, empty `wl_region` input region, anchor & margins for all 6 positions (`top-left`, `top-center`, `top-right`, `bottom-left`, `bottom-center`, `bottom-right`), anonymous `memfd_create` + `mmap` `wl_shm_pool` ARGB8888 buffer, 5×7 bitmap glyphs + AA pill/dot renderer. Run the Wayland event loop on a dedicated OS thread fed by a channel driven from `AppState::status_rx()` and `AppState::config_rx()` (rebuilding surface on config reload).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-wayland
git commit -m "feat(ata-wayland): implement pure-Rust wlr-layer-shell status overlay"
```

---

## Milestone 5: `ata-ui` WebUI & History Store

### Task 12: `ata-ui` History Store & Axum Embedded WebUI Server

**Files:**
- Create: `rust/crates/ata-ui/Cargo.toml`
- Create: `rust/crates/ata-ui/src/lib.rs`
- Create: `rust/crates/ata-ui/src/history.rs`
- Create: `rust/crates/ata-ui/src/webui.rs`
- Create: `rust/crates/ata-ui/static/index.html`, `style.css`, `app.js`, `datepicker.js` (ported verbatim from `internal/webui/static/*`)
- Modify: `rust/Cargo.toml` (add `crates/ata-ui`)
- Test: `rust/crates/ata-ui/src/history.rs`, `rust/crates/ata-ui/src/webui.rs`

**Interfaces:**
- Consumes: `ata_core::{AppState, AsrRegistry, AudioRecorderFactory, Config, VoiceConfig, AsrProviderConfig, save_config, parse_hotkey, validate_voice_hotkey}`.
- Produces:
  - `pub struct HistoryEntry { pub id: u64, pub text: String, pub provider: String, pub duration_sec: f64, pub chars: usize, pub created_at: DateTime<Utc> }`
  - `pub struct HistoryStore` (`new(state_dir: &Path)`, `add`, `list`, `stats`, `delete_by_ids`, `delete_by_date_range`, `export_all`, `date_stats`, `trim_if_exceeds`)
  - `pub fn build_webui_router(ctx: WebUiContext) -> axum::Router`
  - `pub fn spawn_webui_server(ctx: WebUiContext, port: u16, shutdown: CancellationToken) -> tokio::task::JoinHandle<()>`

- [ ] **Step 1: Copy static SPA assets into `rust/crates/ata-ui/static/` and write failing unit/HTTP tests (includes Review Focus #5)**

Tests using `tower::ServiceExt::oneshot` on `build_webui_router`:
1. `history_store_crud_date_stats_and_json_compat`: adds entries, lists newest-first, deletes by IDs and date range, computes `YYYY -> MM -> [days]`, and reloads legacy `history.json` format.
2. `put_voice_config_preserves_existing_asr_providers`: `PUT /api/config/voice` updates `[voice]` without clearing `asr_providers`, persists encrypted config, and broadcasts updated `Config` on `AppState::config_rx()`.
3. `delete_default_provider_promotes_first_remaining`: `POST /api/providers` (2 providers) → `DELETE /api/providers/{first}` promotes second provider to `default = true`.
4. `delete_history_invalid_date_returns_400_without_modifying_store`: `DELETE /api/history` with `{"from":"bad","to":"2026-01-01"}` returns HTTP 400 and leaves stored items intact.
5. `validate_hotkey_and_provider_types_and_export_endpoints`: `GET /api/hotkey/validate?s=A` returns `{ok: false}`, `?s=F9` returns `{ok: true, combo: "F9"}`; `GET /api/provider-types` returns all 12 types; `GET /api/history/export?format=txt|json` sets `Content-Disposition` attachment headers.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-ui`
Expected: FAIL.

- [ ] **Step 3: Implement `history.rs` and `webui.rs`**

Wire all 14 REST routes matching legacy `internal/webui/handlers.go` plus `rust-embed` static serving for `/`. Subscribe a background task to `AppState::transcription_rx()` to append completed transcriptions into `HistoryStore`. Bind Axum listener on `127.0.0.1:<port>` with graceful shutdown via `CancellationToken`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-ui`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/crates/ata-ui
git commit -m "feat(ata-ui): add HistoryStore and Axum embedded WebUI"
```

---

## Milestone 6: TUI, CLI Binary, PTY Sessions & Final Verification

### Task 13: `ata-ui` Ratatui Interactive TUI

**Files:**
- Create: `rust/crates/ata-ui/src/tui.rs`
- Modify: `rust/crates/ata-ui/Cargo.toml` (add `ratatui`, `crossterm`)
- Modify: `rust/crates/ata-ui/src/lib.rs`
- Test: `rust/crates/ata-ui/src/tui.rs`

**Interfaces:**
- Consumes: `ata_core::{AppState, AsrRegistry, AudioRecorderFactory, Config, save_config, parse_hotkey, validate_voice_hotkey}`.
- Produces:
  - `pub enum TuiExitReason { Quit, Background, Detach }`
  - `pub struct TuiState` (pure testable UI model: cursor, fields, editing/capturing state, provider add/delete flow, log viewer, `handle_key(&mut self, key: KeyEvent) -> Option<TuiAction>`)
  - `pub async fn run_tui(state: Arc<AppState>, asr_registry: Arc<dyn AsrRegistry>, recorder_factory: Arc<dyn AudioRecorderFactory>, debug: bool, detach_mode: bool, config_path: Option<PathBuf>) -> std::io::Result<TuiExitReason>`

- [ ] **Step 1: Write failing unit tests for `TuiState` interaction flows**

Tests:
1. `tui_builds_dynamic_fields_from_provider_metadata`: selecting a provider populates its metadata fields with secret masking; entering add-provider preview shows required fields + confirm action.
2. `tui_hotkey_capture_rejects_plain_text_and_accepts_function_key`: pressing `A` in capture mode shows validation warning without mutating config; pressing `F9` updates `push_to_talk` and emits save action.
3. `tui_external_config_reload_updates_fields_cleanly`: receiving a new `Config` from WebUI updates `TuiState` fields without out-of-bounds cursor panic.
4. `tui_b_key_returns_background_or_detach_and_q_returns_quit`: verifies exit reasons in normal vs `detach_mode`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-ui tui::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `tui.rs`**

Render with `ratatui` on alternate screen (`crossterm` raw mode with RAII terminal-restore guard on exit/panic). Display header (platform `linux/wayland`, hotkey backend `evdev`, live voice state badge, stats sessions/chars/CPM), interactive config form (voice toggle, hotkey + capture mode, mode `toggle`/`hold`, audio device selector with `r` refresh, ASR provider selector/fields/add/delete, auto-submit, stop delay ms, hotwords, WebUI toggle/port), and live scrollable log panel fed from `AppState::log_rx()`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-ui`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-ui
git commit -m "feat(ata-ui): implement Ratatui interactive TUI"
```

---

### Task 14: `ata-cli` Binary Wiring, Single-Instance Lock, Config Watcher, `--install`, PTY Sessions & Full Verification

**Files:**
- Create: `rust/crates/ata-cli/Cargo.toml`
- Create: `rust/crates/ata-cli/src/main.rs`
- Create: `rust/crates/ata-cli/src/lock.rs`
- Create: `rust/crates/ata-cli/src/install.rs`
- Create: `rust/crates/ata-cli/src/session.rs`
- Modify: `rust/Cargo.toml` (add `crates/ata-cli`)
- Test: `rust/crates/ata-cli/src/lock.rs`, `rust/crates/ata-cli/src/session.rs`

**Interfaces:**
- Consumes: `ata_core`, `ata_wayland`, `ata_asr`, `ata_ui`.
- Produces: final `audio-talk-ai` binary supporting `--config`, `--no-tui`, `--doctor`, `--debug`, `--verbose`, `--install`, `--d`, `--di`, `--list`, `--detach <NAME|INDEX>`, plus internal `--server <SOCK>`, `--tui-direct`, `--detach-mode`.

- [ ] **Step 1: Write failing unit tests in `lock.rs` and `session.rs`**

Tests:
1. `single_instance_flock_blocks_second_acquire_and_releases_on_drop`: acquiring lock on temp path succeeds, second acquire returns `None`, dropping first guard allows re-acquire.
2. `session_meta_roundtrip_and_stale_socket_cleanup`: writes/reads `SessionMeta` JSON, removes unreachable stale `.sock` + `.json` files in temp session dir.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-cli`
Expected: FAIL.

- [ ] **Step 3: Implement `lock.rs`, `install.rs`, `session.rs`, and `main.rs`**

- `lock.rs`: non-blocking `flock(LOCK_EX | LOCK_NB)` on `$XDG_RUNTIME_DIR/audio-talk-ai.lock` (fallback `/tmp/audio-talk-ai.lock`) held via RAII `File`.
- `install.rs`: atomic temp-file copy + `0755` chmod + rename into `~/.local/bin/audio-talk-ai` with `PATH` hint.
- `session.rs`: Unix PTY server (`openpty` + `setsid` + Unix socket in `$XDG_RUNTIME_DIR/audio-talk-ai/`, multi-client output fan-out, SIGWINCH resize forwarding) and raw-terminal client attach (`Ctrl+]` or `b` detach when `AUDIO_TALK_DETACH=1`, interactive selection when multiple sessions exist), matching legacy `internal/session/{session,server,attach}.go`.
- `main.rs`: parse CLI via `clap`, handle `--server`/`--list`/`--detach`/`--install`/`--d`/`--di` early, acquire single-instance lock, initialize `tracing` (file-only `/tmp/audio-talk-ai.log` in TUI mode; stderr + file in `--no-tui` mode), load config + run safe `migrate_plaintext_secrets`, run `doctor` (exit cleanly on `--doctor`, exit 1 if required checks fail), start `notify` parent-dir config watcher, spawn `EvdevHotkeyBackend`, optionally register `cfg.debug.hotkeys` event logging when `--debug && cfg.debug.enabled && no_tui`, spawn `VoiceCoordinator`, `spawn_overlay_task`, `HistoryStore` + `spawn_webui_server` (if `web.enabled`), and run TUI or `--no-tui` daemon with clean `SIGINT`/`SIGTERM` shutdown.

- [ ] **Step 4: Run full workspace tests, clippy, and CLI smoke verification**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo build --manifest-path rust/Cargo.toml --release
./rust/target/release/audio-talk-ai --help
./rust/target/release/audio-talk-ai --doctor
```
Expected: All workspace tests PASS, zero clippy warnings, release binary builds cleanly, `--help` lists all flags, `--doctor` prints structured Arch Linux Wayland diagnostics.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/crates/ata-cli
git commit -m "feat(ata-cli): wire audio-talk-ai binary, config watcher, lock, and PTY sessions"
```
