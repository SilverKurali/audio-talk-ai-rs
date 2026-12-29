# Koe (Fedora Linux 44–45 GNOME 50/51 App + Native Capsule + RPM) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transform Koe (`koe`) into a native GTK4 + Libadwaita desktop app for Fedora Linux 44–45 Wayland (GNOME 50/51) with a bundled GNOME Shell OSD capsule + top bar extension (`ksni` fallback), Doubao Streaming ASR only, and official Fedora RPM packaging — removing TUI, WebUI, PTY sessions, wlroots overlay, `wtype`, and the 11 other ASR providers.

**Architecture:** Evolve the standalone `./rust/` Cargo workspace into five lean crates (`ata-core`, `ata-asr`, `ata-wayland`, `ata-app`, `ata-cli`) bridged via Tokio channels (`Arc<AppState>`, `BackendSupervisor`) to a GTK4/Libadwaita main loop and a Session D-Bus service (`org.silverkurali.Koe.Shell`). Ship a ~180-line ESM GNOME Shell 50/51 companion extension (`koe@silverkurali.org`) and Fedora RPM spec under `packaging/`.

**Tech Stack:** Rust (edition 2024), `gtk4` (`0.9`, `v4_12`), `libadwaita` (`0.7`, `v1_4`), `zbus`, `ksni`, `async-channel`, `tokio`, `tokio-tungstenite` (`rustls-tls-webpki-roots`), `aes-gcm`, `flate2`, `notify`, `clap`, `tracing`, GNOME Shell 50/51 ESM (`St`/`Clutter`/`Gio`), Fedora RPM (`rpmbuild`).

**Spec:** [docs/superpowers/specs/2026-12-28-koe-gnome-app-design.md](../specs/2026-12-28-koe-gnome-app-design.md)

## Global Constraints

- **Platform exclusivity:** Exclusively Fedora Linux 44 (GNOME 50) and Fedora Linux 45 (GNOME 51) on Wayland; zero X11, KDE Plasma, Sway/Hyprland, `zwlr_layer_shell_v1`, `wtype`, macOS, or Windows code/branches.
- **ASR exclusivity:** Doubao Streaming ASR (`doubao`) only; remove the other 11 providers and drop `reqwest`, `hmac`, `sha1`, `sha2`, `md-5`.
- **UI exclusivity:** Native GTK4 (`v4_12`) + Libadwaita (`v1_4`) App + GNOME Shell 50/51 extension + `ksni` fallback; remove `ratatui`, `crossterm`, `axum`, `rust-embed`, `tower`, and Unix PTY session code.
- **Zero ABI/TLS conflicts:** `rustls`-only TLS (zero OpenSSL linkage) and zero GTK3 linkage (`ksni` + `zbus` are pure Rust).
- **No process-wide mutable globals:** All cross-component state flows via `Arc<AppState>` and channels.
- **Evdev safety:** Open `/dev/input/event*` with `O_RDONLY | O_NONBLOCK | O_CLOEXEC`; never call `EVIOCGRAB`.
- **On-disk compatibility & safety:** Keep `~/.config/koe/config.toml`, `0600` `~/.config/koe/key`, `enc:` AES-256-GCM secrets, safe `.bak` migration, non-destructive preservation of legacy non-Doubao entries on save, and `~/.local/state/koe/{history,stats}.json`.
- **GNOME 51 extension safety:** `disable()` in `extension.js` MUST be strictly synchronous (never `async`), and the OSD capsule MUST be non-focus-stealing (`reactive: false`, never `pushModal`).
- **Git branch:** Branch `feat/koe-gnome-app` off latest `origin/main` (`c69eef9`); leave legacy Go files untouched.

## Review Focus

1. **Non-destructive Doubao config save with legacy multi-provider `config.toml`:** Saving Doubao credentials or toggling `[app]` settings when `config.toml` contains legacy encrypted non-Doubao entries must keep those entries intact with `default = false`, never leak plaintext secrets, and always resolve `resolve_doubao_provider()` to Doubao *(pinned in Task 1)*.
2. **Fedora `70-koe-uinput.rules` ordering & clipboard-only mode without `/dev/uinput`:** Udev rule must be numbered `< 73` (`70-koe-uinput.rules`) with `TAG+="uaccess"` + `GROUP="input"` + `koe-uinput.conf`; Doctor must mark missing `/dev/uinput` as `Required` when `auto_submit == true` and `Warning` when `auto_submit == false` *(pinned in Task 3 & Task 7)*.
3. **Duplicate top-bar icon suppression & composite tray error precedence:** When `koe@silverkurali.org` calls `RegisterExtension(true)` over D-Bus, `ksni` fallback tray must hide immediately (and resume on `false` / disconnect); when `doctor_healthy == false`, tray & shell snapshot must stay in `Error` / `doctor_error` state and never be overwritten to `Idle` *(pinned in Task 4 & Task 5)*.
4. **`BackendSupervisor` live recovery without restarting Koe:** Starting GUI while a `Required` doctor check fails must keep evdev/voice gated without crashing; once the check turns healthy and **重新检查** runs, `BackendSupervisor` must start the backend live in-process *(pinned in Task 6)*.
5. **GTK4 non-blocking UI & single-instance `--background` activation:** Launching `koe --background` while already running must exit `0` without presenting the main window; clicking window close (`X`) must hide rather than quit; long CJK partial transcripts must truncate cleanly on UTF-8 char boundaries for the GNOME OSD capsule *(pinned in Task 4 & Task 5)*.

