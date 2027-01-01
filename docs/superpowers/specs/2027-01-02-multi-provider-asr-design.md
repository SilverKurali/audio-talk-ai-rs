# Koe v0.5.0 Multi-Provider ASR & Open Plugin Interface Design

- **Date**: 2027-01-02
- **Target Version**: `v0.5.0`
- **Status**: Approved (Builder-Checked & User-Approved)
- **Reference Implementation**: `/home/silver/下载/audio-talk-ai/asr/` (`mimoasr`, `openaiwhisper`, `openairealtime`)

---

## 1. Intent & Why

Koe currently hard-wires its voice pipeline, doctor diagnostics, and UI exclusively to Volcengine Doubao Streaming ASR (`doubao`), even though `ata-core` already defines `AsrClient`, `AsrRegistry`, `FieldDef`, `ProviderMeta`, and the `[[asr_providers]]` TOML array.

The author wants to expand Koe beyond a single ASR vendor so users can choose **MOSS**, **Xiaomi MiMo**, any **OpenAI-compatible ASR service** (cloud or self-hosted), or **any arbitrary vendor via a public extension protocol** — while accounting for an important real-world constraint: the author does not hold paid API keys/plans for every third-party ASR vendor, so every new adapter must be grounded in verified specs/reference code, thoroughly tested locally against deterministic mock servers, and transparently surfaced in the UI with live "Test Connection" self-verification.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
1. **Multi-Provider Core**: Switch `VoiceCoordinator`, `Config`, `doctor.rs`, and the desktop UI from `resolve_doubao_provider()` to a provider-agnostic `resolve_active_asr_provider()` backed by `[[asr_providers]]`.
2. **First-Class Built-In Adapters & Presets**:
   - `doubao`: Existing Volcengine Doubao Streaming ASR 2.0/1.0 (real-time WebSocket, verified on live hardware, zero regressions).
   - `moss`: OpenMOSS / MOSI.AI (`https://api.mosi.cn/v1/audio/transcriptions`, default `moss-transcribe-diarize-pro`) + self-hosted OpenMOSS vLLM/SGLang (`MOSS-Transcribe-Diarize`), with optional speaker/timestamp tag stripping (`[S01]`, `[0.11]`).
   - `xiaomi-mimo-asr` & `xiaomi-mimo-asr-TokenPlan`: Ported directly from verified `audio-talk-ai/asr/mimoasr/client.go` (`https://api.xiaomimimo.com/v1/chat/completions` & `https://token-plan-cn.xiaomimimo.com/v1/chat/completions`, `api-key` header, `mimo-v2.5-asr`, `input_audio` Base64 WAV, `asr_options: { language, hotwords }`).
   - `openai-whisper`: Generic OpenAI-compatible `POST /v1/audio/transcriptions` (`multipart/form-data`) supporting custom `base_url`, `model`, optional `api_key` (for unauthenticated local `whisper.cpp` / `faster-whisper` / `vLLM`), and optional custom auth header override.
   - `openai-realtime`: Ported from verified `audio-talk-ai/asr/openairealtime/client.go` (`wss://api.openai.com/v1/realtime` or custom `wss://` endpoint, 16 kHz → 24 kHz linear PCM16 resampling, live partial transcript streaming into GNOME OSD capsule).
   - `custom-command`: Public **Koe External ASR Protocol v1** (NDJSON over stdio + WAV file or PCM stdin) allowing users/developers to plug in ANY vendor (iFlytek, Aliyun, Tencent, Baidu, FunASR, custom Python/Go/Rust/Shell scripts) without recompiling Koe.
3. **Per-Provider Saved Slots**: Switching the active engine in the UI preserves each provider's saved credentials and settings inside `[[asr_providers]]` (toggling `default = true` on the active slot), rather than overwriting Doubao credentials.
4. **Full Secret Protection**: Encrypt `api_key`, `api_secret`, `app_key`, `access_key`, and any sensitive custom header secret using existing AES-256-GCM (`enc:<base64>`) at rest.
5. **Deterministic Offline Verification**: Every adapter has complete unit + local loopback mock server (HTTP / WebSocket / subprocess) integration tests in `cargo test` requiring zero paid API keys or external internet access.

