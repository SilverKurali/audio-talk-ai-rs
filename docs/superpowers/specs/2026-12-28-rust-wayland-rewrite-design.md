# Audio Talk AI — Rust (Arch Linux Wayland) Complete Rewrite Design

**Date:** 2026-12-28  
**Target Platform:** Arch Linux / Linux Wayland only (no X11, macOS, or Windows support)  
**Target Location:** `./rust/` (standalone Cargo Workspace, zero runtime or build dependency on legacy Go code)

---

## 1. Intent & Why

The existing Go implementation (~21.8k lines) has accumulated substantial legacy complexity: multi-OS compatibility layers (X11/macOS/Windows), cgo protocol glue, process-wide mutable globals (`TUILog`, `tuiStatus`, `tuiStats`, `onTranscription`), and tangled plugin/UI state.

The goal is a **clean 0→100 rewrite in Rust**, dedicated strictly to **Linux Wayland** (targeting Arch Linux as the primary distribution), designed with explicit ownership, clean crate boundaries, typed async channels, and zero C/cgo Wayland glue. Once completed, the user can abandon the legacy Go codebase entirely.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
1. **Complete feature parity** with Audio Talk AI on Linux Wayland:
   - Global hotkeys (`toggle` and `hold` modes, modifier-only combos, function keys, modifier+key combos, transient `Escape` cancel and `R` retry).
   - Audio capture (16 kHz, mono, s16le PCM, configurable input device and software gain).
   - All **12 ASR provider types** via a unified async `AsrClient` trait and metadata-driven registry.
   - Reliable single-dispatch transcription output: clipboard copy (`wl-copy`) and optional auto-submit (`Shift+Insert` via `wtype` or `/dev/uinput`) with prior clipboard save/restore.
   - Native Wayland floating status capsule (`zwlr_layer_shell_v1` in pure Rust, no GTK, no cgo).
   - Full **data compatibility** with existing on-disk user data:
     - `~/.config/audio-talk-ai/config.toml` (plus `./config.toml` and `$XDG_CONFIG_HOME/audio-talk-ai/config.toml`)
     - `~/.config/audio-talk-ai/key` (32-byte raw AES-256 key, `0600`) and `enc:<base64(nonce12||ct||tag16)>` AES-256-GCM secret format, including safe plaintext→encrypted auto-migration with `.bak` backup and round-trip proof.
     - `~/.local/state/audio-talk-ai/history.json` and `stats.json`.
   - Arch Linux Wayland `--doctor` environment diagnostics with actionable fixes (`pacman`, `input` group, `uinput` udev rules, encryption/key permission check, ASR credential validation).
   - Embedded WebUI (`axum` + `rust-embed`, default port 8391) with full REST API, provider CRUD, live status, audio device listing, hotkey validation, and history search/export/batch-delete.
   - Interactive terminal UI (`ratatui` + `crossterm`) for configuration, live hotkey capture, provider CRUD, stats, and in-TUI logs (zero stdout/stderr corruption).
   - Single-instance lock (`flock` on `$XDG_RUNTIME_DIR/audio-talk-ai.lock`), `--no-tui` daemon mode, `--install` (`~/.local/bin/audio-talk-ai`), and `--d` / `--di` / `--list` / `--detach` Unix PTY detachable TUI sessions.
2. **Incremental, always-green milestones**: Under limited laptop battery (~60%), build vertically crate-by-crate so every milestone compiles cleanly and passes tests before moving on.

### Non-Goals
- No X11, XWayland clipboard fallback, macOS, or Windows code, build tags, or config branches.
- No GTK/Qt runtime dependencies for the Wayland overlay.
- No daemon/client RPC split (`atad`/`ata-ctl`) — keep single-binary deployment.

### Anti-Goals (Failure Conditions Even If It Compiles)
- Recreating process-wide mutable global singletons for TUI/WebUI/Overlay state.
- Blocking the evdev hotkey reader loop on ASR network calls, recorder teardown, or clipboard paste.
- Double-pasting or silently dropping final recognized text on stop/cancel/timeout boundaries.
- Calling `EVIOCGRAB` on keyboard devices (causes stuck modifiers in Wayland compositors).
- Writing logs to stdout/stderr while TUI raw mode is active.
- Leaving user secrets corrupted or overwriting `config.toml` during encryption migration without verifying round-trip decryption.