---

## File Structure

```text
rust/
├── Cargo.toml
└── crates/
    ├── ata-core/src/{lib,config,crypto,hotkey,tracker,state,voice,history}.rs
    ├── ata-asr/src/{lib,util,doubao}.rs
    ├── ata-wayland/src/{lib,env,hotkey,recorder,clipboard,autotype,doctor}.rs
    ├── ata-app/src/{lib,autostart,dbus_shell,tray_icon,tray,viewmodel,window,page_voice,page_history,page_doctor}.rs
    └── ata-cli/src/{main,supervisor}.rs
packaging/
├── gnome-extension/koe@silverkurali.org/{metadata.json,extension.js,stylesheet.css}
└── rpm/{koe.spec,build-rpm.sh,70-koe-uinput.rules,koe-uinput.conf,org.silverkurali.Koe.desktop,org.silverkurali.Koe.metainfo.xml,org.silverkurali.Koe.svg,org.silverkurali.Koe-symbolic.svg}
```

---

### Task 1: Branch Setup, Dev System Headers & `ata-core` Upgrades (`AppConfig`, `HistoryStore`, `partial_text`, Non-Destructive Doubao Config)

**Files:**
- Create: `rust/crates/ata-core/src/history.rs` (moved from `rust/crates/ata-ui/src/history.rs`)
- Delete: `rust/crates/ata-ui/` (entire directory; replaced by `ata-app` in Task 4)
- Modify: `rust/Cargo.toml` (remove `ata-ui`, `axum`, `rust-embed`, `tower`, `ratatui`, `crossterm`, `wayland-client`, `wayland-protocols-wlr`)
- Modify: `rust/crates/ata-core/Cargo.toml` (add `chrono`)
- Modify: `rust/crates/ata-core/src/{lib.rs,config.rs,state.rs,voice.rs}`
- Test: `rust/crates/ata-core/src/{config.rs,state.rs,voice.rs,history.rs}`

**Interfaces:**
- Produces in `ata_core`:
  - `pub struct AppConfig { pub autostart: bool, pub notify_on_error: bool, pub capsule_enabled: bool, pub capsule_position: String }` (defaults: `false`, `true`, `true`, `"bottom-center"`) on `Config.app`.
  - `Config::resolve_doubao_provider(&self) -> Option<AsrProviderConfig>`
  - `Config::set_doubao_credentials(&mut self, app_key: String, access_key: String, resource_id: String)` (non-destructive: preserves any non-Doubao entries with `default = false`, updates/inserts canonical `doubao` with `default = true`, clears legacy `[voice]` secret fields)
  - `AppState::partial_text_rx(&self) -> watch::Receiver<String>`, `AppState::current_partial_text(&self) -> String`, `AppState::set_partial_text(&self, text: String)` (uses `send_replace`)
  - `HistoryEntry`, `HistoryStore` (re-exported from `ata_core`)
  - `VoiceCoordinator`: updates `AppState::set_partial_text` on non-final `AsrResult` chunks and clears it on session start, stop-complete, cancel, and error.

- [ ] **Step 1: Create branch `feat/koe-gnome-app` from `origin/main` and install GTK4/Libadwaita dev headers on build VM**

Run:
```bash
git checkout -b feat/koe-gnome-app origin/main
sudo apt-get update && sudo apt-get install -y libgtk-4-dev libadwaita-1-dev pkg-config
pkg-config --modversion gtk4 libadwaita-1
```
Expected: Clean branch `feat/koe-gnome-app` based on `c69eef9` (plus our committed design doc & plan); `gtk4` >= 4.14 and `libadwaita-1` >= 1.5 reported.