### Non-Goals
- Do **not** port all 6 legacy iFlytek (`xfyun*`) proprietary HMAC-signed adapters into `v0.5.0` (unverifiable without paid iFlytek accounts; users who want iFlytek can immediately connect via `custom-command` or add a focused adapter later).
- Do **not** add LLM post-processing / text polishing (`[llm]`) in this release (keep scope focused on ASR ingestion; Koe's zero-latency local tidier + Doubao `enable_ddc` remain intact).
- Do **not** introduce dynamic shared-library (`.so`) plugins (Rust has no stable ABI and native `.so` loading creates crash/security risks).

### Anti-Goals (Failure Conditions Even If Code Compiles)
- Breaking existing users' `config.toml` (including legacy `[voice]` `app_key`/`access_key` or existing `[[asr_providers]]` Doubao entries).
- Introducing `libssl`, `libcrypto`, or `libgtk-3` dynamic dependencies (strict pure-`rustls` + GTK4/Libadwaita policy).
- Leaking raw speaker/timestamp tags like `[S01] [0.12]` from MOSS directly into a user's code editor when tag-stripping is enabled.
- Leaving orphaned child processes when a `custom-command` ASR invocation is canceled (`Esc`) or times out.
- Using emojis in GTK4/Libadwaita UI strings.

---

## 3. Technical Constraints

1. **Platform & Runtime**: Fedora Linux 44–45 (GNOME 50/51 Wayland), Rust Edition 2024, pure `rustls` (`reqwest` with `rustls-tls-webpki-roots` + `multipart` feature, `tokio-tungstenite` with `rustls-tls-webpki-roots`), zero OpenSSL, zero GTK3.
2. **Existing `AsrClient` Contract**: `ata-core` defines `AsrClient` (`connect`, `send_audio`, `results`, `wait_final`, `last_text`, `close`). All new adapters (both streaming and batch-on-stop) MUST implement `AsrClient` cleanly so `VoiceCoordinator` does not need two parallel recording state machines.
3. **Audio Capture Format**: `PipeWireRecorder` streams 16 kHz, 16-bit signed little-endian mono PCM (`PCM16LE`). Batch HTTP adapters buffer PCM in memory (with a hard memory safety cap, e.g., 32 MiB ≈ ~17 minutes of 16 kHz mono PCM) and wrap it in a standard 44-byte RIFF/WAV header on `is_last == true`.
4. **Timeout Budgets**: Batch HTTP uploads + inference can take longer than WebSocket final frames (especially on long utterances or cold self-hosted models). `VoiceTimeouts` and batch adapter request timeouts must support clean waiting (default 30s HTTP request timeout, `VoiceTimeouts::wait_final` raised from 15s to 30s for batch providers or globally configurable).
5. **UI Standards**: GNOME 51 official Settings style (`adw::PreferencesGroup`, `adw::ComboRow`, `adw::PasswordEntryRow`, `adw::EntryRow`, `adw::SwitchRow`, Adwaita symbolic icons only, zero emojis).

---

## 4. Approaches Considered

### Approach 1: One Hardcoded Rust Adapter Per Cloud Vendor (Porting All of `audio-talk-ai`)
- **Sketch**: Port Doubao, OpenAI Whisper, OpenAI Realtime, MiMo, MOSS, plus all 6 iFlytek variants directly into `ata-asr`.
- **Trade-offs**: Huge code surface with vendor-specific HMAC/MD5 signing logic that the author cannot live-test against paid accounts; every new Chinese/global ASR vendor still requires a Koe release.

### Approach 2: Pure Generic HTTP / Plugin Only (No Named Presets)
- **Sketch**: Expose only raw `openai-whisper` and `custom-command` fields, asking users to look up URLs, headers (`api-key` vs `Authorization: Bearer`), and JSON schemas themselves.
- **Trade-offs**: Terrible out-of-the-box UX — Xiaomi MiMo's `api-key` header + `chat/completions` `input_audio` schema and MOSS's speaker-tag output would trip up almost every user.

### Approach 3 (Selected): 3 Universal Protocol Engines + Named Official Presets + Public External Command Protocol
- **Sketch**: Build three clean, reusable transport engines inside `ata-asr` (`openai_audio` multipart HTTP, `openai_chat_audio` JSON Base64 HTTP, `openai_realtime` WebSocket) plus `custom_command` (NDJSON stdio subprocess), and expose curated, pre-configured provider entries in `BuiltinAsrRegistry`:
  1. `doubao` (existing WebSocket streaming)
  2. `moss` (preset on `openai_audio` with MOSS defaults + diarization tag stripper)
  3. `xiaomi-mimo-asr` (preset on `openai_chat_audio` with `api-key` header + `asr_options`)
  4. `xiaomi-mimo-asr-TokenPlan` (preset on `openai_chat_audio` with CN Token Plan URL)
  5. `openai-whisper` (generic `openai_audio` with full custom URL/header/model)
  6. `openai-realtime` (generic WebSocket streaming with 16k→24k resampler)
  7. `custom-command` (public NDJSON external command adapter for any arbitrary vendor)
- **Why Selected**: Gives 1-click presets for MOSS and MiMo grounded in real specs/`audio-talk-ai`, immediately unlocks 90% of OpenAI-compatible cloud & self-hosted ASR services, provides an ABI-safe public interface for any proprietary vendor, and allows 100% deterministic local mock testing with zero paid keys.

---

## 5. Detailed Design

### 5.1 Core Config & Provider Resolution (`ata-core`)

1. **Provider Resolution & Upsert (`config.rs`)**:
   - Add `Config::resolve_active_asr_provider(&self) -> Option<AsrProviderConfig>`:
     1. Return the first `AsrProviderConfig` in `self.asr_providers` where `default == true` (and `provider_type` non-empty);
     2. Otherwise, if `self.asr_providers` is non-empty, return the first entry;
     3. Otherwise, fall back to legacy `[voice]` `app_key`/`access_key` as a synthesized `doubao` entry (100% backward compatible).
   - Keep `resolve_doubao_provider()` for Doubao-specific helpers/migrations.
   - Add `Config::upsert_asr_provider(&mut self, entry: AsrProviderConfig, set_default: bool)`:
     - **Design call (single UI slot per `provider_type`)**: Match the existing entry by `provider_type` (preferring one with `default == true` if multiple hand-edited entries of the same `provider_type` exist) and update it in place, preserving all other entries in `[[asr_providers]]` untouched. When `set_default == true`, clear `default = false` on all other entries and set `default = true` on this entry.
   - **Backward-compatible `endpoint` alias**: Add `#[serde(default, alias = "endpoint", skip_serializing_if = "String::is_empty")]` on `AsrProviderConfig::base_url` so hand-written `endpoint = "..."` TOML lines deserialize cleanly into plaintext `base_url` (never landing in encrypted `extra`).

2. **Typed Non-Secret Fields & Secret Encryption (`config.rs`)**:
   - **Design call (preserve encrypt-all `extra`)**: Keep `AsrProviderConfig::extra` strictly encrypt-all so every existing `config.rs` encryption test and `doctor.rs` `check_secret_encryption` invariant remains 100% intact.
   - Promote all new non-secret provider fields to explicit typed plaintext fields on `AsrProviderConfig` (with `#[serde(default, skip_serializing_if = "...")]`):
     - `strip_diarization_tags: Option<bool>` (defaults to `true` for `moss`, `false` otherwise)
     - `auth_header: String` (optional header name override, e.g., `"api-key"`, `"X-Api-Key"`)
     - `auth_prefix: Option<String>` (optional prefix override, e.g., `Some("")` for raw key or `Some("Bearer ")`)
     - `allow_empty_key: bool` (explicit opt-in for unauthenticated non-loopback endpoints)
     - `command: String` (executable + args for `custom-command`)
     - `mode: String` (`"wav_file"` or `"pcm_stream"` for `custom-command`)
     - `timeout_ms: u64` (`0` = adapter default 30000 ms; clamped `3000..=120000`)
   - Add an explicit encrypted field `extra_env: String` (`KEY=VALUE` lines passed to `custom-command` child processes) and include `extra_env` alongside `app_key`, `access_key`, `api_key`, and `api_secret` in `encrypt_secrets` / `decrypt_secrets` / `has_plaintext_secrets` / `has_encrypted_secrets`.
   - Loopback URLs (`localhost`, `127.0.0.1`, `[::1]`) permit empty `api_key` (no auth header sent); non-loopback HTTPS endpoints require `api_key` unless `allow_empty_key == true`.

3. **Provider Metadata Extensions (`ata-core/src/lib.rs`)**:
   - Extend `ProviderMeta` with:
     - `is_streaming: bool` (true for `doubao` and `openai-realtime`; false for batch HTTP adapters; false by default for `custom-command` unless `mode == "pcm_stream"`)
     - `verification_badge: String` (e.g., `"真机实测 · 实时流式"` for Doubao; `"按官方协议实现 · 录完转写"` for MOSS / MiMo / Whisper; `"通用流式协议"` for OpenAI Realtime; `"公开插件协议"` for External Command)

4. **Coordinator & Batch UX (`ata-core/src/voice.rs`)**:
   - Replace `self.cfg.resolve_doubao_provider()` at recording start with `self.cfg.resolve_active_asr_provider()`.
   - **Design call (zero GNOME Shell extension / D-Bus breaking changes)**: Reuse the existing `VoiceState::Stopping` state for batch inference — `page_voice.rs`, `tray.rs`, `dbus_shell.rs`, and `packaging/gnome-extension/koe@silverkurali.org/extension.js` ALREADY render `Stopping` as `"识别中"` / `"正在识别…"` and render `Recording` (with empty partial text) as the pulsing `"正在聆听…"` capsule. No `VoiceState` enum break, no D-Bus signature change, and no mandatory GNOME logout/reload on upgrade.
   - Increase `VoiceTimeouts::wait_final` to `Duration::from_secs(35)` for non-streaming / `custom-command` providers (retaining 15s for real-time streaming providers) so batch uploads never prematurely time out.
   - `Esc` during `Stopping` cancels the session cleanly (dropping/aborting the in-flight HTTP request or killing the `custom-command` child process).
   - For all providers, final text continues to flow through Koe's existing local `tidy_transcription()` (when `voice.tidy_text` is enabled) and double-layer clipboard anti-pollution guard.

---

### 5.2 Shared Audio Utilities (`ata-asr/src/wav.rs`)

Create a focused shared module `ata-asr/src/wav.rs`:
- `pcm16_to_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Vec<u8>`: Generates a standard 44-byte RIFF/WAVE PCM16LE header + payload (capped at `MAX_BATCH_PCM_BYTES = 32 * 1024 * 1024`, returning `AsrError::Protocol` if exceeded).
- `resample_pcm16_16k_to_24k(pcm: &[u8]) -> Vec<u8>`: Linear interpolation upsampler ported from `audio-talk-ai/asr/openairealtime/client.go` with unit tests verifying length, silence preservation, and sine-wave monotonicity.
- `normalize_iso639_lang(lang: &str) -> &str`: Maps `"zh-CN"` → `"zh"`, `"en-US"` → `"en"`, `"ja-JP"` → `"ja"`, empty → `"auto"` / `"zh"` per adapter rules.
- `strip_diarization_and_timestamps(text: &str) -> String`: Strips leading/inline MOSS speaker & timestamp markers such as `[S01]`, `[S02]:`, `[0.11]`, `[00:01.20 - 00:04.50]` cleanly while preserving normal brackets in code/text (e.g., `arr[0]`, `[INFO]`). Covered by thorough unit tests.

---

### 5.3 ASR Protocol Engines & Providers (`ata-asr`)

> **Cargo dependency note**: Add `"multipart"` to `reqwest` features in `rust/Cargo.toml` (pure Rust, zero OpenSSL).

#### A. `openai_audio.rs` (powers `moss` and `openai-whisper`)
- **Endpoint**:
  - `moss` default: `https://api.mosi.cn/v1/audio/transcriptions` (default model: `moss-transcribe-diarize-pro`)
  - `openai-whisper` default: `https://api.openai.com/v1/audio/transcriptions` (default model: `whisper-1`)
  - User-supplied `base_url`: smart normalization — if the user enters a base URL like `https://api.mosi.cn/v1` or `http://localhost:8000/v1`, automatically append `/audio/transcriptions`; if it already ends with `/audio/transcriptions` (or a custom path explicitly ending in a non-`/v1` path), use it verbatim!
- **Auth**:
  - Default header `Authorization: Bearer <api_key>`.
  - Optional `extra["auth_header"]` (e.g. `api-key`) and `extra["auth_prefix"]` (default `Bearer `, empty for raw token) so non-standard HTTP gateways work without code changes.
  - Loopback URLs (`localhost`, `127.0.0.1`, `[::1]`) permit empty `api_key` (no auth header sent).
- **Request**: `multipart/form-data` with:
  - `model`: configured model name
  - `language`: normalized ISO-639-1 code (omitted if `"auto"`)
  - `prompt`: comma-joined `common.hotwords` (capped cleanly if huge, e.g., first 64 hotwords + optional `context_prompt` excerpt so Whisper's ~224-token prompt limit isn't overflowed)
  - `response_format`: `"json"`
  - `file`: `audio.wav` (`audio/wav`)
- **Response Parsing**:
  - Parse `{"text": "..."}` (also gracefully accept plain-text response if a custom server ignores `response_format=json`, or `verbose_json` with `text` / `segments[].text`).
  - When `strip_diarization_tags` is enabled (default `true` for `moss`, `false` for `openai-whisper`), run `strip_diarization_and_timestamps()`.
- **Test Connection (`test_openai_audio_connection`)**:
  - Sends a tiny 0.5-second 16 kHz silent WAV (`~16 KB`) to the configured endpoint with 10s timeout.
  - HTTP 200 (even if recognized text is empty for silence) → **Connection OK**; HTTP 401/403 → explicit **Auth Error**; HTTP 404 → explicit **Endpoint/Model Not Found**; network/TLS error → actionable error message.

#### B. `mimo.rs` (powers `xiaomi-mimo-asr` and `xiaomi-mimo-asr-TokenPlan`)
- Ported directly from verified `audio-talk-ai/asr/mimoasr/client.go`:
  - `xiaomi-mimo-asr` default endpoint: `https://api.xiaomimimo.com/v1/chat/completions`
  - `xiaomi-mimo-asr-TokenPlan` default endpoint: `https://token-plan-cn.xiaomimimo.com/v1/chat/completions`
  - Smart `base_url` normalization: if user enters `https://.../v1`, append `/chat/completions`; otherwise use as-is.
  - Default model: `mimo-v2.5-asr`.
  - Auth header: **`api-key: <api_key>`** (with optional `extra["auth_header"]` override, e.g. `Authorization` + `Bearer ` if a user routes through a generic OpenAI chat-audio gateway like Qwen/Gemini proxy!).
  - JSON payload:
    ```json
    {
      "model": "mimo-v2.5-asr",
      "messages": [
        {
          "role": "user",
          "content": [
            {
              "type": "input_audio",
              "input_audio": {
                "data": "data:audio/wav;base64,<BASE64>",
                "format": "wav"
              }
            }
          ]
        }
      ],
      "asr_options": {
        "language": "zh",
        "hotwords": ["Koe", "Libadwaita"]
      }
    }
    ```
  - Optional `context_prompt` / user text prompt support when configured for generic chat-audio proxies (omitted by default for native MiMo to match verified `audio-talk-ai` behavior).
  - Response parsing: `choices[0].message.content` trimmed; clear HTTP error snippet (truncated to 240 chars) on non-200.
  - **Test Connection (`test_mimo_connection`)**: Sends a 0.5-second silent WAV request; HTTP 200 → **Connection OK** (including empty-silence recognition); HTTP 401/403/4xx → clear diagnostic message.

#### C. `openai_realtime.rs` (powers `openai-realtime`)
- Combines `audio-talk-ai/asr/openairealtime/client.go` audio resampling/event handling with OpenAI's live **Realtime Transcription Session** wire format:
  - Default URL: `wss://api.openai.com/v1/realtime?intent=transcription` (overridable via `base_url`; if a user enters bare `wss://api.openai.com/v1/realtime` without query params, automatically append `?intent=transcription`; if a custom URL already includes query params such as `?model=...`, preserve them verbatim).
  - Default model: `gpt-4o-mini-transcribe`.
  - WebSocket headers: `Authorization: Bearer <api_key>`, `OpenAI-Beta: realtime=v1`.
  - On `connect()`: dial via `tokio-tungstenite` (pure `rustls`), send `transcription_session.update` (or `session.update` when the URL explicitly contains `model=` rather than `intent=transcription`) with `input_audio_format: "pcm16"`, `input_audio_transcription: { model, language, prompt }`, `turn_detection: null`.
  - On `send_audio(pcm, is_last)`: resample 16 kHz → 24 kHz PCM16, base64-encode and send `input_audio_buffer.append`; when `is_last == true`, send `input_audio_buffer.commit`.
  - Receive loop handles `conversation.item.input_audio_transcription.delta` (`is_final: false`, live OSD capsule preview!), `.completed` (`is_final: true`), and `error`.
  - **Test Connection**: Performs WebSocket handshake + session-update frame, waits briefly (~600 ms) for `transcription_session.created` / `session.created` / `*.updated` (or immediate `error` frame), then cleanly closes.

#### D. `custom_command.rs` (powers `custom-command` — Public **Koe External ASR Protocol v1**)
- Lets any user integrate ANY ASR vendor (iFlytek, Aliyun, Tencent, Baidu, local FunASR/Paraformer/SenseVoice Python script, etc.) with a simple executable or script!
- **Configuration Fields**:
  - `command` (required): Absolute path or executable name + optional arguments (parsed safely via shell-words splitting, NO `sh -c` injection!).
  - `mode` (`Select`):
    - `"wav_file"` (default, simplest — 20 lines of Python!): Koe writes the recorded 16 kHz mono WAV to a private `0600` temp file (auto-deleted after exit), passes path via `KOE_AUDIO_WAV` env var (and replaces `{wav}` placeholder in args if present), and reads stdout.
    - `"pcm_stream"` (advanced streaming): Koe spawns the command at `connect()`, streams raw 16 kHz PCM16LE bytes to its `stdin`, closes `stdin` on `is_last == true`, and streams NDJSON results live from `stdout` into the GNOME OSD capsule!
  - `api_key` (optional secret): Encrypted at rest in `config.toml`, decrypted in memory and passed to the child process strictly via `KOE_ASR_API_KEY` env var (never on the command line where `ps` could see it!).
  - `extra_env` (optional `KEY=VALUE` lines, e.g., `APP_ID=...`): Passed to child env.
  - `timeout_ms` (optional, default `30000`, clamped `3000..=120000`).
- **Standardized Metadata Environment Variables**:
  - `KOE_PROTOCOL_VERSION=1`
  - `KOE_AUDIO_FORMAT=pcm_s16le` / `KOE_SAMPLE_RATE=16000` / `KOE_CHANNELS=1`
  - `KOE_LANGUAGE` (e.g., `zh-CN`)
  - `KOE_HOTWORDS_JSON` (JSON array string)
  - `KOE_CONTEXT_PROMPT` (domain prompt string)
  - `KOE_TEST_MODE=1` (set only during "Test Connection")
- **Stdout Output Protocol (NDJSON — plus plain-text fallback!)**:
  - Each line of `stdout` is parsed as JSON if it starts with `{`:
    - `{"type": "partial", "text": "..."}` → updates live GNOME OSD capsule (`is_final: false`)
    - `{"type": "final", "text": "..."}` → completes transcription (`is_final: true`)
    - `{"type": "error", "message": "..."}` → surfaces user-readable `AsrError::Protocol`
  - **Ergonomic plain-text fallback**: In `wav_file` mode, if the script simply prints plain recognized text to `stdout` and exits with code `0` (not JSON), Koe treats the trimmed `stdout` as the `final` transcript! That means even a 1-line `whisper-cli -f "$KOE_AUDIO_WAV"` wrapper works out of the box!
- **Process Hygiene & Security**:
  - `kill_on_drop(true)` + explicit kill on cancellation/timeout so no zombie processes ever remain.
  - Stdout capped at 1 MiB, stderr captured (truncated to 512 bytes) for error reporting.
  - Full specification + working Python & Bash example templates published in `docs/CUSTOM_ASR_PROTOCOL.md`.

---

### 5.4 Desktop UI & Diagnostics (`ata-app` & `ata-wayland`)

1. **Sidebar & Page Upgrade (`page_asr.rs` replacing `page_doubao.rs`)**:
   - Sidebar item #6: rename label from **「豆包 ASR」** to **「语音引擎」** (keeps `audio-input-microphone` / `network-server-symbolic` icon, updates `search_index.rs` keywords to match `豆包`, `doubao`, `moss`, `mimo`, `小米`, `whisper`, `openai`, `自定义`, `插件`, `asr`, `语音引擎`).
   - Top `adw::PreferencesGroup` (**「当前语音引擎」**):
     - `adw::ComboRow` **「服务商」**:
       1. `豆包流式 ASR（实时流式 · 已实机验证）` (`doubao`)
       2. `MOSS 语音转写（录完转写 · 支持云端 / 自建 vLLM）` (`moss`)
       3. `小米 MiMo ASR（标准节点 · 录完转写）` (`xiaomi-mimo-asr`)
       4. `小米 MiMo ASR（Token Plan 国内节点）` (`xiaomi-mimo-asr-TokenPlan`)
       5. `通用 OpenAI 音频接口（/v1/audio/transcriptions）` (`openai-whisper`)
       6. `OpenAI Realtime（实时流式 WebSocket）` (`openai-realtime`)
       7. `外部插件命令（自定义任意厂商 / 本地脚本）` (`custom-command`)
     - Subtle info banner (`adw::ActionRow` or caption) clearly indicating:
       - Streaming vs Batch behavior (whether OSD shows live partial text or recording timer);
       - For non-Doubao presets, an honest note that it follows the vendor's published protocol and recommends clicking **「测试连接」** after entering credentials.
   - Dynamic Form Groups below (swapped via `gtk4::Stack` or rebuilt cleanly on selector change, loading that provider's own saved slot from `[[asr_providers]]` so switching never wipes another provider's keys!):
     - **Doubao**: preserves the exact existing UI (`App Key`, `Access Key`, `API Key`, `服务版本预设`, `Resource ID`).
     - **MOSS**: `API Key` (`PasswordEntryRow`), `Base URL` (default `https://api.mosi.cn/v1/audio/transcriptions`), `模型名` (default `moss-transcribe-diarize-pro`), `自动清理说话人与时间戳标记` (`SwitchRow`, default ON).
     - **小米 MiMo / Token Plan**: `API Key` (`PasswordEntryRow`), `模型名` (default `mimo-v2.5-asr`), `自定义接口地址` (`EntryRow`, prefilled with official endpoint and editable).
     - **通用 OpenAI 音频接口**: `API Key` (`PasswordEntryRow`, optional for localhost), `接口地址（Base URL）`, `模型名`, `自定义认证头` (collapsible/optional `auth_header` + `auth_prefix`, default `Authorization` / `Bearer `).
     - **OpenAI Realtime**: `API Key` (`PasswordEntryRow`), `WebSocket 地址`, `模型名` (default `gpt-4o-mini-transcribe`).
     - **外部插件命令**: `执行命令` (`EntryRow`, e.g., `/home/user/my-asr.py {wav}`), `运行模式` (`ComboRow`: `WAV 文件模式（简单）` / `实时 PCM 流模式`), `插件 API Key（可选，通过 KOE_ASR_API_KEY 传入）` (`PasswordEntryRow`), `附加环境变量（可选，每行 KEY=VALUE，保存时自动加密）` (`TextView` inside a compact frame for multi-key vendors like iFlytek), `超时时间 (ms)` (`SpinRow`, default `30000`).
   - Bottom Action Bar: **「测试连接」** + **「保存并设为当前引擎」** (`suggested-action`).
     - Clicking **「保存并设为当前引擎」** upserts that provider's slot with `default = true`, encrypts secrets via AES-256-GCM, persists `config.toml`, and hot-reloads `VoiceCoordinator`.

2. **Environment Diagnostics (`ata-wayland/src/doctor.rs`)**:
   - Update Check #9 (`doubao` credentials check) to inspect `cfg.resolve_active_asr_provider()` dynamically:
     - Shows active provider display name (e.g., `当前语音引擎：小米 MiMo ASR`) and validates that provider's required fields (e.g., `api_key` present for cloud endpoints, executable exists/is runnable for `custom-command`, `app_key`+`access_key` or `api_key` for `doubao`).

---

### 5.5 Testing & Verification Strategy (Zero Paid Keys Required)

1. **`ata-asr` Unit & Mock-Server Integration Tests**:
   - Spin up local `tokio::net::TcpListener` mock HTTP & WebSocket servers in tests (zero external internet):
     - **MOSS / `openai-whisper`**: verify `multipart/form-data` fields (`model`, `language`, `prompt`, `file` valid 44-byte RIFF/WAV header), `Authorization: Bearer` & custom header override, localhost empty-key allowance, `strip_diarization_and_timestamps` cases, and HTTP 401/500 error propagation.
     - **MiMo / TokenPlan**: verify `api-key` header (NOT `Bearer`), exact `input_audio` Base64 WAV JSON schema, `asr_options.language` + `asr_options.hotwords`, endpoint normalization, and error handling.
     - **`openai-realtime`**: mock WebSocket server verifying `OpenAI-Beta: realtime=v1`, `session.update`, 16k→24k resampled `input_audio_buffer.append`, `input_audio_buffer.commit`, partial delta delivery, and final completion.
     - **`custom-command`**: real temp shell/Python test scripts covering `wav_file` JSON mode, `wav_file` plain-text fallback mode, `pcm_stream` live partial+final NDJSON mode, `KOE_ASR_API_KEY` env injection, non-zero exit error reporting, and timeout/cancellation child-process termination.
2. **`ata-core` Tests**:
   - `resolve_active_asr_provider()` priority & legacy `[voice]` fallback;
   - `upsert_asr_provider()` preserves sibling providers and encrypts all secrets;
   - `VoiceCoordinator` end-to-end test using a mock non-streaming (batch) `AsrClient` verifying `Recording` → `Stopping` → `Idle` + auto-submit + `Esc` cancellation.
3. **`ata-app` & `ata-wayland` Tests**:
   - ViewModel round-trip tests for all 7 provider forms;
   - `doctor.rs` provider-aware credential check tests;
   - Zero emoji lint, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `appstreamcli validate`, and Fedora 44/45 RPM CI.

---

## 6. What's Left to the Builder

- Exact module file organization inside `ata-asr/src/` (e.g., splitting `openai_audio.rs` vs `moss.rs` wrapper).
- Exact wording of helper subtitles and error messages in `page_asr.rs` (keeping consistent Chinese Adwaita tone and zero emojis).
- Exact synthetic 0.5-second silent WAV buffer helper shared across `test_*_connection` functions.
- Choosing whether `page_asr.rs` uses a `gtk4::Stack` with one pre-built child per provider type or rebuilds rows inside a single container on combo change (either is fine provided switching preserves unsaved/saved state cleanly and suppresses spurious change signals).