---

## 3. Architectural Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **A. Layered Cargo Workspace** | Split into `ata-core`, `ata-wayland`, `ata-asr`, `ata-ui`, and `audio-talk-ai` binary crate connected by Tokio `watch`/`broadcast`/`mpsc` channels. | Clean ownership, fast incremental compilation, crate-isolated unit tests, prevents regression into monolith. Requires upfront trait/crate boundaries. | **Selected** |
| **B. Single Flat Crate** | One `Cargo.toml` with `src/` modules. | Minimal initial boilerplate, but couples 12 ASR clients, Wayland protocol, Axum WebUI, and Ratatui TUI in one compilation unit; slower rebuilds. | Rejected |
| **C. Split Daemon + IPC Clients** | Separate `atad` systemd service + Unix socket JSON-RPC + thin clients. | Strongest process isolation, replaces PTY `--d/--di`, but adds full IPC protocol surface and multi-binary orchestration overhead unsuitable for single-session completion on battery. | Rejected |

---

## 4. Workspace Architecture (Approach A)

```text
rust/
├── Cargo.toml                      # Workspace manifest (edition = "2024", rustc 1.100.1)
├── crates/
│   ├── ata-core/                   # Domain types, config+AES-GCM, hotkey tracker, voice pipeline, state bus
│   ├── ata-asr/                    # Async AsrClient trait, metadata registry, all 12 ASR providers
│   ├── ata-wayland/                # Linux Wayland layer: evdev hotkeys, pw-record/arecord, wl-clipboard, wtype/uinput, pure-Rust wlr-layer-shell overlay, doctor
│   ├── ata-ui/                     # WebUI (axum + rust-embed + history store) & TUI (ratatui + crossterm)
│   └── ata-cli/                    # Binary `audio-talk-ai`: CLI flags (clap), flock lock, logging, config watcher, PTY session (--d/--di), runtime wiring
```

---

## 5. Detailed Component Design

### 5.1 `ata-core`
- **Config (`config.rs`, `crypto.rs`)**:
  - Structs matching existing TOML schema (`[voice]`, `[[asr_providers]]`, `[debug]`, `[overlay]`, `[web]`), with `serde::Serialize`/`Deserialize` plus `extra: BTreeMap<String, String>` on `AsrProviderConfig` using `#[serde(flatten)]` so unknown provider keys round-trip losslessly.
  - Legacy fallback: if `asr_providers` is empty and `[voice]` has `app_key`/`access_key`, `resolve_asr_providers()` synthesizes a default `doubao` entry.
  - Encryption (`aes-gcm::Aes256Gcm`):
    - Key stored at `$XDG_CONFIG_HOME/audio-talk-ai/key` (fallback `~/.config/audio-talk-ai/key`), 32 random bytes, mode `0600`.
    - Format: `enc:` + standard Base64 of `12-byte random nonce || ciphertext || 16-byte GCM tag` (byte-for-byte compatible with Go `crypto/cipher.NewGCM`).
    - Encrypted fields: `app_key`, `access_key`, `resource_id`, `api_key`, `app_id`, `api_secret`, `dwa`, all non-empty `extra` values, and legacy `[voice]` `app_key`/`access_key`/`resource_id`.
    - `save()` clones config before encrypting so the live in-memory config stays plaintext.
    - `migrate_plaintext_secrets()` inspects raw disk TOML, encrypts a clone, decrypts it to assert secret equality, copies original to `<path>.bak` (`0600`), then atomically writes the encrypted TOML (`0600`).
