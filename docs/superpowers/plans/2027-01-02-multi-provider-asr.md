# Koe v0.5.0 Multi-Provider ASR & Open Plugin Interface Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Expand Koe from Doubao-only to 7 built-in ASR provider presets (`doubao`, `moss`, `xiaomi-mimo-asr`, `xiaomi-mimo-asr-TokenPlan`, `openai-whisper`, `openai-realtime`, `custom-command`) backed by 3 reusable protocol engines, a public NDJSON external command protocol, per-provider encrypted config slots, and a GNOME 51 Settings-style「语音引擎」page.

**Architecture:** `ata-core` introduces provider-agnostic resolution (`resolve_active_asr_provider` / `upsert_asr_provider`), typed plaintext config fields plus encrypted `extra_env`, and batch-friendly `VoiceCoordinator` timeouts while reusing `VoiceState::Stopping` for zero GNOME Shell extension / D-Bus breakage. `ata-asr` adds shared WAV/resampling/tag-stripping helpers and 4 new modules (`openai_audio`, `mimo`, `openai_realtime`, `custom_command`) wired into `BuiltinAsrRegistry` and a unified `test_provider_connection` entry point, tested entirely against local loopback mock HTTP/WS servers and temp subprocess scripts. `ata-wayland` and `ata-app` upgrade diagnostics and the「语音引擎」UI while preserving 100% backward compatibility with existing Doubao configs.

**Tech Stack:** Rust Edition 2024, Tokio, `reqwest` (`rustls-tls-webpki-roots`, `json`, `stream`, `multipart`), `tokio-tungstenite` (`rustls-tls-webpki-roots`), GTK4 + Libadwaita, AES-256-GCM (`aes-gcm`), pure `rustls` (zero OpenSSL, zero GTK3).

**Spec:** [docs/superpowers/specs/2027-01-02-multi-provider-asr-design.md](../specs/2027-01-02-multi-provider-asr-design.md)

## Global Constraints

- Fedora Linux 44–45 (GNOME 50/51 Wayland), Rust Edition 2024, zero `libssl`/`libcrypto`/`libgtk-3` dynamic dependencies.
- Zero emojis in GTK4/Libadwaita UI strings (Adwaita symbolic icons only).
- 100% backward compatibility with existing `config.toml` (legacy `[voice]` `app_key`/`access_key`, existing `[[asr_providers]]` Doubao entries, hand-written `endpoint = "..."`, and encrypt-all `AsrProviderConfig.extra`).
- Zero breaking changes to `VoiceState`, D-Bus `org.silverkurali.Koe.Shell`, or `packaging/gnome-extension/koe@silverkurali.org/extension.js`.
- Every adapter must be deterministically tested in `cargo test` without external network calls or paid API keys.

## Review Focus

1. **Quoted paths and spaces in `custom-command` (`command = "/home/my user/bin/asr.py --flag \"a b\" {wav}"`)**: Must split arguments safely without invoking `sh -c` (preventing shell injection) while preserving quoted arguments and expanding `{wav}` even inside an argument token. Covered in Task 6.
2. **Oversized recording or oversized plugin stdout**: A 20-minute recording on a batch HTTP provider (>32 MiB PCM) or a misbehaving external plugin printing unbounded stdout (>1 MiB) must fail cleanly with `AsrError::Protocol` instead of OOMing Koe. Covered in Tasks 3 & 6.
3. **Invalid or malformed `extra_env` lines and non-UTF-8 / HTTP non-JSON error bodies**: Blank lines, `#` comments, lines missing `=`, or HTML 502 gateway error pages from reverse proxies must never panic and must produce bounded, UTF-8-safe error summaries. Covered in Tasks 3, 4 & 6.
4. **Switching active provider in UI without wiping Doubao keys or leaving multiple `default = true` entries**: Upserting `moss` or `xiaomi-mimo-asr` with `set_default = true` must clear `default` on `doubao` while keeping `doubao`'s encrypted credentials intact and restoring them verbatim when switching back. Covered in Tasks 1 & 7.
5. **Canceling (`Esc`) an in-flight batch upload or hanging `custom-command` subprocess**: Canceling during `VoiceState::Stopping` must abort the HTTP task / kill the child process (`kill_on_drop(true)` + explicit `close()`) and return `VoiceState::Idle` cleanly with zero leaked zombie processes and zero late auto-submit. Covered in Tasks 2 & 6.

