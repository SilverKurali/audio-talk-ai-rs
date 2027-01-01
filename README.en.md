# Koe

<p>
  <a href="https://github.com/SilverKurali/koe/releases/latest"><img src="https://img.shields.io/github/v/release/SilverKurali/koe?display_name=tag&style=flat-square&color=3584e4&label=Release" alt="Latest Release"></a>
  <a href="https://github.com/SilverKurali/koe/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/SilverKurali/koe/ci.yml?branch=main&style=flat-square&label=Fedora%2044%2F45%20CI" alt="Fedora 44/45 CI"></a>
  <img src="https://img.shields.io/badge/Fedora-44%20%7C%2045-51a2da?style=flat-square&logo=fedora&logoColor=white" alt="Fedora 44 | 45">
  <img src="https://img.shields.io/badge/GNOME-50%20%7C%2051%20Wayland-4a86cf?style=flat-square&logo=gnome&logoColor=white" alt="GNOME 50 | 51 Wayland">
  <img src="https://img.shields.io/badge/Rust-GTK4%20%2B%20Libadwaita-de5833?style=flat-square&logo=rust&logoColor=white" alt="Rust GTK4 + Libadwaita">
  <img src="https://img.shields.io/badge/ASR-Doubao%20Streaming%202.0-1c71d8?style=flat-square" alt="Doubao Streaming ASR 2.0">
  <img src="https://img.shields.io/badge/Package-Fedora%20RPM-cc0000?style=flat-square" alt="Fedora RPM">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Koe--NC--NA--1.0%20(Non--Commercial)-6e40c9?style=flat-square" alt="LicenseRef-Koe-NC-NA-1.0"></a>
</p>

[中文](README.md) | [Changelog](CHANGELOG.md) | [License](LICENSE)

A native **Fedora Linux 44–45 (GNOME 50 / 51 Wayland)** voice-to-text input method built for **Vibe Coding** and **chat applications**. Written in Rust with GTK4 / Libadwaita and paired with a bundled GNOME Shell OSD voice capsule and top bar indicator — type less, speak more.

> **⚠️ Platform Exclusivity**
>
> **Koe ONLY supports Fedora Linux 44 (GNOME 50) and Fedora Linux 45 (GNOME 51) on Wayland.**
> All other Linux distributions, desktop environments / compositors (X11, KDE Plasma, Sway, Hyprland, etc.), macOS, and Windows are **NOT supported**.

> **🎙️ ASR Provider**
>
> Koe currently supports **Doubao Streaming ASR (`doubao`, ByteDance Volcengine)** only — delivering fast real-time streaming recognition with live partial text preview directly inside the native GNOME OSD capsule, plus custom hotwords tailored for Vibe Coding project names, libraries, and technical terminology.

## Screenshots & Previews

### Native GNOME Shell 50 / 51 OSD Capsule & Top Bar Menu (Desktop Preview)

![Koe GNOME Shell 50/51 native OSD voice capsule, top bar indicator menu, and Vibe Coding auto-submit preview](docs/assets/koe-gnome-osd-preview.png)

> <sub>Desktop preview illustrating the bundled `koe@silverkurali.org` GNOME Shell 50/51 extension: non-focus-stealing `.osd-window` live transcript capsule, top bar status indicator, and quick-toggle menu on Fedora 44–45 Wayland.</sub>

### GTK4 + Libadwaita Desktop App (GNOME 51 Settings-Style Captures)

| Voice Input (Live Status, Metrics & Hotkey) | Clipboard History (Full Previews & Settings Subpage) |
| :---: | :---: |
| ![Koe Voice Input page](docs/assets/koe-voice-page.png) | ![Koe Clipboard History page](docs/assets/koe-clipboard-page.png) |
| **Accuracy & Vocabulary (Doubao 2.0, Context & Hotwords)** | **Audio Capture (PipeWire Device, Gain & Stop Delay)** |
| ![Koe Accuracy & Vocabulary page](docs/assets/koe-vibe-coding-accuracy.png) | ![Koe Audio Capture page](docs/assets/koe-audio-page.png) |
| **Doubao ASR (Encrypted Auth, Presets & Live Test)** | **General & Diagnostics (Capsule, 9-Check Doctor & Logs)** |
| ![Koe Doubao ASR page](docs/assets/koe-doubao-page.png) | ![Koe General & Diagnostics page](docs/assets/koe-doctor-page.png) |
| **Transcription History (Search, Cleanup, Export & FAB)** | **About (Cloudflare Accelerated Updates & Ed25519 Verify)** |
| ![Koe Transcription History page](docs/assets/koe-history-page.png) | ![Koe About & Updater page](docs/assets/koe-about-page.png) |