- **Hotkey Types & State Machine (`hotkey.rs`, `tracker.rs`)**:
  - `Modifier` bitflags (`Ctrl | Alt | Shift | Super`), `KeyCode` enum (letters, digits, F1–F24, modifiers, navigation, numpad, punctuation), `Combo { mods, key: Option<KeyCode> }`, `HotkeyEvent { combo, kind: KeyDown | KeyUp, at }`.
  - `parse_hotkey()` and `Combo::is_text_key()` (rejects plain letter/digit/punctuation/space as global voice hotkeys without modifiers, matching existing TUI/WebUI validation — note: check exact `IsTextKey()` behavior from Go `hotkey/keycodes.go` during implementation).
  - `KeyStateTracker`: pure synchronous state machine (no internal locks needed) supporting auto-repeat filtering, modifier-only combos (`Alt+Super`), key-only combos (`F9`), and standard modifier+key combos (`Ctrl+Alt+Tab`), releasing active standard combos as soon as any constituent key/modifier releases.
- **State & Event Bus (`state.rs`)**:
  - Replaces all Go globals with an explicit `AppState` shared via `Arc`:
    - `status_tx: watch::Sender<VoiceStatus>` (consumed by Overlay, TUI, WebUI `/api/status`).
    - `stats_tx: watch::Sender<VoiceStats>` (persisted to `$XDG_STATE_HOME/audio-talk-ai/stats.json`).
    - `log_tx: broadcast::Sender<String>` (ring-buffered for TUI log view; never written to stdout/stderr in TUI mode).
    - `config_tx: watch::Sender<Config>` (notifies Voice coordinator, Overlay, TUI, WebUI on hot reload).
    - `transcription_tx: broadcast::Sender<TranscriptionEvent>` (consumed by WebUI `HistoryStore`).
- **Voice Coordinator (`voice.rs`)**:
  - Owns the voice state machine (`Idle`, `Connecting`, `Recording`, `StoppingDelayed`, `Stopping`, `Error`), driven by an async `mpsc::Receiver<HotkeyEvent>` so hotkey reading never blocks.
  - Platform interactions abstracted via clean traits (`HotkeyBackend`, `AudioRecorderFactory`, `OutputDispatcher`, `AsrRegistry`) so the entire state machine and deduplication logic is 100% unit-testable with mocks.
  - Exact lifecycle guarantees:
    - `hold` mode: `KeyDown` starts recording (or cancels active stop-delay); `KeyUp` marks hold-released and schedules stop-delay (`stop_delay_ms`, default 800ms when unspecified, or exact configured value including 0).
    - `toggle` mode: `KeyDown` starts if idle, schedules stop-delay if recording, or detaches finishing session & immediately starts new recording if in stop-delay.
    - Transient hotkeys: registers `Escape` while non-idle (cancels active recording, pending finish wait, or dismisses error) and `R` while in error state (`10s` hold) to retry.
    - Background finish task: stops recorder, sends remaining PCM + `is_last = true` (3s timeout), awaits `Final` / `Done` (15s timeout), claims output via monotonic `session_id` (`claimed_sessions` / `canceled_sessions` sets) to guarantee at-most-once dispatch, records stats & broadcasts transcription event, runs clipboard/autotype asynchronously, and closes ASR client (2s timeout).

### 5.2 `ata-asr`
- **Unified Async Trait (`lib.rs`, `registry.rs`, `metadata.rs`)**:
  - `AsrClient`: `connect()`, `send_audio(pcm: &[u8], is_last: bool)`, `results()` stream / receiver, `wait_final()`, `last_text()`, `close()`.
  - `ProviderMeta` + `FieldDef` (`text`, `secret`, `select`, `options`, `labels`, `default`, `help`, `secret`) serialized identically to `/api/provider-types` JSON.
  - Explicit static registry (`AsrRegistry::with_builtin_providers()`) — no linker magic or global `init()` side effects.