- [ ] **Step 2: Write failing unit tests in `ata-core` (includes Review Focus #1)**

Tests:
1. `config::tests::doubao_save_preserves_legacy_non_doubao_providers_and_clears_voice_secrets`: starts with encrypted `openai-whisper` (`default = true`) + legacy `[voice]` keys, calls `set_doubao_credentials(...)`, saves & reloads encrypted TOML — asserts `resolve_doubao_provider()` returns updated Doubao (`default = true`), `openai-whisper` is still preserved with `default = false` and intact decrypted `api_key`, legacy `[voice]` secrets are cleared, and raw TOML has zero plaintext secrets.
2. `config::tests::app_config_defaults_and_ignores_legacy_web_and_overlay_tables`: parses a TOML containing `[web]` and `[overlay]` sections without `[app]` — succeeds and populates `AppConfig::default()`.
3. `state::tests::partial_text_updates_and_clears_without_subscribers`: `set_partial_text("正在说")` updates `current_partial_text()` even with 0 receivers.
4. `voice::tests::streaming_partial_result_updates_app_state_and_clears_on_finish`: mock streaming ASR emits partial `"你好"` then final `"你好世界"` — verifies `partial_text_rx` sees `"你好"` during recording and `""` once finalized.
5. `history::tests::history_store_crud_date_stats_and_json_compat` (ported intact with `HistoryStore`).

- [ ] **Step 3: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-core`
Expected: FAIL.

- [ ] **Step 4: Implement `ata-core` changes, move `history.rs`, remove `ata-ui` crate**

Implement `AppConfig`, `resolve_doubao_provider`, `set_doubao_credentials`, `AppState` partial text channel (`send_replace`), `VoiceCoordinator` partial-text emission (in the existing `results()` listener task, clearing on session start/finish/cancel), and `history.rs`. Temporarily leave `ata-cli` out of workspace members or stub until Task 6 (or keep workspace compiling cleanly at each step by removing `ata-ui` & `ata-cli` from `members` until Task 4/6 re-adds `ata-app` & `ata-cli`).
*Decision for always-green workspace*: Remove `crates/ata-ui` and temporarily comment out `crates/ata-cli` only? Better: update `ata-cli` in Task 6, OR keep `ata-cli` untouched? Wait — `ata-cli` imports `ata-ui`, so deleting `ata-ui` in Task 1 breaks `ata-cli` unless `crates/ata-cli` is removed from `members` until Task 6 (or slimmed in Task 6). To keep `cargo test --workspace` green at every commit, drop `crates/ata-ui` and temporarily remove `"crates/ata-cli"` from `rust/Cargo.toml` `members` in Task 1, then re-enable `"crates/ata-cli"` in Task 6!

- [ ] **Step 5: Run tests & clippy to verify pass**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml -p ata-core
cargo clippy --manifest-path rust/Cargo.toml -p ata-core --all-targets -- -D warnings
```
Expected: PASS, 0 warnings.

- [ ] **Step 6: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-core rust/crates/ata-ui docs/superpowers/specs/2026-12-28-koe-gnome-app-design.md docs/superpowers/plans/2026-12-28-koe-gnome-app.md
git commit -m "feat(ata-core): add AppConfig, HistoryStore, partial_text stream, and non-destructive Doubao config"
```

---

### Task 2: Slim `ata-asr` to Doubao Streaming ASR (`doubao`) Only

**Files:**
- Delete: `rust/crates/ata-asr/src/{openai_realtime.rs,openai_whisper.rs,mimo.rs,xfyun_common.rs,xfyun_spark.rs,xfyun_iat.rs,xfyun_rtasr.rs,xfyun_rtasr_std.rs,xfyun_lfasr.rs}`
- Modify: `rust/Cargo.toml` (remove `reqwest`, `hmac`, `sha1`, `sha2`, `md-5` from `[workspace.dependencies]`)
- Modify: `rust/crates/ata-asr/Cargo.toml` (keep only `ata-core`, `async-trait`, `flate2`, `futures-util`, `rand`, `serde`, `serde_json`, `tokio`, `tokio-tungstenite`, `tracing`)
- Modify: `rust/crates/ata-asr/src/{lib.rs,util.rs,doubao.rs}`
- Test: `rust/crates/ata-asr/src/{lib.rs,util.rs,doubao.rs}`

**Interfaces:**
- Produces: `BuiltinAsrRegistry::new()` exposing ONLY `provider_types() == vec!["doubao"]` and exact Doubao `ProviderMeta` (`app_key`, `access_key`, `resource_id`).

- [ ] **Step 1: Update `lib.rs` registry test to assert Doubao-only registration (RED)**

Test `builtin_registry_exposes_only_doubao_provider`: asserts `registry.provider_types() == vec!["doubao"]`, `registry.all_meta().len() == 1`, and `registry.create("openai-whisper", ...)` returns `Err(AsrError::UnknownProvider(_))`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-asr`
Expected: FAIL (currently exposes 12 providers).

- [ ] **Step 3: Remove the 11 non-Doubao provider files, prune unused deps, trim `util.rs` to WS + `CompletionLatch` + `BackgroundTask`**

Keep `doubao.rs` and its existing protocol/hotwords/gzip/close tests intact. Remove unused `encode_wav_16k_mono_s16le`, `resample_16k_to_24k_s16le`, `normalize_lang`, and `build_http_client` from `util.rs`.

- [ ] **Step 4: Run tests & clippy to verify pass**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml -p ata-asr
cargo clippy --manifest-path rust/Cargo.toml -p ata-asr --all-targets -- -D warnings
```
Expected: PASS, 0 warnings, zero `reqwest`/`openssl` deps in `ata-asr`.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-asr
git commit -m "refactor(ata-asr): slim registry and dependencies to Doubao streaming ASR only"
```

---

### Task 3: Focus `ata-wayland` Strictly on Fedora Linux 44–45 Wayland GNOME

**Files:**
- Delete: `rust/crates/ata-wayland/src/overlay.rs`
- Modify: `rust/crates/ata-wayland/Cargo.toml` (remove `wayland-client`, `wayland-protocols-wlr`)
- Modify: `rust/crates/ata-wayland/src/{lib.rs,env.rs,autotype.rs,clipboard.rs,doctor.rs}`
- Test: `rust/crates/ata-wayland/src/{env.rs,autotype.rs,doctor.rs}`

**Interfaces:**
- Produces in `ata_wayland`:
  - `pub const GNOME_EXTENSION_UUID: &str = "koe@silverkurali.org";`
  - `pub struct FedoraRelease { pub id: String, pub version_id: String, pub pretty_name: String }`
  - `pub fn parse_os_release(contents: &str) -> FedoraRelease`
  - `pub fn is_supported_fedora_44_45(rel: &FedoraRelease) -> bool`
  - `pub enum GnomeExtensionStatus { Enabled, InstalledDisabled, NotInstalled }`
  - `pub fn detect_koe_gnome_extension() -> GnomeExtensionStatus`
  - `pub fn enable_koe_gnome_extension() -> std::io::Result<()>` (invokes `gnome-extensions enable koe@silverkurali.org`)
  - `pub fn run_doctor(cfg: &Config, config_path: Option<&Path>) -> DoctorReport` (all 9 Fedora 44–45 GNOME + Doubao checks; `check_uinput` is `Required` when `cfg.voice.auto_submit` else `Warning`, citing `70-koe-uinput.rules`)
  - `WaylandOutputDispatcher` (direct `/dev/uinput` `Shift+Insert` + `wl-copy` CLIPBOARD & PRIMARY; zero `wtype` or KDE paths).

- [ ] **Step 1: Write failing unit tests in `env.rs` and `doctor.rs` (includes Review Focus #2)**

Tests:
1. `env::tests::parse_os_release_accepts_only_fedora_44_and_45`: accepts `ID=fedora` + `VERSION_ID=44` or `45` (quoted or unquoted); rejects Fedora 43, Fedora 46, Ubuntu, Arch.
2. `doctor::tests::uinput_check_is_required_when_auto_submit_enabled_and_warning_when_disabled`: asserts `Severity::Required` for `auto_submit = true` and `Severity::Warning` for `auto_submit = false`, and fix mentions `70-koe-uinput.rules`.
3. `doctor::tests::asr_check_validates_doubao_credentials_only`: resolves Doubao credentials via `resolve_doubao_provider()`, flags missing `app_key`/`access_key`, passes when both present (even if a legacy non-Doubao entry exists).
4. `doctor::tests::gnome_extension_check_reports_enabled_disabled_and_missing`: verifies check formatting and `gnome-extensions enable koe@silverkurali.org` fix hint.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-wayland`
Expected: FAIL.

- [ ] **Step 3: Remove `overlay.rs`, simplify `autotype.rs` & `clipboard.rs`, implement Fedora 44–45 `env.rs` & `doctor.rs`**

Update `doctor.rs` header to `平台：Fedora Linux 44–45 (Wayland / GNOME 50–51) / evdev`, remove all KDE/`wtype`/non-Doubao references, and ensure `check_uinput` fix references `/usr/lib/udev/rules.d/70-koe-uinput.rules` (`KERNEL=="uinput", SUBSYSTEM=="misc", GROUP="input", MODE="0660", TAG+="uaccess", OPTIONS+="static_node=uinput"`).

- [ ] **Step 4: Run tests & clippy to verify pass**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml -p ata-wayland
cargo clippy --manifest-path rust/Cargo.toml -p ata-wayland --all-targets -- -D warnings
```
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-wayland
git commit -m "refactor(ata-wayland): target Fedora 44-45 GNOME Wayland exclusively and drop wlroots overlay/wtype"
```

---

### Task 4: `ata-app` Headless Foundation (`autostart.rs`, `tray_icon.rs`, `dbus_shell.rs`, `viewmodel.rs`)

**Files:**
- Create: `rust/crates/ata-app/Cargo.toml`
- Create: `rust/crates/ata-app/src/{lib.rs,autostart.rs,tray_icon.rs,dbus_shell.rs,viewmodel.rs}`
- Modify: `rust/Cargo.toml` (add `crates/ata-app` + `gtk4`, `libadwaita`, `zbus`, `ksni`, `async-channel`)
- Test: `rust/crates/ata-app/src/{autostart.rs,tray_icon.rs,dbus_shell.rs,viewmodel.rs}`

**Interfaces:**
- Consumes: `ata_core::*`, `ata_wayland::{DoctorReport, GnomeExtensionStatus}`.
- Produces:
  - `autostart`: `autostart_file_path() -> PathBuf`, `is_autostart_enabled_at(path: &Path) -> bool`, `sync_autostart_at(path: &Path, enabled: bool) -> io::Result<()>` (writes `Exec=koe --background`).
  - `tray_icon`: `CompositeTrayState { IdleEnabled, IdleDisabled, Busy, Recording, Error }`, `CompositeTrayState::compute(doctor_healthy: bool, voice_state: VoiceState, voice_enabled: bool) -> Self`, `render_tray_icon_argb32(state: CompositeTrayState, size: i32) -> ksni::Icon`.
  - `dbus_shell`:
    - `pub const SHELL_BUS_NAME: &str = "org.silverkurali.Koe.Shell";`
    - `pub const SHELL_OBJECT_PATH: &str = "/org/silverkurali/Koe/Shell";`
    - `pub struct ShellSnapshot` (`state`, `detail`, `partial_text`, `hotkey`, `voice_enabled`, `auto_submit`, `autostart`, `capsule_enabled`, `capsule_position`)
    - `pub enum ShellCommand { ToggleWindow, ShowDiagnostics, SetVoiceEnabled(bool), SetAutoSubmit(bool), SetAutostart(bool), Quit }`
    - `pub fn spawn_shell_dbus_service(snapshot_rx: watch::Receiver<ShellSnapshot>, cmd_tx: mpsc::UnboundedSender<ShellCommand>, ext_attached_tx: watch::Sender<bool>, shutdown: CancellationToken) -> JoinHandle<()>`
  - `viewmodel`:
    - `pub fn truncate_capsule_text(text: &str, max_chars: usize) -> String` (UTF-8 char-safe tail truncation with `"…"` prefix for live partial transcripts)
    - `pub fn filter_history(entries: &[HistoryEntry], query: &str) -> Vec<HistoryEntry>`
    - `pub fn format_history_export_txt(entries: &[HistoryEntry]) -> String`
    - `pub fn format_history_export_json(entries: &[HistoryEntry]) -> String`
    - `pub fn gdk_key_to_combo(keyval_name: &str, ctrl: bool, alt: bool, shift: bool, super_mod: bool) -> Result<Combo, String>`
    - `pub fn apply_voice_and_doubao_form(cfg: &Config, form: VoiceDoubaoForm) -> Result<Config, String>` (validates hotkey via `parse_hotkey` + `validate_voice_hotkey`, updates voice/app/doubao non-destructively).

- [ ] **Step 1: Write failing unit tests across `autostart.rs`, `tray_icon.rs`, `dbus_shell.rs`, and `viewmodel.rs` (includes Review Focus #3 & #5)**

Tests:
1. `autostart::tests::sync_autostart_writes_background_desktop_entry_and_removes_on_disable`
2. `tray_icon::tests::composite_state_gives_doctor_error_precedence_over_idle_and_renders_distinct_icons`: verifies `!doctor_healthy` + `VoiceState::Idle` => `CompositeTrayState::Error`; verifies pixel byte lengths (`size * size * 4`) and distinct ARGB32 buffers for `IdleEnabled`, `Recording`, `Busy`, `Error`.
3. `dbus_shell::tests::snapshot_maps_doctor_unhealthy_and_partial_text_truncation`: verifies `ShellSnapshot::from_parts(...)` sets `state = "doctor_error"` when `!doctor_healthy` and UTF-8-safe truncated `partial_text`.
4. `viewmodel::tests::truncate_capsule_text_handles_multibyte_cjk_without_panic`: truncates 50 CJK chars cleanly to `max_chars` with leading `…`.
5. `viewmodel::tests::gdk_key_capture_rejects_plain_text_and_accepts_f9_and_mod_combo`: rejects `"a"`, accepts `"F9"` and `Alt+F8`.
6. `viewmodel::tests::history_filter_and_export_txt_json_roundtrip`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-app`
Expected: FAIL.

- [ ] **Step 3: Implement `autostart.rs`, `tray_icon.rs`, `dbus_shell.rs`, and `viewmodel.rs`**

Use `zbus` (with default tokio feature, pure Rust) for `org.silverkurali.Koe.Shell` and pure-Rust anti-aliased microphone + status badge drawing in `tray_icon.rs`. Keep `lib.rs` exporting these modules cleanly (GTK windows added in Task 5).

- [ ] **Step 4: Run tests & clippy to verify pass**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml -p ata-app
cargo clippy --manifest-path rust/Cargo.toml -p ata-app --all-targets -- -D warnings
```
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-app
git commit -m "feat(ata-app): add autostart, ARGB32 tray icons, zbus GNOME Shell bridge, and headless viewmodels"
```

---

### Task 5: `ata-app` `ksni` Auto-Fallback Tray & GTK4/Libadwaita 3-Page Desktop Window

**Files:**
- Create: `rust/crates/ata-app/src/{tray.rs,window.rs,page_voice.rs,page_history.rs,page_doctor.rs}`
- Modify: `rust/crates/ata-app/src/lib.rs`
- Test: `rust/crates/ata-app/src/tray.rs`

**Interfaces:**
- Consumes: Task 4 modules + `ata_core::{AppState, HistoryStore, AudioRecorderFactory, save_config}` + `ata_wayland::{DoctorReport, GnomeExtensionStatus, enable_koe_gnome_extension}`.
- Produces:
  - `pub enum BackendCommand { RecheckDoctor, CancelRecording, RetryRecording, ReloadConfig(Box<Config>), Quit }`
  - `pub struct AppLaunchHooks`: carries `state: Arc<AppState>`, `history: Arc<HistoryStore>`, `recorder_factory: Arc<dyn AudioRecorderFactory>`, `doctor_rx: watch::Receiver<DoctorReport>`, `config_path: PathBuf`, `key_path: Option<PathBuf>`, `backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>`, `shutdown: CancellationToken`, `tokio_handle: tokio::runtime::Handle`.
  - `pub fn run_gtk_app(hooks: AppLaunchHooks, start_background: bool) -> i32` (runs `AdwApplication` with `org.silverkurali.Koe`, `ApplicationFlags::HANDLES_COMMAND_LINE`, single-instance activation, `app.hold()`, `close-request` -> hide, `gio::Notification` on error).

- [ ] **Step 1: Write failing unit tests in `tray.rs` (includes Review Focus #3)**

Tests:
1. `tray::tests::fallback_tray_suppresses_when_gnome_extension_attaches_and_restores_on_detach`: exercises the pure controller logic deciding whether `ksni` should be active (`!extension_attached`) and verifying menu checkmarks & status label reflect `ShellSnapshot`.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-app tray::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `tray.rs`, `page_voice.rs`, `page_history.rs`, `page_doctor.rs`, `window.rs`, and `run_gtk_app` in `lib.rs`**

Key GTK4/Libadwaita implementation rules:
- Use `adw::Application::builder().application_id("org.silverkurali.Koe").flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE).build()`.
- In `connect_command_line`: check if `--background` is in `cmd.arguments()`; initialize primary window/runtime once (`OnceCell` inside closure, never global static); if remote invocation has `--background`, return `0` without presenting; if interactive, call `window.present()` (and navigate to Diagnostics page if `!doctor_report.healthy()`).
- Hold application alive with `let hold_guard = app.hold();` stored in the window/app state and dropped only on explicit `Quit`!
- In `window.connect_close_request`: call `win.set_visible(false); glib::Propagation::Stop`.
- Bridge Tokio `watch`/`broadcast` channels into GTK4 main thread via `async_channel` + `glib::MainContext::default().spawn_local(...)` so GTK thread NEVER blocks!
- `page_voice.rs`: status banner + live partial preview + Cancel/Retry buttons + stats strip + Voice settings (`enabled`, `auto_submit`, `capsule_enabled`, `capsule_position`, `autostart`, `notify_on_error`, Hotkey Capture modal dialog using `gtk4::EventControllerKey`, `mode`, async PipeWire `device` combo + refresh, `gain`, `stop_delay_ms`, `hotwords`) + Doubao ASR `AdwPasswordEntryRow` (`App Key`, `Access Key`) & `Resource ID` + Save button with `adw::Toast`.
- `page_history.rs`: summary metrics, `SearchEntry`, newest-first `gtk4::ListBox` rows with one-click Copy (`display.clipboard().set_text`), selection checkboxes, Delete Selected, Date-Range delete popover/dialog, Export `.txt`/`.json` via `gtk4::FileDialog`.
- `page_doctor.rs`: renders `DoctorReport` checks with status icon, detail, fix text + Copy button, inline **"一键启用 GNOME 原生扩展"** button when `GnomeExtensionStatus::InstalledDisabled`, **"重新检查"** button sending `BackendCommand::RecheckDoctor`, and scrollable live log `gtk4::TextView` fed from `AppState::log_rx()`.

- [ ] **Step 4: Run tests & clippy to verify pass**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml -p ata-app
cargo clippy --manifest-path rust/Cargo.toml -p ata-app --all-targets -- -D warnings
```
Expected: PASS, 0 warnings (full GTK4 + Libadwaita + zbus + ksni compilation verified!).

- [ ] **Step 5: Commit**

```bash
git add rust/crates/ata-app
git commit -m "feat(ata-app): implement GTK4/Libadwaita 3-page app and ksni auto-fallback tray"
```

---

### Task 6: Thin `ata-cli` (`koe` Binary) & Supervised Live Recovery (`BackendSupervisor`)

**Files:**
- Delete: `rust/crates/ata-cli/src/{lock.rs,install.rs,session.rs}`
- Create: `rust/crates/ata-cli/src/supervisor.rs`
- Modify: `rust/Cargo.toml` (re-add `crates/ata-cli`, point `ata-app` workspace dep, drop `ata-ui`)
- Modify: `rust/crates/ata-cli/Cargo.toml`
- Modify: `rust/crates/ata-cli/src/main.rs`
- Test: `rust/crates/ata-cli/src/{supervisor.rs,main.rs}`

**Interfaces:**
- Consumes: `ata_core`, `ata_asr`, `ata_wayland`, `ata_app`.
- Produces: `koe` binary accepting ONLY `--background`, `--doctor`, `--config <PATH>`, `--verbose`, `-h/--help`, `-V/--version`.
- `BackendSupervisor`: owns child `CancellationToken` + `JoinHandle`s for `EvdevHotkeyBackend` and `VoiceCoordinator`, injectable `doctor_fn` + `starter_fn` for unit testing.

- [ ] **Step 1: Write failing unit tests in `supervisor.rs` and `main.rs` (includes Review Focus #4)**

Tests:
1. `supervisor::tests::gates_backend_when_doctor_unhealthy_and_recovers_live_on_recheck`: starts with unhealthy doctor (asserts starter count == 0), flips mock doctor to healthy and triggers `recheck_and_reconcile()` (asserts starter count == 1 without restarting process!), flips unhealthy again (asserts previous backend cancelled cleanly!).
2. `main::tests::config_mutation_event_filter_rejects_reads_and_accepts_writes` (preserved regression test!).

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path rust/Cargo.toml -p ata-cli`
Expected: FAIL.

- [ ] **Step 3: Implement `supervisor.rs` and lean `main.rs`**

- Parse `--doctor`, `--background`, `--config`, `--verbose` via `clap`.
- `--doctor` runs **before** GTK initialization (works cleanly over SSH/headless), prints `run_doctor(&cfg, ...).format_report()`, exits `0` if healthy else `1`.
- GUI mode:
  - Init file tracing to `/tmp/koe.log`.
  - Safe `migrate_plaintext_secrets` + `load_config`.
  - Build Tokio runtime on background thread, spawn:
    1. `notify` parent-dir config watcher (filtered to mutations only).
    2. `HistoryStore` subscriber on `AppState::transcription_rx()`.
    3. `BackendSupervisor` (initial `run_doctor` + command loop handling `RecheckDoctor`, `CancelRecording` -> synthetic `Escape`, `RetryRecording` -> synthetic `R`, `ReloadConfig`, `Quit`).
  - Hand control to `ata_app::run_gtk_app(hooks, cli.background)` on the main thread; on exit, cancel `shutdown` and drain Tokio runtime cleanly.

- [ ] **Step 4: Run full workspace tests & clippy**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
```
Expected: ALL workspace tests PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add rust/Cargo.toml rust/Cargo.lock rust/crates/ata-cli
git commit -m "feat(ata-cli): wire GTK4 koe binary with BackendSupervisor live recovery"
```

---

### Task 7: Bundled GNOME Shell 50/51 Extension (`koe@silverkurali.org`) & Fedora RPM Packaging

**Files:**
- Create: `packaging/gnome-extension/koe@silverkurali.org/metadata.json`
- Create: `packaging/gnome-extension/koe@silverkurali.org/extension.js`
- Create: `packaging/gnome-extension/koe@silverkurali.org/stylesheet.css`
- Create: `packaging/rpm/70-koe-uinput.rules`
- Create: `packaging/rpm/koe-uinput.conf`
- Create: `packaging/rpm/org.silverkurali.Koe.desktop`
- Create: `packaging/rpm/org.silverkurali.Koe.metainfo.xml`
- Create: `packaging/rpm/org.silverkurali.Koe.svg`
- Create: `packaging/rpm/org.silverkurali.Koe-symbolic.svg`
- Create: `packaging/rpm/koe.spec`
- Create: `packaging/rpm/build-rpm.sh`

**Interfaces:**
- `extension.js` connects to Session D-Bus `org.silverkurali.Koe.Shell` (`/org/silverkurali/Koe/Shell`) matching exact method/signal signatures from Task 4 (`GetSnapshot`, `SnapshotChanged`, `RegisterExtension`, `ToggleWindow`, `ShowDiagnostics`, `SetVoiceEnabled`, `SetAutoSubmit`, `SetAutostart`, `Quit`).
- `metadata.json`: `"uuid": "koe@silverkurali.org"`, `"shell-version": ["50", "51"]`.
- `koe.spec` installs every binary, desktop, icon, metainfo, GNOME extension, udev rule (`70-koe-uinput.rules`), and `modules-load.d/koe-uinput.conf`.

- [ ] **Step 1: Write GNOME Shell 50/51 extension (`metadata.json`, `extension.js`, `stylesheet.css`)**

Ensure:
- Standard ESM imports (`resource:///org/gnome/shell/extensions/extension.js`, `resource:///org/gnome/shell/ui/main.js`, `resource:///org/gnome/shell/ui/panelMenu.js`, `resource:///org/gnome/shell/ui/popupMenu.js`, `gi://Clutter`, `gi://Gio`, `gi://GLib`, `gi://St`).
- Strictly synchronous `disable()` (destroys indicator, destroys capsule actor, unsubscribes D-Bus watcher/signal, removes any GLib pulse timeout, sends fire-and-forget `RegisterExtension(false)`).
- Capsule widget: `St.BoxLayout` styled with native `.osd-window` + `.koe-capsule`, `reactive: false`, `can_focus: false`, mounted on `Main.layoutManager.uiGroup`, positioned cleanly on primary monitor at `bottom-center` (margin 56px from bottom) or `top-center` (margin 48px from top), smooth Clutter ease opacity/fade, pulsing red dot on `recording`, amber dot on `connecting`/`stopping`, red alert on `error`, displays live `partial_text` beside state label.
- Top bar `PanelMenu.Button`: symbolic mic icon + status dot, click/menu toggles Koe window, shows status, switches (`启用语音输入`, `自动上屏`, `开机静默启动`), `环境诊断`, `退出 Koe`.

- [ ] **Step 2: Write Fedora RPM packaging assets & `koe.spec` + `build-rpm.sh` (includes Review Focus #2)**

- `70-koe-uinput.rules`: `KERNEL=="uinput", SUBSYSTEM=="misc", GROUP="input", MODE="0660", TAG+="uaccess", OPTIONS+="static_node=uinput"`
- `koe-uinput.conf`: `uinput`
- Clean geometric SVG app icon (`org.silverkurali.Koe.svg`) & monochrome symbolic icon (`org.silverkurali.Koe-symbolic.svg`).
- `koe.spec`: `Requires: gtk4, libadwaita, pipewire-utils, wl-clipboard`, `Recommends: gnome-shell-extension-appindicator`, `BuildRequires: cargo, rust, pkgconfig(gtk4), pkgconfig(libadwaita-1)`, full `%files` and `%post` udev reload + guidance.

- [ ] **Step 3: Validate extension syntax, JSON, XML, desktop entry, and RPM spec**

Run:
```bash
jq . packaging/gnome-extension/koe@silverkurali.org/metadata.json
node --check packaging/gnome-extension/koe@silverkurali.org/extension.js
python3 -c 'import xml.etree.ElementTree as ET; ET.parse("packaging/rpm/org.silverkurali.Koe.metainfo.xml"); ET.parse("packaging/rpm/org.silverkurali.Koe.svg"); ET.parse("packaging/rpm/org.silverkurali.Koe-symbolic.svg"); print("XML/SVG OK")'
bash -n packaging/rpm/build-rpm.sh
```
Expected: All syntax/schema validations PASS with exit 0; assert `extension.js` contains no `async disable`.

- [ ] **Step 4: Commit**

```bash
git add packaging/
git commit -m "feat(packaging): add GNOME Shell 50/51 native capsule extension and Fedora RPM spec"
```

---

### Task 8: Bilingual Docs (`README.md`, `README.en.md`, `CHANGELOG.md`), Full Verification, Whole-Branch Review & PR #2

**Files:**
- Modify: `README.md`
- Modify: `README.en.md`
- Modify: `CHANGELOG.md`

- [ ] **Step 1: Update `README.md`, `README.en.md`, and `CHANGELOG.md`**

Update both READMEs to describe the final **Koe** desktop app:
- Exclusively **Fedora Linux 44 (GNOME 50)** & **Fedora Linux 45 (GNOME 51)** on Wayland — no other systems supported.
- **GTK4 + Libadwaita** native desktop App + bundled **GNOME Shell 50/51 native OSD capsule & top bar extension** (`koe@silverkurali.org`, with `ksni` fallback).
- **Doubao Streaming ASR (`doubao`)** exclusively.
- Official **Fedora RPM** installation (`sudo dnf install ./koe-*.x86_64.rpm`, `sudo usermod -aG input "$USER"`, re-login, `gnome-extensions enable koe@silverkurali.org`, `koe --doctor`, silent autostart `koe --background`).
- Local RPM build instructions (`./packaging/rpm/build-rpm.sh`).
- Preserve GPL-3.0 + no-commercial-use license and credits (`just-talk-go`).

- [ ] **Step 2: Run full workspace verification & binary inspection**

Run:
```bash
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo build --manifest-path rust/Cargo.toml --release
./rust/target/release/koe --help
./rust/target/release/koe --doctor
ldd ./rust/target/release/koe
```
Expected:
- All workspace tests PASS, 0 clippy warnings.
- Release binary builds cleanly; `ldd` shows `libgtk-4` and `libadwaita-1` with **zero `libssl`/`libcrypto` (OpenSSL) and zero `libgtk-3` (GTK3)** linkage!
- `--help` shows only `--background`, `--doctor`, `--config`, `--verbose`, `-h`, `-V`.
- `--doctor` prints Fedora 44–45 Wayland GNOME 50/51 diagnostics (with Doubao ASR & `koe@silverkurali.org` checks).

- [ ] **Step 3: Commit docs, run whole-branch review & fix pass, push & open PR #2**

```bash
git add README.md README.en.md CHANGELOG.md
git commit -m "docs: update README and changelog for Koe GNOME 50/51 App, Doubao ASR, and RPM"
git push -u origin feat/koe-gnome-app
gh pr create --base main --head feat/koe-gnome-app --title "feat: Koe GTK4/Libadwaita GNOME 50/51 app, native OSD capsule extension, Doubao-only ASR, and Fedora RPM"
```