---

## File Map

| File | Action | Responsibility |
| --- | --- | --- |
| `rust/Cargo.toml` | Modify | Add `"multipart"` feature to workspace `reqwest` dependency |
| `rust/crates/ata-core/src/lib.rs` | Modify | Extend `ProviderMeta` with `is_streaming: bool` and `verification_badge: String` |
| `rust/crates/ata-core/src/config.rs` | Modify | Typed plaintext provider fields, `endpoint` alias on `base_url`, encrypted `extra_env`, `resolve_active_asr_provider`, `upsert_asr_provider`, `to_cfg_map` updates |
| `rust/crates/ata-core/src/voice.rs` | Modify | Provider-agnostic `resolve_active_asr_provider()`, streaming vs batch `wait_final` timeout, batch `Stopping` cancellation tests |
| `rust/crates/ata-asr/src/wav.rs` | Create | `pcm16_to_wav`, `MAX_BATCH_PCM_BYTES`, `resample_pcm16_16k_to_24k`, `normalize_iso639_lang`, `strip_diarization_and_timestamps`, `silent_test_wav` |
| `rust/crates/ata-asr/src/openai_audio.rs` | Create | `moss` + `openai-whisper` multipart HTTP engine & `test_openai_audio_connection` |
| `rust/crates/ata-asr/src/mimo.rs` | Create | `xiaomi-mimo-asr` + `xiaomi-mimo-asr-TokenPlan` chat `input_audio` HTTP engine & `test_mimo_connection` |
| `rust/crates/ata-asr/src/openai_realtime.rs` | Create | `openai-realtime` WebSocket streaming engine (16k→24k) & `test_openai_realtime_connection` |
| `rust/crates/ata-asr/src/custom_command.rs` | Create | Public Koe External ASR Protocol v1 (`wav_file` + `pcm_stream`, NDJSON + plain-text fallback) & `test_custom_command_connection` |
| `rust/crates/ata-asr/src/doubao.rs` | Modify | Populate new `ProviderMeta` fields (`is_streaming: true`, `verification_badge`) |
| `rust/crates/ata-asr/src/lib.rs` | Modify | Register all 7 providers in `BuiltinAsrRegistry` + unified `test_provider_connection(&AsrProviderConfig)` |
| `rust/crates/ata-wayland/src/doctor.rs` | Modify | Provider-aware `check_asr_config` validating active provider credentials/command |
| `rust/crates/ata-app/src/viewmodel.rs` | Modify | `AsrEngineForm` + `apply_asr_provider_patch` for all 7 provider slots |
| `rust/crates/ata-app/src/page_asr.rs` | Create | GNOME 51 Settings-style「语音引擎」page replacing `page_doubao.rs` |
| `rust/crates/ata-app/src/page_doubao.rs` | Delete | Replaced by `page_asr.rs` |
| `rust/crates/ata-app/src/lib.rs`, `window.rs`, `search_index.rs` | Modify | Wire `AsrPage`, rename sidebar row to「语音引擎」, update `Ctrl+F` search index |
| `docs/CUSTOM_ASR_PROTOCOL.md` | Create | Public Koe External ASR Protocol v1 specification + Python/Bash templates |
| `config.toml.example`, `README.md`, `README.en.md` | Modify | Document all 7 ASR engines and custom plugin protocol |

---

### Task 1: Core Multi-Provider Config, Typed Fields & ProviderMeta (`ata-core`)