- **All 12 Built-in Providers** (ported with full wire-protocol fidelity from the Go reference):
  1. `doubao` — Volcengine binary WebSocket frame protocol (4-byte header, gzip payloads, JSON start request with hotwords, audio-only/last-packet flags, sequence numbers).
  2. `openai-realtime` — OpenAI Realtime WebSocket (`gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1`), linear 16 kHz → 24 kHz PCM16 resampling, base64 audio append & commit.
  3. `openai-whisper` — Batch multipart WAV upload (`reqwest`), custom `base_url`/`endpoint` support for Ollama/vLLM/OpenAI-compatible servers.
  4. `xfyun-spark` — Streaming WebSocket with RFC1123 HMAC-SHA256 auth URL, base64 audio frames, `wpgs` dynamic replacement buffer.
  5. `xfyun-iat` — Streaming WebSocket with HMAC-SHA256 auth, `domain`, `accent`, `dwa=wpgs` dynamic replacement.
  6. `xfyun-rtasr` — Large-model real-time streaming binary PCM WebSocket with HMAC-SHA1/URL signing, `lang`, `pd`.
  7. `xfyun-rtasr-std` — Standard real-time streaming binary PCM WebSocket with MD5+HMAC-SHA1 signing, `lang`, `pd`.
  8. `xfyun-lfasr` — Batch standard upload/prepare/merge/poll with MD5+HMAC-SHA1 signing.
  9. `xfyun-lfasr-llm` — Batch large-model upload & poll.
  10. `xfyun-lfasr-fast` — Batch OST fast upload & poll.
  11. `xiaomi-mimo-asr` — Batch REST Chat Completions with WAV base64 audio input.
  12. `xiaomi-mimo-asr-TokenPlan` — Same client targeting Xiaomi TokenPlan China endpoint.
- Shared helper modules inside `ata-asr`: WAV encoder (16 kHz mono PCM16 RIFF header), 16→24 kHz linear resampler, Xfyun `wpgs` segment assembler, HTTP/WS client factory (`reqwest` + `tokio-tungstenite` with `rustls` so there is zero OpenSSL system linkage risk).

### 5.3 `ata-wayland` (Linux Wayland Only)
- **Evdev Global Hotkeys (`hotkey.rs`)**:
  - Scans `/dev/input/event*` and probes `EVIOCGBIT(EV_KEY)` for `KEY_BACKSPACE` (bit 14) to select real keyboards (falling back optimistically when unreadable so permission errors surface cleanly).
  - Opens devices `O_RDONLY | O_NONBLOCK` (never `EVIOCGRAB`), wraps FDs in `tokio::io::unix::AsyncFd`, reads `libc::input_event` structs, deduplicates identical `(code, value)` within 2ms across devices, feeds `ata_core::hotkey::KeyStateTracker`, and emits `HotkeyEvent`.
  - Supports dynamic combo registration/unregistration (including transient `Escape`/`R` and config hot-reload) without restarting the evdev loop.
- **Audio Recorder (`recorder.rs`)**:
  - Captures 16 kHz, mono, signed 16-bit LE raw PCM (`6400`-byte chunks = 200ms).
  - Backend resolution:
    1. `pw-record` (`--rate 16000 --channels 1 --format s16 --raw`, optional `--target <device>`, outputting to stdout `-`) — PipeWire native default on Arch Linux.
    2. Fallback: `arecord` (`-r 16000 -f S16_LE -c 1 -t raw`, optional `-D <device>`, `-`).
    - If a user explicitly specifies an ALSA device name (`hw:*`, `plughw:*`, `default`), route directly to `arecord`; otherwise prefer `pw-record` when available.
  - Device enumeration (`list_devices()`): enumerates PipeWire audio input sources via `pactl list short sources` / `wpctl` if `pw-record` is primary, merged/fallback with `arecord -L` (`hw:`, `plughw:`, `default`).
  - Software gain: applies `VoiceConfig.gain` in-place on `i16` PCM samples with saturating clamp (matching legacy gain behavior).
- **Clipboard (`clipboard.rs`) & Auto-Submit (`autotype.rs`)**:
  - Clipboard: `wl-copy --type text/plain;charset=utf-8` (and `--primary` on non-KDE compositors) and `wl-paste --no-newline`.
  - Auto-submit: reads prior clipboard → writes text to clipboard (+ primary if not KDE Plasma) → waits 50ms → triggers `Shift+Insert`:
    - Non-KDE with `wtype` on `PATH`: `wtype -M shift -k Insert -m shift`.
    - KDE Plasma or fallback: native Linux `/dev/uinput` ioctl (`UI_SET_EVBIT`, `UI_SET_KEYBIT`, `UI_DEV_SETUP`, `UI_DEV_CREATE`) emitting `KEY_LEFTSHIFT` + `KEY_INSERT` with 15ms inter-key delays and 80ms device settle delay, then `UI_DEV_DESTROY`.
    - Waits 300ms and restores prior clipboard if readable and non-empty.
