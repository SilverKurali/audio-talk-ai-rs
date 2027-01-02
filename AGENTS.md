# AGENTS.md

This file gives coding agents concise guidance for working in this repository.

## Project

**Koe** (`koe`, App ID `org.silverkurali.Koe`) is a native desktop voice-to-text input method built in Rust with **GTK4 + Libadwaita** and a bundled **GNOME Shell 50/51** companion extension (`koe@silverkurali.org`).

### Strict Platform & Provider Scope

- **Supported OS / Desktop:** Exclusively **Fedora Linux 44 (GNOME 50)** and **Fedora Linux 45 (GNOME 51)** on **Wayland**. Do NOT add or restore support for other Linux distributions, X11, KDE Plasma, Sway/Hyprland, wlroots layer-shell, macOS, or Windows.
- **Supported ASR Provider:** Exclusively **ByteDance Volcengine Doubao Streaming ASR (`doubao`)**. Do NOT re-add other ASR providers or OpenSSL-backed HTTP/TLS dependencies.
- **Supported UI:** Exclusively the **GTK4 + Libadwaita** desktop app + **GNOME Shell OSD capsule & top bar extension** (with pure-Rust `ksni` StatusNotifierItem fallback when the extension is not enabled). Do NOT re-add TUI, WebUI, or PTY session modes.
- **Official Installation:** **Fedora RPM** (`packaging/rpm/koe.spec`, built via `packaging/rpm/build-rpm.sh`).

## Build And Test

Batch changes for one CI run on GitHub Actions. Use the existing PR check or dispatch `ci.yml` on the pushed development branch, avoiding duplicate runs. Keep test runs, RPM builds, containers, and endurance tests off the local workstation unless the user asks for local execution. The commands below are references for CI. Report usable changes as soon as they are ready.

System build dependencies: Rust/Cargo (`edition = "2024"`), `gcc`, `pkg-config`, GTK4 (`gtk4-devel` / `libgtk-4-dev`), and Libadwaita (`libadwaita-devel` / `libadwaita-1-dev`).

```bash
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo build --manifest-path rust/Cargo.toml --release --locked
./packaging/rpm/build-rpm.sh          # On Fedora 44-45 or inside a Fedora container
make check                            # Tests, clippy, and GNOME extension/script syntax checks
```

Runtime CLI options (keep strictly minimal):

```bash
koe                     # Launch/focus GTK4 main window (single-instance via org.silverkurali.Koe)
koe --background        # Silent background start (used by ~/.config/autostart/koe.desktop)
koe --doctor            # Run Fedora 44-45 GNOME Wayland environment diagnostics and exit
koe --config <PATH>     # Override config.toml path
koe --verbose           # Enable verbose debug logging to /tmp/koe.log
```

## Architecture

Workspace root: `rust/Cargo.toml` (version `0.4.0`):

