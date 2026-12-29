# Koe — Fedora Linux 44–45 GNOME Wayland Desktop App Design

**Date:** 2026-12-28  
**Target Platform:** Exclusively **Fedora Linux 44 (GNOME 50)** and **Fedora Linux 45 (GNOME 51)** on **Wayland** — all other distros, desktops/compositors (X11, KDE Plasma, Sway, Hyprland, etc.), macOS, and Windows are unsupported.  
**ASR Provider:** Exclusively **Doubao Streaming ASR (`doubao`, ByteDance Volcengine)** — all other 11 legacy ASR providers are removed.  
**Distribution:** Official **Fedora RPM** (`sudo dnf install ./koe-*.x86_64.rpm`)  
**Workspace:** `./rust/` (standalone Cargo workspace, Rust edition 2024) + `./packaging/gnome-extension/` + `./packaging/rpm/`

---

## 1. Intent & Why

**Koe (`koe`)** is a lightweight, always-resident voice-to-text input method built for **vibe coding** and **chat applications**.

During daily use, the user stays focused on their IDE, terminal, or chat app:
- Koe launches silently at login into the GNOME top bar (`koe --background`), showing no window on startup.
- Pressing or holding the global hotkey captures speech via PipeWire, streams it in real time to **Doubao Streaming ASR**, displays a **native GNOME Shell OSD capsule** (frosted dark pill with pulsing recording dot + live streaming partial text preview, zero focus stealing), and submits the final text straight into the focused input field via `/dev/uinput` (`Shift+Insert`).
- Clicking the top bar icon opens the native GTK4/Libadwaita preferences & transcription history window so the user can configure Doubao credentials, adjust hotkeys/hotwords (project/code terms), choose capsule position, browse/copy/export history, or run environment diagnostics. Closing the window hides it back to the background without stopping the voice engine.

The previous Ratatui TUI, Axum WebUI, Unix PTY (`--d`/`--di`) sessions, wlroots `zwlr_layer_shell_v1` overlay, `wtype`, and 11 non-Doubao ASR providers are removed completely.

---

## 2. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **A. GTK4 + Libadwaita App + Bundled GNOME Shell 50/51 Extension + `ksni` Fallback + Fedora RPM** | Native GNOME app (`AdwApplication`, `AdwNavigationSplitView`) + ~180-line ESM GNOME Shell 50/51 companion extension (`koe@silverkurali.org`) for native OSD capsule & top bar icon over Session D-Bus + pure-Rust `ksni` fallback when extension is disabled + RPM packaging. | 100% native Fedora 44/45 (GNOME 50/51) visual integration (OS-identical OSD pill, zero focus steal, always-on-top even over fullscreen, live partial transcript preview, native top bar indicator without needing third-party AppIndicator, tiny ~20–30 MB RAM footprint). Requires enabling extension once after RPM install (shares the single re-login already needed for `input` group). | **Selected** |
| **B. Pure-Rust GPU GUI (`iced` / `egui`) + `ksni` Tray (no capsule)** | Self-drawn UI in pure Rust with no GTK build headers. | Non-native appearance on GNOME; CJK IME / HiDPI friction; cannot render a non-focus-stealing positioned overlay capsule on GNOME Mutter. | Rejected |
| **C. Tauri / Electron Webview App** | HTML/CSS/JS inside WebKitGTK or Chromium. | Heavy memory footprint for an always-resident voice input tool; cannot render a positioned Mutter overlay capsule; WebKitGTK Wayland GPU quirks. | Rejected |

---

## 3. Goals, Non-Goals & Anti-Goals

### Goals
1. **Native GNOME App (`org.silverkurali.Koe`)**:
   - Built with `gtk4` (`v4_12`) + `libadwaita` (`v1_4`) so it compiles on Ubuntu 24.04 devboxes/CI (GTK 4.14 / Libadwaita 1.5) and runs natively on Fedora Linux 44–45 (GTK 4.18+ / Libadwaita 1.7+).
   - Automatic dark/light theme, GNOME accent color, HiDPI fractional scaling, and native Wayland IBus/Fcitx5 CJK input.