- **Pure-Rust Wayland Overlay (`overlay.rs`)**:
  - Built directly on `wayland-client` + `wayland-protocols-wlr` (`zwlr_layer_shell_v1`). Zero C files, zero cgo, zero GTK.
  - Runs on a dedicated OS thread with an event channel (`Show(label, rgb)`, `Hide`, `UpdateConfig`, `Close`) plus `poll`/`calloop` or non-blocking event dispatch so Wayland compositor events (`configure`, `closed`) are always processed cleanly.
  - Surface properties: `Layer::Overlay`, namespace `"audio-talk-ai-overlay"`, `KeyboardInteractivity::None`, `exclusive_zone(0)`, empty `wl_region` input mask (full click-through), anchor + margin for all 6 positions (`top-left`, `top-center`, `top-right`, `bottom-left`, `bottom-center`, `bottom-right`), scale factor.
  - SHM buffer (`memfd_create` / anonymous `shm` file + `mmap` via `rustix` or `libc`): anti-aliased rounded pill background (`rgba(20,20,20,215)`), anti-aliased status dot, crisp 5×7 bitmap glyphs (`CON`, `REC`, `STP`, `WAI`, `ERR`, `IDL`).
  - Graceful degradation: if compositor lacks `zwlr_layer_shell_v1` (e.g. GNOME Mutter), logs warning and disables overlay cleanly without failing startup.
- **Arch Linux Wayland Doctor (`doctor.rs`)**:
  - Checks:
    1. Wayland session (`WAYLAND_DISPLAY` / `XDG_SESSION_TYPE=wayland`) — Required.
    2. Evdev input access (`/dev/input/event*` readable, `input` group diagnosis) — Required.
    3. Audio recorder (`pw-record` or `arecord`, Arch fix: `sudo pacman -S pipewire-audio` or `alsa-utils`) — Required.
    4. Wayland clipboard (`wl-copy` & `wl-paste`, Arch fix: `sudo pacman -S wl-clipboard`) — Required.
    5. Wayland auto-submit (`wtype` or writable `/dev/uinput`; KDE Plasma guidance + Arch `pacman -S wtype` / udev rule) — Required.
    6. Config secret encryption & `key` file `0600` permission check — Warning.
    7. ASR provider configuration completeness (required fields per provider metadata) — Warning/Required matching legacy behavior.