#### Native `adw::NavigationView` Subpage: Clipboard Settings (GNOME GlobalShortcuts Portal v2)

![Koe Clipboard Settings subpage](docs/assets/koe-clipboard-settings-page.png)

## Features

- **Native GTK4 + Libadwaita Desktop App (`org.silverkurali.Koe`)**: Modeled after **GNOME 51 official Settings**, following light/dark theme, accent color, and HiDPI scaling automatically with an 8-item 3-group sidebar, live `Ctrl+F` settings search, bottom-left **Quit Koe (`退出 Koe`)**, and native `adw::NavigationView` subpages:
  - **Voice Input**: Live status banner and streaming partial transcript preview, usage metrics (total sessions, total characters, average & recent CPM), enable/auto-submit toggles, interactive hotkey capture, and `toggle` / `hold` modes.
  - **Clipboard History (`历史剪贴板`)**: Integrates the standalone [SilverKurali/KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite) engine with a 100% full-height history browser (with a bottom-right scroll-to-top FAB) and a dedicated settings subpage for **XDG Desktop Portal `GlobalShortcuts` v2** shortcut binding. Summons the native GNOME Shell `St / uiGroup` Style B popup (`clipboardPopup.js`, zero `Meta.Window`, zero Dash-to-Dock conflict, caret-anchored with micro-scale breathing animation) and pastes cleanly into the previous window.
  - **Transcription History**: Live search, one-click copy, multi-select and delete-by-date cleanup, scroll-to-top FAB, and `.txt` / `.json` export via native file dialog.
  - **Audio Capture**: Async PipeWire / ALSA source enumeration, custom device name, software gain (`0..=10`), and stop delay (`0..=5000 ms`) with instant save.
  - **Accuracy & Vocabulary**: **Doubao 2.0 / Vibe Coding accuracy suite** (`enable_ddc`, local zero-latency tidier, `dialog_ctx` recent context turns) plus dedicated subpages for domain prompt and hotword dictionary (one-click Vibe Coding pack, dedup, `.txt` import/export).
  - **Doubao ASR**: Doubao 2.0 / 1.0 presets, `APP ID + Access Token` & `X-Api-Key` auth (AES-256-GCM encrypted at rest), and live **Test Connection**.
  - **General & Diagnostics**: Native voice capsule toggle/position, silent login autostart, error notifications, 9-check Fedora 44–45 environment doctor (with one-click GNOME extension enable), and a dedicated **Live Logs** subpage.
  - **About & Verified Updates**: Pyramid-centered About page with one-click **Copy System Info** (Markdown) and 24-hour silent update checks (non-intrusive sidebar dot badge). Uses a **3-tier Cloudflare Workers → GitHub failover** chain that automatically matches your Fedora release (`fc44`/`fc45`) and CPU architecture (`x86_64`/`aarch64`), enforces **Ed25519 signature + streaming SHA-256 verification**, and upgrades cleanly via native `pkexec dnf upgrade`.
- **Native GNOME Shell 50 / 51 Companion Extension (`koe@silverkurali.org`)**:
  - **Native OSD Voice Capsule**: Styled with GNOME Shell's native frosted `.osd-window` pill (`bottom-center` default or `top-center`), showing a pulsing recording dot and **live Doubao streaming partial transcript preview**. Click-through (`reactive: false`), **zero focus stealing**, and always-on-top even over fullscreen apps.
  - **Native Top Bar Indicator**: Integrated cleanly into GNOME's right status area with status color dot and quick menu (show/hide window, clipboard history shortcut, toggle voice input, auto-submit, login autostart, open diagnostics, quit). Communicates over Session D-Bus (`org.silverkurali.Koe.Shell`) and automatically suppresses the pure-Rust `ksni` fallback tray icon whenever active so you never see duplicate icons.
  - **Clipboard Bridge & Native Overlay (`clipboardBridge.js` / `clipboardPopup.js`)**: Exposes `org.silverkurali.Koe.ClipboardBridge` for Wayland clipboard read/write, placement snapshots, native `St / uiGroup` popup control (zero `Meta.Window`, zero Dash-to-Dock conflict), and paste routing (zero unofficial key-grab or GSettings `toggle-message-tray` hacks).