**Files:**
- Modify: `rust/crates/ata-core/src/lib.rs:95-115`
- Modify: `rust/crates/ata-core/src/config.rs:105-520`
- Modify: `rust/crates/ata-asr/src/doubao.rs` (update `meta()` struct literal for new `ProviderMeta` fields)

**Interfaces:**
- Produces in `ata-core`:
  - `ProviderMeta { pub display_name: String, pub fields: Vec<FieldDef>, pub is_streaming: bool, pub verification_badge: String }`
  - New typed fields on `AsrProviderConfig`:
    - `#[serde(default, alias = "endpoint", skip_serializing_if = "String::is_empty")] pub base_url: String`
    - `#[serde(default, skip_serializing_if = "Option::is_none")] pub strip_diarization_tags: Option<bool>`
    - `#[serde(default, skip_serializing_if = "String::is_empty")] pub auth_header: String`
    - `#[serde(default, skip_serializing_if = "Option::is_none")] pub auth_prefix: Option<String>`
    - `#[serde(default, skip_serializing_if = "is_false")] pub allow_empty_key: bool`
    - `#[serde(default, skip_serializing_if = "String::is_empty")] pub command: String`
    - `#[serde(default, skip_serializing_if = "String::is_empty")] pub mode: String`
    - `#[serde(default, skip_serializing_if = "is_zero_u64")] pub timeout_ms: u64`
    - `#[serde(default, skip_serializing_if = "String::is_empty")] pub extra_env: String` (encrypted by `encrypt_secrets` / decrypted by `decrypt_secrets`)
  - `Config::resolve_active_asr_provider(&self) -> Option<AsrProviderConfig>`
  - `Config::upsert_asr_provider(&mut self, entry: AsrProviderConfig, set_default: bool)`
  - `AsrProviderConfig::to_cfg_map(&self) -> BTreeMap<String, String>` (includes all new typed fields + decrypted `extra_env`)

- [ ] **Step 1: Write failing unit tests in `rust/crates/ata-core/src/config.rs`**

Add tests:
1. `resolve_active_asr_provider_prefers_default_then_first_then_legacy_voice`: verifies `default = true` wins over earlier entries, first entry wins if none marked default, and legacy `[voice]` `app_key`/`access_key` still synthesizes `doubao`.
2. `upsert_asr_provider_preserves_siblings_and_toggles_single_default`: upserting `moss` with `set_default = true` clears `default` on `doubao`, keeps `doubao`'s credentials intact, and subsequent upsert of `doubao` restores `default = true` without duplicating entries.
3. `typed_non_secret_fields_stay_plaintext_while_extra_env_and_extra_encrypt`: saves/reloads a config containing `command`, `mode`, `timeout_ms`, `strip_diarization_tags`, `auth_header`, `auth_prefix`, `allow_empty_key`, `endpoint` alias, `api_key`, `extra_env`, and an arbitrary `extra` key; asserts non-secret fields remain plaintext in raw TOML, `endpoint` deserializes into `base_url`, and `api_key` + `extra_env` + `extra` values are encrypted with `enc:` and round-trip identically.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core config::tests --locked`
Expected: FAIL (missing methods/fields).

- [ ] **Step 3: Implement `ProviderMeta` extensions, `AsrProviderConfig` typed fields, `extra_env` encryption, `resolve_active_asr_provider`, and `upsert_asr_provider`**

Update `ata-core/src/lib.rs`, `ata-core/src/config.rs` (including `get()`, `set()`, `to_cfg_map()`, `encrypt_secrets()`, `decrypt_secrets()`, `has_plaintext_secrets()`, `has_encrypted_secrets()`), and `ata-asr/src/doubao.rs`'s `meta()`.

- [ ] **Step 4: Run workspace tests to verify green**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core -p ata-asr --locked`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-core/src/lib.rs rust/crates/ata-core/src/config.rs rust/crates/ata-asr/src/doubao.rs
git commit -m "feat(core): add provider-agnostic ASR config resolution, typed fields, and encrypted extra_env"
```

---

### Task 2: VoiceCoordinator Provider-Agnostic Dispatch & Batch Timeout/Cancel Hygiene (`ata-core`)

**Files:**
- Modify: `rust/crates/ata-core/src/voice.rs`

**Interfaces:**
- Consumes: `Config::resolve_active_asr_provider()`, `AsrRegistry::all_meta()` (`ProviderMeta::is_streaming`), `VoiceTimeouts`
- Produces:
  - `VoiceTimeouts { pub send_final: Duration, pub wait_final: Duration, pub wait_final_batch: Duration, pub close_client: Duration, pub error_hold: Duration }` (defaults: `wait_final = 15s`, `wait_final_batch = 35s`)
  - Provider-agnostic error message `"未配置语音引擎 (ASR)"` when no active provider exists.

- [ ] **Step 1: Write failing tests in `rust/crates/ata-core/src/voice.rs`**

Add tests:
1. `voice_coordinator_uses_active_non_doubao_provider_batch_flow`: configures `xiaomi-mimo-asr` as `default = true` alongside a `doubao` slot, runs a mock batch `AsrClient` (`is_streaming: false` in mock registry meta) that emits final text only after `send_audio(..., true)`, and asserts `Recording -> Stopping -> Idle` with text submitted and `doubao` not selected.
2. `voice_coordinator_cancels_inflight_batch_provider_on_escape`: triggers stop into `VoiceState::Stopping` with a slow mock batch `AsrClient`, sends `Esc`, asserts `close()` is called, state returns to `Idle`, and late final text is suppressed (zero auto-submit).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core voice::tests --locked`
Expected: FAIL (`resolve_doubao_provider` ignores `xiaomi-mimo-asr` and `wait_final_batch` missing).