### 5.4 `ata-ui`
- **WebUI (`webui/mod.rs`, `webui/history.rs`, `webui/static/*`)**:
  - `axum` HTTP server listening on `127.0.0.1:<port>` (or `0.0.0.0:<port>` — default `127.0.0.1` for local security? Let's check: legacy used `:8391`; binding `127.0.0.1:<port>` is safer on desktop and matches `http://localhost:8391` in config comments — builder call noted below).
  - Embeds static SPA (`index.html`, `style.css`, `app.js`, `datepicker.js`) via `rust-embed`, preserving the full dark theme and UI workflow.
  - Full REST API parity:
    - `GET/PUT /api/config`, `PUT /api/config/voice`
    - `GET/POST /api/providers`, `PUT/DELETE /api/providers/{name}`, `PUT /api/providers-default/{name}`
    - `GET /api/provider-types`
    - `GET /api/devices/audio`
    - `GET /api/hotkey/validate?s=...`
    - `GET/DELETE /api/history`, `GET /api/history/export?format=txt|json`, `GET /api/history/dates`
    - `GET /api/status`
  - `HistoryStore`: thread-safe JSON store at `$XDG_STATE_HOME/audio-talk-ai/history.json`, preserving exact JSON schema (`id`, `text`, `provider`, `duration_sec`, `chars`, `created_at`).
- **TUI (`tui/mod.rs`)**:
  - `ratatui` + `crossterm` alternate screen UI.
  - Displays live provider/backend info, voice state indicator, session stats (sessions, chars, CPM), scrollable log panel, and interactive form fields (voice toggle, hotkey string + press-to-capture mode, mode `toggle`/`hold`, audio device dropdown with `r` refresh, ASR provider switcher, dynamic metadata-driven provider fields with masked secrets, add/delete provider flow, auto-submit toggle, stop delay ms, hotwords, WebUI toggle & port).
  - Subscribes to `AppState` watch/broadcast channels so edits made in WebUI immediately reflect in TUI and vice versa.
  - Supports `q` (quit) and `b` (switch to background mode or detach when running inside `--d` session).

### 5.5 `ata-cli` (`audio-talk-ai` binary)
- CLI flags (`clap`):
  - `--config <PATH>`
  - `--no-tui` (daemon mode)
  - `--doctor` (run checks and exit)
  - `--debug` / `--verbose`
  - `--install` (atomic copy to `~/.local/bin/audio-talk-ai`)
  - `--d`, `--di`, `--list`, `--detach <NAME|INDEX>` (Unix PTY detachable session daemon + client attach via `openpty` + Unix domain socket in `$XDG_RUNTIME_DIR/audio-talk-ai/`, plus internal `--server <SOCK>`, `--tui-direct`, `--detach-mode`)
- Single-instance lock: `flock(LOCK_EX | LOCK_NB)` on `$XDG_RUNTIME_DIR/audio-talk-ai.lock` (fallback `/tmp/audio-talk-ai.lock`).
- Logging: `tracing` + `tracing-subscriber` writing to `/tmp/audio-talk-ai.log` (file-only in TUI mode; stderr + file in `--no-tui` daemon mode).
- Config watcher: `notify` watching the config file's parent directory so truncate/rename saves hot-reload `Config` into `AppState`.

---

## 6. Milestone Execution Order (Battery-Resilient)

Each milestone ends with `cargo test --workspace` and a runnable binary:
1. **M1 — Workspace & `ata-core`**: Cargo workspace, Config + AES-256-GCM compat + migration, Hotkey parser & `KeyStateTracker`, `AppState` event bus, Voice state machine + full unit tests.
2. **M2 — `ata-wayland` Core + `ata-cli` Skeleton**: Evdev async hotkey reader, `pw-record`/`arecord` recorder + gain + device list, `wl-clipboard`, `wtype`/`uinput` auto-submit, Arch Wayland `doctor`, `flock` lock, `--no-tui` daemon skeleton.
3. **M3 — `ata-asr` All 12 Providers**: Registry + metadata + WAV/resampler/wpgs helpers + all 12 ASR provider implementations + protocol/signing unit tests.
4. **M4 — Pure-Rust Wayland Overlay**: `zwlr_layer_shell_v1` SHM pill renderer wired to `AppState::status`.
5. **M5 — `ata-ui` WebUI & History**: `axum` REST API + embedded static frontend + `HistoryStore` + handler/history tests.
6. **M6 — `ata-ui` TUI & PTY Sessions**: `ratatui` TUI + config hot-reload + `--install` + `--d`/`--di`/`--list`/`--detach` Unix PTY sessions + end-to-end verification.

---

## 7. Decisions Made by Designer (Open to User Override)

- **Workspace directory**: `./rust/` alongside legacy Go files during rebuild so protocol reference remains accessible; fully self-contained with zero dependency on Go.
- **TLS stack**: `rustls` (via `reqwest` + `tokio-tungstenite`) to avoid OpenSSL native library version friction across Arch rolling updates.
- **WebUI bind address**: `127.0.0.1:<port>` by default (loopback-only for security; still reachable at `http://localhost:8391`).
- **Audio gain**: Read exact formula from legacy `plugins/voice/recorder.go` so existing `gain` config values behave identically.
- **Static WebUI assets**: Reuse/port the proven HTML/CSS/JS SPA files into `rust/crates/ata-ui/static/` (embedded via `rust-embed`) so UI parity is immediate without rewriting CSS from scratch.

---

## 8. Left to the Builder

- Exact crate versions resolved via Cargo on `rustc 1.100.1`.
- Internal module layout within each crate and exact error enum variants (`thiserror` / `anyhow`).
- Exact 5×7 bitmap glyph table and anti-aliasing pixel math inside `ata-wayland/src/overlay.rs`.
- Internal unit test fixture structure and mock implementations.