2. **Silent Login Autostart & Background-First Lifecycle**:
   - `koe --background` starts silently in the background with no main window shown.
   - Left-clicking the native GNOME top bar icon (or `ksni` fallback tray icon) toggles/presents the main window; clicking the window close button (`X`) hides the window to background while keeping the voice engine running.
   - Single-instance GNOME desktop activation via `AdwApplication` (`org.silverkurali.Koe`, `HANDLES_COMMAND_LINE`): launching `koe` again from GNOME Activities or terminal raises the already-running window; launching `koe --background` when already running exits `0` silently without popping up the window.
   - In-app autostart toggle manages `~/.config/autostart/koe.desktop` (`Exec=koe --background`).
3. **Native GNOME Shell 50/51 Companion Extension (`koe@silverkurali.org`) + Session D-Bus Bridge**:
   - Shipped inside the same Fedora RPM at `/usr/share/gnome-shell/extensions/koe@silverkurali.org/` (`metadata.json` with `"shell-version": ["50", "51"]`, standard ESM `extension.js` with strictly synchronous `disable()` per GNOME 51 requirements, and `stylesheet.css`).
   - **Native GNOME OSD Capsule** (mounted on `Main.layoutManager.uiGroup`, `reactive: false` for 100% click-through & zero focus stealing, always-on-top even over fullscreen):
     - Reuses GNOME Shell's native `.osd-window` / St frosted pill styling (rounded pill, subtle border, system font, smooth Clutter ease-in/ease-out opacity + slide animation, respects `enable-animations`).
     - Supports configurable position: `bottom-center` (default) or `top-center` (persisted under `[app] capsule_position` and `[app] capsule_enabled`).
     - Live visual states:
       - `Recording`: pulsing red dot + `"正在录音"` + **live Doubao streaming partial text preview** (truncated smoothly to recent tail so it fits cleanly in one pill line!).
       - `Connecting`: amber dot + `"正在连接…"`
       - `StoppingDelayed` / `Stopping`: amber dot + `"正在识别…"` + latest partial text if present.
       - `Error`: red alert dot + concise error detail (`"…（按 R 重试）"`).
       - `Idle`: smoothly fades out and hides.
   - **Native GNOME Top Bar Indicator (`PanelMenu.Button`)**:
     - Placed cleanly in the GNOME right status area with symbolic microphone icon + colored status dot (idle / dimmed when disabled / amber busy / red recording / red error).
     - Left-click (or top menu item **"打开 Koe / 隐藏窗口"**) toggles the main window; dropdown menu provides:
       1. 打开 Koe / 隐藏窗口
       2. Status summary (non-interactive label, e.g. `状态：待机 (F9)` or `状态：需要处理环境诊断`)
       3. Separator
       4. 启用语音输入 (switch)
       5. 自动上屏 (switch)
       6. 开机静默启动 (switch)
       7. Separator
       8. 环境诊断 (opens Diagnostics page)
       9. 退出 Koe (clean shutdown)
   - **Session D-Bus Service (`zbus` on `org.silverkurali.Koe.Shell`, object `/org/silverkurali/Koe/Shell`)**:
     - Exposed by the Rust `koe` process (runs inside Tokio — zero C bindings).
     - Properties & signals pushed on every status/partial-text/config/doctor change:
       - `State`: string (`idle` | `connecting` | `recording` | `stopping_delayed` | `stopping` | `error` | `doctor_error`)
       - `Detail`: string
       - `PartialText`: string (live Doubao streaming partial transcript emitted via `AppState::partial_text`)
       - `Hotkey`: string
       - `VoiceEnabled`: bool
       - `AutoSubmit`: bool
       - `Autostart`: bool
       - `CapsuleEnabled`: bool
       - `CapsulePosition`: string (`bottom-center` | `top-center`)
       - Signal: `SnapshotChanged(s state, s detail, s partial_text, s hotkey, b voice_enabled, b auto_submit, b autostart, b capsule_enabled, s capsule_position)`
     - Methods callable by the GNOME extension:
       - `GetSnapshot() -> (s, s, s, s, b, b, b, b, s)`
       - `ToggleWindow()`, `ShowDiagnostics()`, `SetVoiceEnabled(b)`, `SetAutoSubmit(b)`, `SetAutostart(b)`, `Quit()`
       - `RegisterExtension(b active)` — lets Koe know when the native GNOME Shell extension is actively attached (automatically suppressing the `ksni` fallback tray icon so the top bar never shows duplicate icons!).
   - **`ksni` Fallback Tray**:
     - Pure-Rust StatusNotifierItem tray icon (ARGB32 rendered icons + identical menu) automatically runs when the GNOME Shell extension is **not** attached (e.g., user already has AppIndicator installed and hasn't enabled `koe@silverkurali.org` yet), and hides cleanly whenever the native GNOME extension registers!
4. **Main Window (3-Page `AdwNavigationSplitView`)**:
   - **Page 1 — 语音与豆包 ASR (Voice & Doubao ASR)**:
     - Live status banner (`VoiceState` badge, detail text, live partial text preview, stop-delay / error countdown, **取消** button while recording, **重试** button while in error; or warning banner linking to Diagnostics when `!doctor_healthy`) + usage metrics strip (total sessions, total chars, avg CPM, recent CPM).
     - **语音设置 (`AdwPreferencesGroup`)**:
       - `AdwSwitchRow`: 启用语音输入 (`voice.enabled`), 自动上屏 (`voice.auto_submit`), 显示原生语音胶囊 (`app.capsule_enabled`), 开机静默到托盘 (`app.autostart`), 出错时系统通知 (`app.notify_on_error`).
       - `AdwComboRow`: 胶囊位置 (`bottom-center` 底部居中 / `top-center` 顶部居中).
       - **热键 (`push_to_talk`)**: displays current combo + **按键捕获** button (modal dialog capturing GTK4 key events, validating via `validate_voice_hotkey`, plus manual text entry fallback for GNOME-intercepted combos like `Alt+Super`).
       - `AdwComboRow`: 录音模式 (`toggle` / `hold`), 输入设备 (async PipeWire `wpctl status -n` / `pactl` / `arecord` + **刷新设备** button + custom entry).
       - `AdwSpinRow`: 软件增益 (`gain`, `0..=10`), 停止延迟 (`stop_delay_ms`, `0..=5000`).
       - `AdwEntryRow`: 识别热词 (`hotwords`, comma-separated project/code terms forwarded to Doubao `corpus.context`).
     - **豆包流式 ASR (`AdwPreferencesGroup`)**:
       - `AdwPasswordEntryRow`: `App Key` (`app_key`)
       - `AdwPasswordEntryRow`: `Access Key` (`access_key`)
       - `AdwEntryRow`: `Resource ID` (`resource_id`, default `volc.bigasr.sauc.duration`)
       - Explicit **保存配置** action (and auto-save on toggles), persisting encrypted AES-256-GCM `enc:` values to `~/.config/koe/config.toml` with toast feedback.
   - **Page 2 — 转写历史 (History)**:
     - Summary metrics (total entries, total chars, total audio duration).
     - Live search bar filtering entries by text (case-insensitive substring).
     - Scrollable list (newest first) showing timestamp, duration, char count, recognized text, one-click **复制** button, and selection checkboxes + **删除选中** / **按日期删除** actions.
     - Export `.txt` / `.json` via native `gtk4::FileDialog`.
   - **Page 3 — 环境诊断与日志 (Diagnostics & Logs)**:
     - Runs Fedora 44–45 Wayland GNOME Doctor asynchronously, displaying each check (`✓` / `!` / `✗`, detail, fix command with one-click **复制命令** button, plus an inline **一键启用 GNOME 原生扩展** button when `koe@silverkurali.org` is installed but disabled) + **重新检查** button (triggers live `BackendSupervisor` recovery!).
     - Live scrollable log viewer fed from `AppState::recent_logs()` + `AppState::log_rx()` (capped at 200 lines) + **复制日志** / **清空视图** actions.
5. **Doubao-Only Slim `ata-asr` Crate & Data-Safe Config Preservation**:
   - Retains `ata_core::AsrClient` and `ata_core::AsrRegistry` traits cleanly, registering **only** `"doubao"` (`DoubaoClient`, Volcengine BigModel binary WebSocket v3 + gzip + hotwords context, `rustls`-only `tokio-tungstenite`).
   - `VoiceCoordinator` publishes live partial ASR results (`!res.is_final`) into `AppState::set_partial_text(...)` (cleared on stop/idle/cancel) so both the main window and the GNOME native OSD capsule show real-time streaming text!
   - Removes all 11 other provider modules (`openai_realtime`, `openai_whisper`, `mimo`, `xfyun_*`) and drops unused workspace dependencies (`reqwest`, `hmac`, `sha1`, `sha2`, `md-5`, `axum`, `rust-embed`, `tower`, `ratatui`, `crossterm`, `wayland-client`, `wayland-protocols-wlr`).
   - **Non-destructive config handling**:
     - `ata-core/src/config.rs` keeps its full `AsrProviderConfig` schema + `extra` + AES-256-GCM encryption/decryption intact so saving from Koe NEVER wipes preserved non-Doubao entries or their encrypted keys.
     - `Config::resolve_doubao_provider()` resolves directly to the `type == "doubao"` entry (preferring `default == true`, else first `type == "doubao"`), falling back to legacy `[voice]` `app_key`/`access_key`/`resource_id`.
     - Saving Doubao settings from the GUI updates (or inserts) the canonical `type = "doubao"` entry with `default = true`, sets `default = false` on any preserved legacy non-Doubao entries, and clears legacy `[voice]` secret fields.
6. **Strict Fedora Linux 44–45 Wayland GNOME Exclusivity**:
   - `ata-wayland::doctor` validates:
     1. **Fedora 44–45 OS check** (`/etc/os-release`: `ID=fedora` and `VERSION_ID` is `44` or `45`) — `Severity::Required`.
     2. **Wayland + GNOME session** (`WAYLAND_DISPLAY` / `XDG_SESSION_TYPE=wayland` and `XDG_CURRENT_DESKTOP` contains `GNOME`) — `Severity::Required`.
     3. **Evdev keyboard access** (`/dev/input/event*` keyboard readable, `input` group check) — `Severity::Required`.
     4. **PipeWire audio capture** (`pw-record` from `pipewire-utils`, fallback `arecord` from `alsa-utils`) — `Severity::Required`.
     5. **Wayland clipboard** (`wl-copy` & `wl-paste` from `wl-clipboard`) — `Severity::Required`.
     6. **GNOME auto-submit (`/dev/uinput`)** (writable `/dev/uinput` + `70-koe-uinput.rules` guidance) — `Severity::Required` when `voice.auto_submit == true`, `Severity::Warning` when `voice.auto_submit == false`.
     7. **GNOME 原生胶囊与顶栏扩展 (`koe@silverkurali.org`)** (checks `/usr/share/gnome-shell/extensions/koe@silverkurali.org` or `~/.local/share/gnome-shell/extensions/koe@silverkurali.org` AND `org.gnome.shell enabled-extensions`; falls back to noting `gnome-shell-extension-appindicator` if enabled) — `Severity::Warning`.
     8. **Secret encryption & key permissions** (`~/.config/koe/config.toml` no plaintext secrets + `~/.config/koe/key` mode `0600`) — `Severity::Warning`.
     9. **Doubao ASR credentials** (`resolve_doubao_provider()` has non-empty `app_key` and `access_key`) — `Severity::Warning`.
   - Removes `overlay.rs`, `wtype` execution path, and KDE Plasma branching from `ata-wayland`.
7. **Official Fedora RPM Packaging (`packaging/rpm/`)**:
   - `packaging/rpm/koe.spec` installs:
     - `/usr/bin/koe`
     - `/usr/share/applications/org.silverkurali.Koe.desktop`
     - `/usr/share/icons/hicolor/scalable/apps/org.silverkurali.Koe.svg`
     - `/usr/share/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg`
     - `/usr/share/metainfo/org.silverkurali.Koe.metainfo.xml`
     - `/usr/share/gnome-shell/extensions/koe@silverkurali.org/{metadata.json,extension.js,stylesheet.css}`
     - `/usr/lib/udev/rules.d/70-koe-uinput.rules` (ordered before `73-seat-late.rules` so `TAG+="uaccess"` activates!)
     - `/usr/lib/modules-load.d/koe-uinput.conf` (contains `uinput`)
   - `70-koe-uinput.rules`:
     ```udev
     KERNEL=="uinput", SUBSYSTEM=="misc", GROUP="input", MODE="0660", TAG+="uaccess", OPTIONS+="static_node=uinput"
     ```
   - Declares `Requires: gtk4, libadwaita, pipewire-utils, wl-clipboard` and `Recommends: gnome-shell-extension-appindicator` (since Koe's own bundled GNOME Shell 50/51 extension provides both the native top bar indicator and OSD capsule natively without needing a third-party extension!).
   - `%post` loads `uinput` (`modprobe uinput` best-effort), reloads udev (`udevadm control --reload-rules && udevadm trigger /dev/uinput`, best-effort), and prints post-install steps (`sudo usermod -aG input "$USER"`, re-login, `gnome-extensions enable koe@silverkurali.org`).
   - Includes `packaging/rpm/build-rpm.sh` for repeatable RPM builds on Fedora 44–45.

### Non-Goals
- No TUI (`ratatui`, `crossterm`), no WebUI (`axum`, `rust-embed`, `tower`), no Unix PTY sessions (`--d`, `--di`, `--list`, `--detach`, `--server`), no `--install` self-copy command.
- No OpenAI, Xiaomi MiMo, or iFlytek ASR providers.
- No `zwlr_layer_shell_v1` overlay, no `wtype`, no KDE/Sway/Hyprland/X11/macOS/Windows support.

### Anti-Goals
- Never block the GTK4 main loop on network I/O, PipeWire recording, uinput paste, or disk crypto/watcher operations.
- Never terminate the process when the user clicks the main window close button (`X`); hide to background instead.
- Never write `async disable()` in the GNOME Shell extension (GNOME 51 explicitly throws on async `disable()`).
- Never allow the GNOME OSD capsule to grab keyboard focus (`reactive: false`, no `pushModal`).
- Never show duplicate top bar icons when both the native Koe extension and AppIndicator are enabled (`RegisterExtension(true)` hides `ksni` cleanly).
- Never overwrite `~/.config/koe/config.toml` with plaintext secrets, unverified migrations, or dropped legacy provider keys.
- Never call `EVIOCGRAB` on `/dev/input/event*`.
- Never link OpenSSL (`rustls`-only TLS) or GTK3 (`ksni` + `zbus` are pure Rust).
- Never introduce process-wide mutable globals; share state via `Arc<AppState>` and channels.

---

## 4. Workspace & Module Architecture

```text
rust/
├── Cargo.toml
└── crates/
    ├── ata-core/          # Domain types, TOML config (+ [app], resolve_doubao_provider), AES-256-GCM crypto,
    │                      # KeyStateTracker, AppState (+ partial_text), VoiceCoordinator, HistoryStore
    ├── ata-asr/           # Slim Doubao-only crate: BuiltinAsrRegistry + doubao.rs + util.rs (rustls WS)
    ├── ata-wayland/       # Fedora 44-45 GNOME Wayland backend:
    │                      #   env.rs (os-release Fedora 44-45, GNOME Wayland, extension checks)
    │                      #   hotkey.rs (async evdev O_RDONLY|O_NONBLOCK|O_CLOEXEC, 2ms dedup)
    │                      #   recorder.rs (pw-record/wpctl/pactl/arecord + odd-byte carry + gain)
    │                      #   clipboard.rs (wl-copy / wl-paste --type text with 1s timeout)
    │                      #   autotype.rs (direct /dev/uinput Shift+Insert + clipboard save/restore)
    │                      #   doctor.rs (Fedora 44-45 GNOME + extension + Doubao diagnostics)
    ├── ata-app/           # GTK4 + Libadwaita desktop app + D-Bus Shell bridge + ksni fallback tray:
    │                      #   lib.rs (AppLaunchConfig & run_app entry)
    │                      #   autostart.rs (~/.config/autostart/koe.desktop sync)
    │                      #   dbus_shell.rs (zbus org.silverkurali.Koe.Shell service + snapshot broadcast)
    │                      #   tray_icon.rs (pure-Rust ARGB32 tray icons for Idle/Rec/Busy/Err)
    │                      #   tray.rs (ksni StatusNotifierItem fallback service + auto-hide when ext active)
    │                      #   viewmodel.rs (headless testable controllers: Doubao save, hotkey capture,
    │                      #                 history search/delete/export, doctor formatting, capsule preview)
    │                      #   window.rs (AdwApplication, AdwApplicationWindow, AdwNavigationSplitView,
    │                      #              close-request -> hide, single-instance D-Bus activation)
    │                      #   page_voice.rs (status, partial preview, stats, hotkey capture, voice+Doubao)
    │                      #   page_history.rs (search, copy, multi/date delete, FileDialog export)
    │                      #   page_doctor.rs (doctor checks + enable-ext button + copy fix + live logs)
    └── ata-cli/           # Thin `koe` binary entry point:
                           #   main.rs (clap: --background, --doctor, --config, --verbose;
                           #            /tmp/koe.log tracing; safe secret migration;
                           #            notify parent-dir config watcher; BackendSupervisor <-> GTK4 App)
packaging/
├── gnome-extension/
│   └── koe@silverkurali.org/
│       ├── metadata.json       # uuid: koe@silverkurali.org, shell-version: ["50", "51"]
│       ├── extension.js        # Native GNOME 50/51 ESM: OSD capsule + Top Bar indicator + D-Bus proxy
│       └── stylesheet.css      # Native GNOME OSD frosted pill + recording pulse styles
└── rpm/
    ├── koe.spec
    ├── build-rpm.sh
    ├── 70-koe-uinput.rules
    ├── koe-uinput.conf
    ├── org.silverkurali.Koe.desktop
    ├── org.silverkurali.Koe.metainfo.xml
    ├── org.silverkurali.Koe.svg
    └── org.silverkurali.Koe-symbolic.svg
```

### Runtime Threading, BackendSupervisor & D-Bus Shell Bridge

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ GNOME Shell 50/51 (`koe@silverkurali.org` — native St/Clutter)          │
│  - OSD Capsule on `uiGroup` (reactive=false, bottom/top center,         │
│    pulsing red dot + live Doubao partial transcript)                    │
│  - Native Top Bar PanelMenu.Button (click -> ToggleWindow, quick menu)  │
└───────────────────────────────▲─────────────────────────────────────────┘
                                │ Session D-Bus (`org.silverkurali.Koe.Shell`)
┌───────────────────────────────▼─────────────────────────────────────────┐
│ Background Tokio Runtime (owned by primary `koe` instance)              │
│  - zbus D-Bus service (`org.silverkurali.Koe.Shell`)                    │
│  - ksni TrayService (auto-hidden whenever native extension registers)   │
│  - notify parent-dir config watcher (mutation events only)              │
│  - HistoryStore subscriber (transcription_rx -> history.json + refresh) │
│  - BackendSupervisor:                                                   │
│      * Evaluates `run_doctor`: Healthy -> EvdevHotkey + VoiceCoordinator│
│      * Unhealthy -> gated, publishes doctor_healthy=false               │
│      * RecheckDoctor -> live in-process start on recovery!              │
│      * Synthetic Escape / R injection for Cancel / Retry UI actions     │
└───────────────────────────────▲─────────────────────────────────────────┘
                                │ async_channel / tokio channels
┌───────────────────────────────▼─────────────────────────────────────────┐
│ Main Thread (GTK4 / GLib MainLoop — AdwApplication org.silverkurali.Koe)│
│  - Single-instance D-Bus activation (`HANDLES_COMMAND_LINE`)            │
│  - Close button (`close-request`) -> hide window                        │
│  - 3-page AdwNavigationSplitView + gio::Notification on error           │
└─────────────────────────────────────────────────────────────────────────┘
```

### Configuration & On-Disk Schema
- Config discovery: explicit `--config`, `./config.toml`, `$XDG_CONFIG_HOME/koe/config.toml`, `~/.config/koe/config.toml`.
- Key file: `$XDG_CONFIG_HOME/koe/key` (fallback `~/.config/koe/key`), `0600`, AES-256-GCM `enc:<base64>`.
- State files: `$XDG_STATE_HOME/koe/history.json` and `stats.json` (fallback `~/.local/state/koe/`).
- Log file: `/tmp/koe.log` (`--verbose` enables `debug` level).
- `[app]` config table (all `#[serde(default)]`; legacy `[web]`/`[overlay]` sections are silently ignored on load):
  ```toml
  [app]
  autostart = false
  notify_on_error = true
  capsule_enabled = true
  capsule_position = "bottom-center"   # "bottom-center" | "top-center"
  ```

---

## 5. Decisions Made by Designer

- **Application ID & D-Bus Name**: `org.silverkurali.Koe` (app) / `org.silverkurali.Koe.Shell` (Shell bridge) / `koe@silverkurali.org` (GNOME Shell 50/51 extension UUID).
- **GTK / Libadwaita feature floor**: `gtk4 = "0.9"` (`v4_12`) and `libadwaita = "0.7"` (`v1_4`) — builds on Ubuntu 24.04 devboxes (GTK 4.14 / Libadwaita 1.5) and runs natively on Fedora 44–45 (GTK 4.18+ / Libadwaita 1.7+).
- **Bundled GNOME Shell 50/51 extension + `ksni` auto-fallback**: Native St/OSD capsule + native top bar indicator out of the box (no hard dependency on `gnome-shell-extension-appindicator`), with `ksni` fallback cleanly suppressed whenever the native extension registers over D-Bus.
- **RPM udev rule (`70-koe-uinput.rules` + `koe-uinput.conf`)**: Ordered before `73-seat-late.rules` so `TAG+="uaccess"` activates alongside `GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"`.
- **Supervised live backend recovery**: `BackendSupervisor` hard-gates evdev/voice on `Required` checks and starts the backend live in-process when **重新检查** turns healthy; `/dev/uinput` is `Warning` when `auto_submit == false`.
- **Non-destructive Doubao config save**: Preserves any non-Doubao `[[asr_providers]]` entries untouched with `default = false` while `resolve_doubao_provider()` resolves straight to Doubao.
- **Git branch**: Start from latest `origin/main` (`c69eef9`) on a new branch `feat/koe-gnome-app`.

---

## 6. Left to the Builder

- Exact Cargo crate minor/patch versions for `gtk4`, `libadwaita`, `zbus`, `ksni`, and `async-channel`.
- Exact pixel math for pure-Rust ARGB32 fallback tray icons (`tray_icon.rs`) and SVG vector paths (`org.silverkurali.Koe.svg`).
- Exact Libadwaita CSS spacing, GNOME Shell capsule CSS padding/radii, and RPM `%changelog` wording.
- Headless unit test fixtures for `viewmodel.rs`, `autostart.rs`, `dbus_shell.rs`, `tray_icon.rs`, and `doctor.rs`.