- [ ] **Step 3: Update `VoiceCoordinator` in `rust/crates/ata-core/src/voice.rs`**

Replace `self.cfg.resolve_doubao_provider()` with `self.cfg.resolve_active_asr_provider()`. Look up `is_streaming` from `self.asr_registry.all_meta()` (treating `custom-command` with `mode == "pcm_stream"` as streaming) and select `wait_final` vs `wait_final_batch` in `finish_session`. Ensure `Esc` during `Stopping` cancels and calls `client.close()`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core --locked`
Expected: PASS (all existing + new coordinator tests).

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-core/src/voice.rs
git commit -m "feat(core): switch VoiceCoordinator to active ASR provider with batch timeout and cancel hygiene"
```

---

### Task 3: Shared Audio Utilities & `openai_audio` Engine (`moss` + `openai-whisper`) (`ata-asr`)

**Files:**
- Modify: `rust/Cargo.toml` (add `"multipart"` to `reqwest` features)
- Create: `rust/crates/ata-asr/src/wav.rs`
- Create: `rust/crates/ata-asr/src/openai_audio.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs` (expose modules)

**Interfaces:**
- Produces in `ata_asr::wav`:
  - `pub const MAX_BATCH_PCM_BYTES: usize = 32 * 1024 * 1024;`
  - `pub fn pcm16_to_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Result<Vec<u8>, AsrError>`
  - `pub fn silent_test_wav() -> Vec<u8>` (0.5s 16 kHz mono silence WAV)
  - `pub fn resample_pcm16_16k_to_24k(pcm: &[u8]) -> Vec<u8>`
  - `pub fn normalize_iso639_lang(lang: &str) -> String`
  - `pub fn strip_diarization_and_timestamps(text: &str) -> String`
  - `pub fn is_loopback_url(url: &str) -> bool`
  - `pub fn truncate_utf8(s: &str, max_chars: usize) -> String`