- `rust/crates/ata-core`: TOML config (`~/.config/koe/config.toml`, including `[clipboard]`), AES-256-GCM secret encryption (`~/.config/koe/key`, `0600`), non-destructive Doubao credential updates, hotkey parsing/validation/tracking, `AppState` (including `partial_text` streaming watch channel, stats, ring logs), `HistoryStore` (`~/.local/state/koe/history.json`), and `VoiceCoordinator` (recording, streaming ASR, single-dispatch final output, `Esc` cancel, `R` retry).
- `rust/crates/ata-asr`: Doubao SAUC v3 binary WebSocket streaming ASR client using `tokio-tungstenite` + `rustls` (zero OpenSSL).
- `rust/crates/ata-wayland`: Fedora 44–45 `/etc/os-release` & GNOME Wayland + extension detection (`env.rs`), 9-check environment diagnostics (`doctor.rs`), read-only non-blocking `/dev/input/event*` evdev hotkeys with 2ms dedup (`hotkey.rs`), PipeWire `pw-record` capture (`recorder.rs`), `wl-copy`/`wl-paste` clipboard (`clipboard.rs`), and direct `/dev/uinput` `Shift+Insert` voice auto-submit plus `copy_clipboard` (with double-layer `ClipboardSuppressor`: 750 ms post-restore cooldown + 3 s SHA-256 content-hash suppression, and 2 s suppression for restored prior clipboard) plus `Ctrl+V` paste helper (`autotype.rs`).
- `rust/crates/ata-app`: GTK4 + Libadwaita 4-page desktop app (`window.rs` including bottom-left sidebar `退出 Koe` button, `page_voice.rs`, `page_history.rs`, `page_clipboard.rs`, `page_doctor.rs`), `KOE-CopyLite` (`koe-copylite-core` with `portal` feature / `koe-copylite-ui`) GNOME `GlobalShortcuts` v2 Portal shortcut management + native Shell overlay toggle with GTK4 Style B fallback popup and clipboard history bridge (`clipboard_bridge.rs`), `zbus` Session D-Bus bridge `org.silverkurali.Koe.Shell` (`dbus_shell.rs`, including `OpenClipboardPage`), pure-Rust `ksni` fallback tray auto-suppressed when the native extension attaches (`tray.rs`, `tray_icon.rs`), autostart `.desktop` management (`autostart.rs`), and headless viewmodels (`viewmodel.rs`).
- `rust/crates/ata-cli`: Thin `koe` binary entrypoint (`main.rs`) and `BackendSupervisor` (`supervisor.rs`) providing doctor gating, live recovery on recheck/config change, and bounded exponential backoff.
- `packaging/gnome-extension/koe@silverkurali.org/`: GNOME Shell 50/51 ESM extension (`extension.js`, `clipboardBridge.js`, `clipboardPopup.js`, `metadata.json`, `stylesheet.css`) rendering the native `.osd-window` non-reactive live-transcript capsule, top bar `PanelMenu.Button` (with `历史剪贴板` shortcut), native `St / uiGroup` clipboard overlay popup (zero `Meta.Window` / zero Dash-to-Dock conflict), and `org.silverkurali.Koe.ClipboardBridge` Wayland clipboard + placement snapshot + overlay + paste-routing bridge (no unofficial key-grab or GSettings hacks).
- `packaging/rpm/`: Fedora RPM spec (`koe.spec`), `build-rpm.sh`, `70-koe-uinput.rules` (ordered `< 73` before `73-seat-late.rules` for `TAG+="uaccess"`), `koe-uinput.conf`, desktop file, AppStream metainfo, and SVG icons.

## Engineering Invariants

- **Zero GTK3 / Zero OpenSSL:** Never add `libayatana-appindicator` (GTK3/GTK4 symbol clash) or OpenSSL-linked crates (`native-tls`, `openssl-sys`). Verify with `readelf -d rust/target/release/koe | grep NEEDED`.
- **GNOME Shell 50/51 Extension Safety:** `disable()` MUST be synchronous (never `async disable()`), clean up all D-Bus signals/proxies/timeouts/actors, respect `St.Settings.get().reduced_motion`, and keep the OSD capsule `reactive: false`.
- **Single-Instance Startup:** Secondary `koe` invocations must forward activation via GTK4 D-Bus and exit without spawning Tokio, `BackendSupervisor`, or config migration.
- **Voice Pipeline & Hotkey Safety:** Never block evdev or GTK main loops; dispatch final recognized text strictly once per user-stopped session; check SAUC v3 final-packet flags (`0x02`/`0x03`) rather than mid-speech sentence pauses.
- **Documentation & Licensing:** Keep `README.md` and `README.en.md` synchronized; update `CHANGELOG.md` for user-visible changes. Licensed under the custom source-available non-commercial `LicenseRef-Koe-NC-NA-1.0` (`LICENSE`), synthesizing MITNC-1.0, MITNC-1.1, and MITNA-1.0 with a strict no-commercial-use clause.