- **Silent Login Autostart & Background-First Lifecycle**: Enabling autostart manages `~/.config/autostart/koe.desktop` (`Exec=koe --background`) so Koe starts silently in the top bar at login with no window shown. Click the top bar / tray icon to open or hide the main window; clicking the window close button (`×`) hides it back to the background without stopping voice input.
- **Global Evdev Hotkeys**: Supports `toggle` (press to start, press again to stop) and `hold` (press and hold to speak) modes, `Esc` to cancel recording, and `R` to retry the last recognition error. Includes 2 ms multi-device deduplication and read-only non-blocking listeners (never grabs input devices via `EVIOCGRAB`).
- **PipeWire Audio + Wayland Clipboard + `/dev/uinput` Auto-Submit & Double-Layer Anti-Pollution Guard**: Captures 16 kHz audio via PipeWire (`pw-record`, enumerating sources via `wpctl` / `pactl`), copies recognized text via `wl-clipboard`, and submits it straight into the focused input field via direct `/dev/uinput` `Shift+Insert` (automatically saving and restoring prior clipboard contents while applying a `750 ms` post-restore cooldown plus `3 s` SHA-256 content-hash suppression across both `paste_autotype` and `copy_clipboard` so voice dictations never pollute clipboard history).
- **Encrypted Credentials & Local State**: API credentials are encrypted at rest with **AES-256-GCM** (`enc:<base64>`) inside `~/.config/koe/config.toml` using a `0600` per-user key at `~/.config/koe/key`. Transcription history and usage stats are stored locally under `~/.local/state/koe/` (`history.json`, `stats.json`), and clipboard history is stored under `~/.local/state/koe/clipboard/`.

## Installation (Official Fedora RPM)