- Produces in `ata_asr::openai_audio`:
  - `pub const MOSS_DEFAULT_URL: &str = "https://api.mosi.cn/v1/audio/transcriptions";`
  - `pub const MOSS_DEFAULT_MODEL: &str = "moss-transcribe-diarize-pro";`
  - `pub const OPENAI_WHISPER_DEFAULT_URL: &str = "https://api.openai.com/v1/audio/transcriptions";`
  - `pub const OPENAI_WHISPER_DEFAULT_MODEL: &str = "whisper-1";`
  - `pub fn meta_moss() -> ProviderMeta`, `pub fn create_moss(common: AsrCommon, cfg: BTreeMap<String, String>) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub fn meta_openai_whisper() -> ProviderMeta`, `pub fn create_openai_whisper(...) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub async fn test_openai_audio_connection(provider_type: &str, cfg: &BTreeMap<String, String>) -> Result<String, AsrError>`

- [ ] **Step 1: Add `"multipart"` to `reqwest` in `rust/Cargo.toml` and write failing unit & mock-server tests in `wav.rs` and `openai_audio.rs`**

Tests to include:
1. `wav::tests::pcm16_to_wav_writes_valid_riff_header_and_rejects_oversize` (verifies `RIFF`/`WAVE`/`fmt `/`data` sizes and >32 MiB rejection).
2. `wav::tests::resample_16k_to_24k_preserves_length_silence_and_ramp`.
3. `wav::tests::strip_diarization_removes_moss_tags_but_preserves_code_brackets` (`"[S01] [0.11] 你好 arr[0] [INFO]"` → `"你好 arr[0] [INFO]"`).
4. `openai_audio::tests::moss_sends_multipart_wav_and_strips_speaker_tags` (loopback mock HTTP server asserts `Authorization: Bearer ...`, `model=moss-transcribe-diarize-pro`, `language=zh`, `prompt`, valid RIFF header in `file`, and stripped output).
5. `openai_audio::tests::whisper_allows_empty_key_on_localhost_and_custom_auth_header` + non-JSON HTML 502 error produces bounded UTF-8 `AsrError::Network`/`Protocol` without panicking.
6. `openai_audio::tests::test_connection_succeeds_on_empty_silence_200_and_reports_401`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL (modules/functions not implemented).

- [ ] **Step 3: Implement `wav.rs` and `openai_audio.rs`**

Implement shared `wav.rs` helpers and `openai_audio.rs` using `reqwest::Client` (pure `rustls`, 30s timeout), smart URL suffixing (`/v1` → `/v1/audio/transcriptions`), custom `auth_header`/`auth_prefix`, `CancellationToken` abort on `close()`, and JSON / plain-text / `verbose_json` response parsing.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-asr/src/wav.rs rust/crates/ata-asr/src/openai_audio.rs rust/crates/ata-asr/src/lib.rs
git commit -m "feat(asr): add shared WAV utilities and openai_audio engine for MOSS and OpenAI Whisper"
```

---

### Task 4: Xiaomi MiMo ASR Engine (`xiaomi-mimo-asr` + `xiaomi-mimo-asr-TokenPlan`) (`ata-asr`)

**Files:**
- Create: `rust/crates/ata-asr/src/mimo.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs`

**Interfaces:**
- Consumes: `ata_asr::wav::{pcm16_to_wav, silent_test_wav, is_loopback_url, truncate_utf8}`
- Produces in `ata_asr::mimo`:
  - `pub const MIMO_DEFAULT_URL: &str = "https://api.xiaomimimo.com/v1/chat/completions";`
  - `pub const MIMO_TOKEN_PLAN_URL: &str = "https://token-plan-cn.xiaomimimo.com/v1/chat/completions";`
  - `pub const MIMO_DEFAULT_MODEL: &str = "mimo-v2.5-asr";`
  - `pub fn meta_mimo() -> ProviderMeta`, `pub fn create_mimo(...) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub fn meta_mimo_token_plan() -> ProviderMeta`, `pub fn create_mimo_token_plan(...) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub async fn test_mimo_connection(provider_type: &str, cfg: &BTreeMap<String, String>) -> Result<String, AsrError>`

- [ ] **Step 1: Write failing unit & mock HTTP tests in `rust/crates/ata-asr/src/mimo.rs`**

Tests to include:
1. `mimo_sends_api_key_header_and_input_audio_with_asr_options`: loopback mock HTTP server asserts `api-key` header (no `Authorization` header by default), `model = "mimo-v2.5-asr"`, `messages[0].content[0].type == "input_audio"`, `data` starts with `"data:audio/wav;base64,"` decoding to valid RIFF WAV, `asr_options.language == "zh"`, `asr_options.hotwords == ["Koe", "Rust"]`, and returns trimmed `choices[0].message.content`.
2. `mimo_token_plan_uses_cn_endpoint_and_supports_base_url_normalization`: verifies `/v1` → `/v1/chat/completions` and custom `auth_header`/`auth_prefix` override.
3. `mimo_handles_non_200_html_body_and_empty_choices_cleanly` + `test_mimo_connection` 200/401 assertions.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr mimo`
Expected: FAIL.

- [ ] **Step 3: Implement `rust/crates/ata-asr/src/mimo.rs`**

Implement per spec §5.3.B (matching verified `audio-talk-ai/asr/mimoasr/client.go` with `CancellationToken` abort on `close()`, 30s request timeout, and UTF-8 safe error truncation).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr mimo`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-asr/src/mimo.rs rust/crates/ata-asr/src/lib.rs
git commit -m "feat(asr): add Xiaomi MiMo and Token Plan ASR adapters"
```

---

### Task 5: OpenAI Realtime WebSocket Streaming Engine (`openai-realtime`) (`ata-asr`)

**Files:**
- Create: `rust/crates/ata-asr/src/openai_realtime.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs`

**Interfaces:**
- Consumes: `ata_asr::wav::{resample_pcm16_16k_to_24k, normalize_iso639_lang}`
- Produces in `ata_asr::openai_realtime`:
  - `pub const OPENAI_REALTIME_DEFAULT_URL: &str = "wss://api.openai.com/v1/realtime?intent=transcription";`
  - `pub const OPENAI_REALTIME_DEFAULT_MODEL: &str = "gpt-4o-mini-transcribe";`
  - `pub fn meta() -> ProviderMeta`
  - `pub fn create(common: AsrCommon, cfg: BTreeMap<String, String>) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub async fn test_openai_realtime_connection(cfg: &BTreeMap<String, String>) -> Result<String, AsrError>`

- [ ] **Step 1: Write failing mock WebSocket tests in `rust/crates/ata-asr/src/openai_realtime.rs`**