Download the RPM matching your architecture (`x86_64` or `aarch64`) from [GitHub Releases](https://github.com/SilverKurali/koe/releases), then run:

```bash
sudo dnf install ./koe-*.x86_64.rpm
sudo usermod -aG input "$USER"
# Log out and log back in (activates input group membership and loads the new GNOME extension)
gnome-extensions enable koe@silverkurali.org
koe --doctor
```

> **Note**: On ARM64 systems, replace `x86_64` with `aarch64` in the command above.

The official RPM automatically installs and configures:

- **Installed files**:
  - `/usr/bin/koe`
  - `/usr/share/applications/org.silverkurali.Koe.desktop`
  - `/usr/share/icons/hicolor/scalable/apps/org.silverkurali.Koe.svg` & `/usr/share/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg`
  - `/usr/share/metainfo/org.silverkurali.Koe.metainfo.xml`
  - `/usr/share/gnome-shell/extensions/koe@silverkurali.org/`
  - `/usr/lib/udev/rules.d/70-koe-uinput.rules` (sets both `TAG+="uaccess"` and `GROUP="input"`)
  - `/usr/lib/modules-load.d/koe-uinput.conf` (loads the `uinput` kernel module at boot)
- **Runtime dependencies (`Requires`)**: `gtk4`, `libadwaita`, `pipewire-utils`, `wl-clipboard` (plus `Recommends: gnome-shell-extension-appindicator` as an optional fallback tray).
- **Post-install scriptlet**: Best-effort loads `uinput` and reloads udev rules automatically.

## Build RPM from Source (Developers on Fedora 44–45)

```bash
sudo dnf install cargo rust gtk4-devel libadwaita-devel rpm-build
git clone https://github.com/SilverKurali/koe.git
cd koe
./packaging/rpm/build-rpm.sh
sudo dnf install ./build/rpmbuild/RPMS/$(uname -m)/koe-*.rpm
```

> **Note**: `build-rpm.sh` outputs RPM packages under `./build/rpmbuild/RPMS/<arch>/` by default (you can override this with `RPMBUILD_TOPDIR`, e.g., `RPMBUILD_TOPDIR=~/rpmbuild ./packaging/rpm/build-rpm.sh`). After installing, add your user to the `input` group, log out and log back in, enable `koe@silverkurali.org`, and run `koe --doctor`.

## CLI Usage

Koe uses single-instance GNOME desktop activation (`org.silverkurali.Koe`) and exposes only 4 CLI flags:

```bash
koe                     # Launch Koe and show the main window (or raise the existing window)
koe --background        # Start silently in the background without showing a window (used for autostart)
koe --doctor            # Run Fedora 44–45 GNOME Wayland environment diagnostics and exit
koe --config <PATH>     # Use a custom config.toml file path
koe --verbose           # Enable debug-level logging to /tmp/koe.log
```

## Hotkeys

| Hotkey | Action |
| --- | --- |
| Recording hotkey (default `F9`) | Start/stop recording (`toggle`) or hold to speak (`hold`) |
| Clipboard history shortcut (custom) | Toggle the Style B clipboard history popup via GNOME's official `GlobalShortcuts` v2 portal (configurable from the Clipboard History page or Settings → Keyboard) |
| `Esc` | Cancel current recording |
| `R` | Retry last recognition error |

**Hotkey Rules**:

- Supported global keys and modifier combos: `F9`, `Alt+F8`, `Alt+Super`, `Ctrl+Alt+Shift`, `Tab`, `CapsLock`, etc.
- Unsupported keys: text-producing keys (letters, digits, punctuation, Space) and single bare modifiers (combine at least two modifiers such as `Alt+Super` or pair with a function/special key).
- Use **Key Capture** in the Voice & Doubao ASR page, or pick a built-in preset / type a combo (such as `Alt+Super`) and press `Enter` or **Apply & Save** for immediate hot-reload.

## Configuration & Security

Configuration files are discovered in this order: `--config <PATH>` → `./config.toml` → `$XDG_CONFIG_HOME/koe/config.toml` → `~/.config/koe/config.toml`.

All settings can be configured from the GTK4 desktop UI with live hot-reload. If you prefer editing `~/.config/koe/config.toml` directly, here is a minimal example:

```toml
[app]
autostart = false
notify_on_error = true
capsule_enabled = true
capsule_position = "bottom-center"   # "bottom-center" | "top-center"

[voice]
enabled = true
mode = "toggle"                      # "toggle" | "hold"
push_to_talk = "F9"
language = "zh-CN"
auto_submit = true                   # true: auto-submit; false: clipboard only
gain = 0                             # software gain (0..=10)
stop_delay_ms = 0                    # stop delay in ms (0..=5000, 200–350 recommended)
enable_ddc = true                    # Doubao 2.0 cloud semantic smoothing (filler removal)
tidy_text = true                     # local sentence tidying & hotword canonical casing
recent_context_turns = 5             # recent turns sent in Doubao 2.0 dialog_ctx (0..=10)
context_prompt = "Software engineering and Vibe Coding with AI coding assistants (mixed Chinese/English technical terms, Rust, Fedora, GNOME, Wayland, Git, Docker)."
hotwords = ["Koe", "Libadwaita", "PipeWire", "Vibe Coding", "GitHub Actions"]

[clipboard]
enabled = true                       # enable KOE-CopyLite clipboard history integration (shortcut configured via GNOME GlobalShortcuts v2 portal)
auto_paste = true                    # auto-paste selected history items via /dev/uinput
max_items = 50                       # max unpinned history items to keep (1..=500)

[[asr_providers]]
name = "doubao"
type = "doubao"
default = true
# Option 1 (Classic console): Volcengine APP ID + Access Token (NOT Secret Key)
app_key = "your_volcengine_app_id"
access_key = "your_volcengine_access_token"
# Option 2 (New console single key): X-Api-Key (leave app_key & access_key empty)
# api_key = "your_volcengine_x_api_key"
# Default Doubao 2.0 hourly (for 1.0 hourly, set "volc.bigasr.sauc.duration")
resource_id = "volc.seedasr.sauc.duration"
```

### Secret Encryption & Local Paths

- **At-rest encryption**: On startup or save, plaintext Doubao credentials are automatically encrypted with **AES-256-GCM** and written back as `enc:<base64>` (backed up and verified for round-trip decryption before replacing the file).
- **Important paths**:
  - Config file: `~/.config/koe/config.toml`
  - Encryption key: `~/.config/koe/key` (mode `0600`; always back up or migrate paired with `config.toml`)
  - Autostart entry: `~/.config/autostart/koe.desktop`
  - History & stats: `~/.local/state/koe/history.json`, `~/.local/state/koe/stats.json`
  - Clipboard history: `~/.local/state/koe/clipboard/`
  - Runtime log: `/tmp/koe.log` (use `koe --verbose` for debug logs)

## Let Your AI Agent Install This for You

Copy the prompt below to your AI assistant — it will verify your Fedora 44–45 GNOME Wayland environment, install the official RPM, and walk you through Doubao ASR setup:

<details>
<summary>Click to expand prompt</summary>

```text
You are helping a user install and configure Koe (native Fedora Linux 44–45 GNOME 50/51 Wayland voice-to-text input app powered by Doubao Streaming ASR).

1. STRICT PLATFORM PRE-CHECK (run BEFORE doing anything else):
   - Check `/etc/os-release` (`ID=fedora`, `VERSION_ID` must be `44` or `45`).
   - Check session (`XDG_SESSION_TYPE=wayland` or `WAYLAND_DISPLAY` set, and `XDG_CURRENT_DESKTOP` contains `GNOME`).
   - If the host is NOT Fedora Linux 44–45 on GNOME Wayland, stop immediately and explain that Koe exclusively supports Fedora Linux 44 (GNOME 50) & Fedora Linux 45 (GNOME 51) on Wayland.

2. INSTALL RPM (repo: https://github.com/SilverKurali/koe):
   - Preferred: download the latest `.rpm` matching `$(uname -m)` (`x86_64` or `aarch64`) from https://github.com/SilverKurali/koe/releases and install with:
       sudo dnf install ./koe-*.$(uname -m).rpm
   - Fallback (build RPM from source):
       sudo dnf install -y cargo rust gtk4-devel libadwaita-devel rpm-build
       git clone --depth 1 https://github.com/SilverKurali/koe.git
       cd koe
       ./packaging/rpm/build-rpm.sh
       sudo dnf install ./build/rpmbuild/RPMS/$(uname -m)/koe-*.rpm

3. POST-INSTALL SETUP:
   - Add user to `input` group if not already a member:
       sudo usermod -aG input "$USER"
   - Tell the user to log out and log back in so both the `input` group and the bundled GNOME Shell extension (`koe@silverkurali.org`) take effect.
   - After re-login, run:
       gnome-extensions enable koe@silverkurali.org
       koe --doctor
   - Fix any remaining issues reported by `koe --doctor`.

4. CONFIGURE DOUBAO STREAMING ASR:
   - Launch `koe` and configure ByteDance Volcengine Doubao Streaming ASR on the "Doubao ASR" (`豆包 ASR`) page: enter `APP ID` (`App Key`) + `Access Token` (`Access Key`, NOT Secret Key), or a new-console single `API Key` (`X-Api-Key`). Pick the matching service preset (default Doubao 2.0 hourly: `volc.seedasr.sauc.duration`; 1.0 hourly: `volc.bigasr.sauc.duration`), click "Test Connection" to verify live connectivity, and save (Koe encrypts secrets automatically using AES-256-GCM with `~/.config/koe/key`).
   - Mention optional login autostart (manages `~/.config/autostart/koe.desktop` with `Exec=koe --background`), default hotkey `F9`, `Esc` to cancel, and `R` to retry.

Always reply in the user's language and walk them through each step.
```

</details>

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## License

Koe is distributed under the custom source-available, non-commercial **Koe Non-Commercial + No Anthropic & No Capture License (`LicenseRef-Koe-NC-NA-1.0`)**, synthesizing concepts from MITNC-1.0, MITNC-1.1, and MITNA-1.0. See [LICENSE](LICENSE) (not an OSI-approved Open Source license).

- **No commercial use:** This project is licensed strictly for personal use, private study, education, and non-commercial research. Any commercial use, sale, commercial bundling, paid SaaS/hosting, or commercial consulting is prohibited without separate prior written authorization from the copyright holder.
- **Comprehensive Anthropic & partner exclusion:** Explicitly excludes Anthropic, PBC, its governance/benefit vehicles, subsidiaries, acquired or absorbed entities and projects (including without limitation `Bun (Oven)`, `Stainless`, `Vercept (Vy)`, `Coefficient Bio`, `Mithril Medicine`, `Ode with Anthropic`, `Fractional AI`, `Casper Studios`, `Humanloop`, `Runhouse`, `Mendral`, and `Opaque Systems`), joint ventures, strategic/cloud/consulting/research partners (to the extent collaborating with or hosting/distributing for Anthropic), data brokers, crawlers, and processing through Claude / Claude Code / Anthropic API / AWS Bedrock / Google Vertex AI / OpenRouter, with an automatic change-of-control / acquisition / partnership termination clause.
- **Conduct-based No Capture exclusion:** Also excludes any AI lab and its Controlled Group (plus covered hosting/distribution intermediaries) engaging in Asymmetric Research Restriction or Asymmetric VIP Gating, with an express reservation of text and data mining (TDM) rights.