Tests to include:
1. `realtime_url_normalization_appends_intent_transcription_and_preserves_custom_model_query`: asserts bare `wss://api.openai.com/v1/realtime` → `?intent=transcription` (`transcription_session.update`), while `ws://127.0.0.1:8080/v1/realtime?model=custom` keeps query and uses `session.update`.
2. `realtime_streams_resampled_audio_delivers_partial_deltas_and_final`: local `tokio-tungstenite` mock WS server verifies `Authorization: Bearer ...` + `OpenAI-Beta: realtime=v1`, receives `transcription_session.update`, verifies 16k→24k resampled PCM length in `input_audio_buffer.append`, receives `input_audio_buffer.commit`, pushes `delta` + `completed` frames, and asserts `results()` receives `is_final: false` then `is_final: true`.
3. `realtime_test_connection_detects_ok_and_error_frame`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr openai_realtime`
Expected: FAIL.

- [ ] **Step 3: Implement `rust/crates/ata-asr/src/openai_realtime.rs`**

Implement WebSocket client using `tokio-tungstenite` (pure `rustls`), `tokio::sync::broadcast`, clean close on `close()`, and `test_openai_realtime_connection` (~600 ms wait for session created/updated or immediate error frame).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr openai_realtime`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-asr/src/openai_realtime.rs rust/crates/ata-asr/src/lib.rs
git commit -m "feat(asr): add OpenAI Realtime WebSocket streaming adapter"
```

---

### Task 6: Public External Plugin Command Engine (`custom-command`), Unified Registry & Protocol Spec (`ata-asr`, `docs/`)

**Files:**
- Create: `rust/crates/ata-asr/src/custom_command.rs`
- Modify: `rust/crates/ata-asr/src/lib.rs` (register all 7 providers + unified `test_provider_connection`)
- Create: `docs/CUSTOM_ASR_PROTOCOL.md`

**Interfaces:**
- Consumes: `ata_asr::wav::{pcm16_to_wav, silent_test_wav, truncate_utf8}`
- Produces in `ata_asr::custom_command`:
  - `pub fn split_command_line(input: &str) -> Result<Vec<String>, AsrError>` (safe POSIX-style quote/escape tokenizer, zero `sh -c`)
  - `pub fn parse_extra_env(raw: &str) -> Vec<(String, String)>` (ignores blank lines, `#` comments, and malformed lines without `=`)
  - `pub fn meta() -> ProviderMeta`, `pub fn create(common: AsrCommon, cfg: BTreeMap<String, String>) -> Result<Arc<dyn AsrClient>, AsrError>`
  - `pub async fn test_custom_command_connection(cfg: &BTreeMap<String, String>) -> Result<String, AsrError>`
- Produces in `ata_asr`:
  - `BuiltinAsrRegistry` registering all 7 provider types: `doubao`, `moss`, `xiaomi-mimo-asr`, `xiaomi-mimo-asr-TokenPlan`, `openai-whisper`, `openai-realtime`, `custom-command`
  - `pub async fn test_provider_connection(provider: &AsrProviderConfig) -> Result<String, AsrError>`

- [ ] **Step 1: Write failing tests in `custom_command.rs` and `ata-asr/src/lib.rs`**

Tests to include:
1. `split_command_line_handles_quoted_paths_spaces_and_rejects_unclosed_quote` (verifies `"/home/my user/asr.py" --flag "a b" {wav}` splits into 4 exact tokens without shell execution).
2. `parse_extra_env_skips_comments_blanks_and_invalid_lines`.
3. `wav_file_mode_ndjson_and_plaintext_fallback_and_secret_env`: executes real temp Python/sh scripts checking `KOE_PROTOCOL_VERSION=1`, `KOE_AUDIO_WAV` exists & is `0600` (and removed after completion), `KOE_ASR_API_KEY` + `extra_env` received via env (not argv), NDJSON `{"type":"final","text":"..."}`, and plain-text stdout fallback.
4. `pcm_stream_mode_emits_live_partial_and_final_ndjson`.
5. `oversized_stdout_over_1mib_fails_cleanly_and_close_kills_hanging_child` (spawns `sleep 30`, calls `close()`, verifies fast return and child terminated).
6. `builtin_registry_exposes_all_seven_providers_and_metadata`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL.

- [ ] **Step 3: Implement `custom_command.rs`, update `ata-asr/src/lib.rs`, and write `docs/CUSTOM_ASR_PROTOCOL.md`**

Implement `custom_command.rs` with `tokio::process::Command` + `kill_on_drop(true)`, private `0600` temp WAV file with RAII cleanup, 1 MiB stdout read cap, 512-byte stderr capture, timeout clamping (`3000..=120000 ms`), and `KOE_TEST_MODE=1` test-connection probe. Register all 7 providers and `test_provider_connection` in `ata-asr/src/lib.rs`. Document the full protocol + Python and Bash starter templates in `docs/CUSTOM_ASR_PROTOCOL.md`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-asr/src/custom_command.rs rust/crates/ata-asr/src/lib.rs docs/CUSTOM_ASR_PROTOCOL.md
git commit -m "feat(asr): add public Koe External ASR Protocol v1 (custom-command) and 7-provider registry"
```

---

### Task 7: GNOME 51「语音引擎」UI, Diagnostics, Docs & Full Verification (`ata-app`, `ata-wayland`, docs)

**Files:**
- Modify: `rust/crates/ata-wayland/src/doctor.rs` (`check_asr_config` dynamic provider validation)
- Modify: `rust/crates/ata-app/src/viewmodel.rs` (`AsrEngineForm`, `apply_asr_provider_patch`, provider list helpers)
- Create: `rust/crates/ata-app/src/page_asr.rs`
- Delete: `rust/crates/ata-app/src/page_doubao.rs`
- Modify: `rust/crates/ata-app/src/lib.rs`, `rust/crates/ata-app/src/window.rs`, `rust/crates/ata-app/src/search_index.rs`
- Modify: `config.toml.example`, `README.md`, `README.en.md`

**Interfaces:**
- Consumes: `ata_asr::{BuiltinAsrRegistry, test_provider_connection}`, `Config::{resolve_active_asr_provider, upsert_asr_provider}`
- Produces:
  - `AsrEngineForm::from_config(cfg: &Config, provider_type: &str) -> Self`
  - `apply_asr_provider_patch(cfg: &Config, form: &AsrEngineForm) -> Result<Config, String>`
  - `AsrPage` with nav tag `"doubao"` (preserving deep-link/search tag compatibility) and sidebar title `"语音引擎"`

- [ ] **Step 1: Write failing tests in `doctor.rs`, `viewmodel.rs`, and `search_index.rs`**

Tests to include:
1. `doctor::tests::check_asr_config_validates_moss_mimo_localhost_whisper_and_custom_command`: checks Doubao, MOSS (with key & localhost empty key), MiMo (missing key warns, present key passes), and `custom-command` (missing command warns, valid executable passes).
2. `viewmodel::tests::asr_engine_form_switches_providers_and_preserves_doubao_credentials`: upserts `moss` as active default, asserts `doubao` secrets remain intact in `cfg.asr_providers`, switches back to `doubao`, and asserts original `app_key`/`access_key`/`resource_id` hydrate verbatim.
3. `search_index::tests::finds_moss_mimo_whisper_and_custom_plugin_entries`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland -p ata-app`
Expected: FAIL.

- [ ] **Step 3: Implement `doctor.rs`, `viewmodel.rs`, `page_asr.rs`, `window.rs`, `search_index.rs`, and docs updates**

- Update `doctor.rs` to inspect `cfg.resolve_active_asr_provider()` dynamically (zero stale `"语音与豆包 ASR"` text).
- Implement `page_asr.rs` (GNOME 51 Settings layout, 7-item `ComboRow`, honest streaming/batch + protocol banner, per-provider forms including `extra_env` multi-line editor for `custom-command`, unified async「测试连接」and「保存并设为当前引擎」with serialized config save + AES-256-GCM encryption, zero emojis).
- Wire `AsrPage` in `window.rs` (sidebar row label `"语音引擎"`) and update `search_index.rs`.
- Update `config.toml.example`, `README.md`, and `README.en.md` to document MOSS, Xiaomi MiMo, OpenAI Whisper/Realtime, and `docs/CUSTOM_ASR_PROTOCOL.md`.

- [ ] **Step 4: Run full workspace verification suite**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml --workspace --locked
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
appstreamcli validate --no-net packaging/rpm/org.silverkurali.Koe.metainfo.xml
```
Also run zero-emoji scan across `rust/crates/ata-app/src/` and clean `rust/target` after verification if local disk space should stay lean.
Expected: ALL tests pass, 0 clippy warnings, 0 emojis in `ata-app`, XML valid.

- [ ] **Step 5: Commit**

```bash
git add rust/ config.toml.example README.md README.en.md
git commit -m "feat(app): upgrade Doubao page to multi-provider ASR engine UI and provider-aware doctor"
```
