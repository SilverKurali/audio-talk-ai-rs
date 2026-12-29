# Koe

[中文](README.md) | [ASR Providers Guide](docs/asr-providers-guide.md) | [iFlytek ASR Guide](docs/xfyun-guide.md) | [Changelog](CHANGELOG.md)

> [!IMPORTANT]
> **Supported Platform Scope**: This project **ONLY supports Fedora Linux 44–45 on Wayland with the GNOME (Mutter) desktop**. Other Linux distributions, desktops/compositors (X11, KDE Plasma, Sway, Hyprland, etc.), macOS, and Windows are **not supported**.

Type less, speak more.

**Koe** (binary name `koe`) is a fast, pure-Rust voice-to-text input tool built exclusively for **Fedora Linux 44–45 Wayland (GNOME)**. It records audio via a global hotkey, sends it to a streaming or batch ASR service, and copies the recognized text to the clipboard or auto-submits it directly into the focused input field. Ideal for coding, chatting, note-taking, and long-form input.

Supports 12 ASR providers with one-click switching in the TUI or WebUI.

## Screenshots

### TUI

![TUI](docs/screenshot-tui.png)

### Web UI — Configuration

![WebUI Config](docs/screenshot-webui.png)

### Web UI — Transcription History

![WebUI History](docs/screenshot-webui-history.png)

## Highlights & Architecture

- **Standalone Rust Cargo workspace**: Lives under `rust/` with 5 crates (`ata-core`, `ata-wayland`, `ata-asr`, `ata-ui`, `ata-cli` → `koe` binary) — **zero cgo, zero OpenSSL (`rustls`), and zero X11 / GTK / Qt dependencies**.
  > Note: Legacy Go source files at the repository root are retained for historical reference only; the active Rust implementation (`koe`) lives in `rust/`.
- **Global hotkey recording**: Non-grabbing Linux `evdev` listener (`O_RDONLY | O_NONBLOCK`, 2ms cross-device deduplication) supporting `toggle` (press to start, press again to stop) and `hold` (press and speak) modes, plus `Esc` to cancel and `R` to retry.
- **12 ASR providers** with dynamic switching in TUI / WebUI:
  - **Doubao** (`doubao`, ByteDance Volcengine) — streaming ASR, real-time partial results
  - **OpenAI Realtime** (`openai-realtime`) — streaming ASR via WebSocket
  - **OpenAI Whisper** (`openai-whisper`) — batch transcription, compatible with Ollama and other OpenAI-format services
  - **iFlytek Spark** (`xfyun-spark`) — streaming ASR with dynamic correction and 202 dialects
  - **iFlytek IAT** (`xfyun-iat`) — streaming ASR with vertical domains (medical/gov/finance) and dialect auto-switch
  - **iFlytek RTASR** (`xfyun-rtasr`) — streaming ASR, large model, up to 8 hours, speaker diarization
  - **iFlytek RTASR Standard** (`xfyun-rtasr-std`) — streaming ASR, standard edition, up to 5 hours, apiKey auth
  - **iFlytek LFASR** (`xfyun-lfasr`) — batch transcription, standard edition, up to 5 hours
  - **iFlytek LFASR LLM** (`xfyun-lfasr-llm`) — batch transcription, 202 dialects / 37 languages auto-switch
  - **iFlytek LFASR Fast** (`xfyun-lfasr-fast`) — batch transcription, ~20s for 1-hour audio
  - **Xiaomi MiMo** (`xiaomi-mimo-asr`) — batch transcription, Chinese/English and dialect support
  - **Xiaomi MiMo Token Plan** (`xiaomi-mimo-asr-TokenPlan`) — batch transcription, domestic (China) endpoint
- **Automatic clipboard copy & GNOME Wayland auto-submit**: Copies via `wl-clipboard` and pastes via `/dev/uinput` (`Shift+Insert`), saving and restoring your previous clipboard contents automatically.
- **Interactive TUI & embedded WebUI**: Ratatui terminal UI and embedded Axum Web management UI (`http://127.0.0.1:8391`) with live config hot-reload, dynamic provider fields, secret masking, hotkey capture, audio input device selection, and transcription history.
- **At-rest secret encryption, hotwords & stats**: AES-256-GCM encryption for API credentials, ASR hotwords for domain vocabulary, and session/character/speed statistics.

## Supported Platform

This project **ONLY supports Fedora Linux 44–45 on Wayland with the GNOME desktop**; all other systems and desktops are unsupported:

| Platform | Status | Implementation Details |
| --- | --- | --- |
| **Fedora Linux 44–45 (Wayland / GNOME Mutter)** | **Supported (Exclusive)** | Hotkeys: `/dev/input/event*` via evdev (`input` group, non-grab `O_RDONLY\|O_NONBLOCK`, 2ms dedup); Audio capture: PipeWire (`pw-record` / `wpctl` / `pactl`) with ALSA (`arecord`) fallback; Clipboard: `wl-clipboard` (`wl-copy` / `wl-paste`); Auto-submit: `/dev/uinput` (`Shift+Insert`, because GNOME Mutter does not implement `zwp_virtual_keyboard_v1`); Status overlay: gracefully disabled because GNOME Mutter does not implement `zwlr_layer_shell_v1` (recording status is shown in the TUI and WebUI) |
| Other Linux distros / X11 / KDE Plasma / Sway / Hyprland | Not supported | Out of scope |
| macOS / Windows | Not supported | Out of scope |

## Installation (Fedora Linux 44–45 Wayland GNOME)

### Official Install: Fedora RPM (Recommended)

Fedora **RPM** is the official installation method going forward. Download the `.x86_64.rpm` package from [GitHub Releases](https://github.com/SilverKurali/koe/releases) and install it with `dnf`:

```bash
sudo dnf install ./koe-*.x86_64.rpm
```

The RPM package automatically handles:
- Runtime dependencies (`pipewire-utils`, `wl-clipboard`; optionally install `alsa-utils` for ALSA fallback or `fzf` for multi-session `--di` selection).
- Installing `/usr/bin/koe`.
- Shipping `/usr/lib/udev/rules.d/99-koe-uinput.rules` for GNOME Wayland `/dev/uinput` auto-submit.

After installation, add your user to the `input` group, **log out of GNOME and log back in**, then run the environment check:

```bash
sudo usermod -aG input "$USER"
# Log out and log back in for the input group to take effect, then run:
koe --doctor
```

### Building from Source / Building an RPM (Developers)

For development or building locally (requires a Rust 2024 edition / Rust 1.85+ toolchain via `rustup`, or `sudo dnf install cargo rust`):

1. Install runtime dependencies (if not installing via RPM):

```bash
sudo dnf install pipewire-utils wl-clipboard
# Optional: sudo dnf install alsa-utils fzf
```

2. Configure permissions manually (only needed when not installed via RPM):

```bash
sudo usermod -aG input "$USER"
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' | sudo tee /etc/udev/rules.d/99-koe-uinput.rules
sudo modprobe uinput
sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput
# Log out and log back in for the input group to take effect
```

3. Clone and build:

```bash
git clone https://github.com/SilverKurali/koe.git
cd koe/rust
cargo build --release
./target/release/koe --doctor
```

4. Build an RPM or install locally for development:
   - **Building an RPM (recommended for deployment)**: Use the repository's Fedora RPM spec (`packaging/rpm/koe.spec`) with `rpmbuild` and install the resulting package with `sudo dnf install`.
   - **Local dev convenience**: `./target/release/koe --install` copies the binary into `~/.local/bin/koe`. This is intended for local development only; formal installation is via Fedora RPM.

## Usage

```bash
koe                         # TUI mode (default, single instance)
koe --no-tui                # headless daemon mode
koe --doctor                # Fedora 44-45 GNOME Wayland environment diagnostics
koe --d                     # start a detachable TUI session
koe --di                    # reattach to an existing session
koe --list                  # list active sessions
koe --detach <NAME|INDEX>   # stop a session by name or 1-based index
koe --install               # (dev convenience) install binary to ~/.local/bin/koe
```

### Detachable Sessions

In a detachable session (`koe --d`), press `Ctrl+]` or `b` to detach — Koe keeps running in the background with global hotkeys active. Press `q` to end the session. When multiple sessions are active, `koe --di` uses `fzf` to pick a session (or auto-connects when only one exists).

| Key | Action |
| --- | --- |
| `Ctrl+]` or `b` | Detach to background (session & hotkeys keep running) |
| `q` | End session |

### Web Management UI

Open `http://127.0.0.1:8391` (or `http://localhost:8391`) in your browser to:

- Configure voice settings (hotkey, mode, audio input device, auto-submit, etc.)
- Add / remove / edit / switch ASR providers
- Browse, search, and export transcription history

The port can be changed in the TUI or in `config.toml`:

```toml
[web]
enabled = true
port = 8391
```

## Configuration & Storage

### File Paths

| Purpose | Default Path | Notes |
| --- | --- | --- |
| Configuration | `~/.config/koe/config.toml` | Also checks `./config.toml` and `$XDG_CONFIG_HOME/koe/config.toml` |
| Encryption key | `~/.config/koe/key` | Mode `0600`, AES-256-GCM key |
| Transcription history | `~/.local/state/koe/history.json` | Respects `$XDG_STATE_HOME/koe/` |
| Usage statistics | `~/.local/state/koe/stats.json` | Respects `$XDG_STATE_HOME/koe/` |
| Single-instance lock | `$XDG_RUNTIME_DIR/koe.lock` | Fallback: `/tmp/koe.lock` |
| Runtime log | `/tmp/koe.log` | Daemon & TUI log output |
| Session sockets | `$XDG_RUNTIME_DIR/koe/` | Detachable PTY session Unix sockets |

### Secret Encryption & Migration

API secrets in `config.toml` are encrypted at rest with **AES-256-GCM** as `enc:<base64>`. The decryption key lives at `~/.config/koe/key` (mode `0600`, readable only by your user). Plaintext secrets exist in memory only while `koe` is running.

- **Automatic safe plaintext migration**: On first launch (or save), plaintext secrets are automatically encrypted and written back. Before replacing `config.toml`, `koe` verifies that the serialized ciphertext decrypts cleanly back to the original values and saves a `.bak` backup of the original file.
- **Backup & migration**: Always keep `config.toml` and `key` as a pair. Losing `key` makes encrypted secrets undecryptable.
- **Health check**: Run `koe --doctor` to verify secret encryption status and key file permissions.

### Basic Config

```toml
[voice]
mode = "toggle"
push_to_talk = "F9"              # default F9; combos like Alt+Super also work
language = "zh-CN"
auto_submit = true               # auto-submit; false = clipboard only
# hotwords = ["project-name", "person-name", "term"]
```

### ASR Provider Config

Configure one or more providers and switch dynamically in the TUI or WebUI. See `config.toml.example`, the [ASR Providers Guide](docs/asr-providers-guide.md), and the [iFlytek ASR Guide](docs/xfyun-guide.md) for all provider fields.

```toml
# Doubao ASR (streaming, recommended)
[[asr_providers]]
name = "doubao"
type = "doubao"
default = true
app_key = "your_app_key"
access_key = "your_access_key"

# OpenAI Realtime (streaming)
# [[asr_providers]]
# name = "openai"
# type = "openai-realtime"
# api_key = "sk-..."
# model = "gpt-4o-mini-transcribe"

# OpenAI Whisper (batch, compatible with Ollama etc.)
# [[asr_providers]]
# name = "whisper"
# type = "openai-whisper"
# api_key = "sk-..."
# model = "whisper-1"
# endpoint = "http://localhost:11434/v1/audio/transcriptions"

# iFlytek Spark (streaming, dialect support)
# [[asr_providers]]
# name = "xfyun"
# type = "xfyun-spark"
# app_id = "your_app_id"
# api_key = "your_api_key"
# api_secret = "your_api_secret"

# Xiaomi MiMo (batch)
# [[asr_providers]]
# name = "mimo"
# type = "xiaomi-mimo-asr"
# api_key = "your_mimo_api_key"
# model = "mimo-v2.5-asr"

# Xiaomi MiMo Token Plan (batch, domestic endpoint)
# [[asr_providers]]
# name = "mimo-token"
# type = "xiaomi-mimo-asr-TokenPlan"
# api_key = "your_mimo_api_key"
# model = "mimo-v2.5-asr"
```

### Hotkeys

Voice hotkeys only allow keys suitable as global shortcuts:

- **Supported**: `F9`, `Alt+Super`, `Ctrl+Alt+Shift`, `Alt+F8`, `Tab`, `CapsLock`, etc.
- **Not supported**: letters, digits, punctuation, Space, and other text-producing keys

| Hotkey | Action |
| --- | --- |
| Recording hotkey (default `F9`) | Start / stop recording (`toggle` or `hold` mode) |
| `Esc` | Cancel current recording |
| `R` | Retry last recognition error |

## Let Your AI Agent Install This for You

Copy the prompt below to your AI assistant — it will install and configure Koe automatically on **Fedora Linux 44–45 Wayland (GNOME)**.

<details>
<summary>Click to expand prompt</summary>

```
You are helping a user install Koe (`koe`), a Rust voice-to-text input tool exclusively for Fedora Linux 44–45 Wayland (GNOME).

STRICT PLATFORM CHECK (run BEFORE installing):
1. Check `/etc/os-release`: verify `ID=fedora` and `VERSION_ID` is `44` or `45`.
2. Check `$XDG_SESSION_TYPE` is `wayland` and `$XDG_CURRENT_DESKTOP` contains `GNOME`.
3. If the host is NOT Fedora Linux 44–45 running GNOME on Wayland, STOP immediately and inform the user that Koe ONLY supports Fedora Linux 44–45 Wayland GNOME and no other distros, desktops/compositors (X11, KDE Plasma, Sway, Hyprland, etc.), macOS, or Windows.

ENVIRONMENT DETECTION:
1. Sudo access: run `sudo -n true 2>/dev/null` (or ask the user to run privileged `sudo` commands if interactive).
2. Config directory:
   - If `$XDG_CONFIG_HOME` is set → `CONFIG_DIR=$XDG_CONFIG_HOME/koe`
   - Otherwise → `CONFIG_DIR=~/.config/koe`

REPOSITORY:
- GitHub: https://github.com/SilverKurali/koe

INSTALLATION (prefer Method A — Fedora RPM):

Method A — Official Fedora RPM (recommended):
1. Check https://github.com/SilverKurali/koe/releases (or GitHub API `https://api.github.com/repos/SilverKurali/koe/releases/latest`) for a `.x86_64.rpm` asset.
2. If an RPM asset exists:
   a. Download it to a temporary directory (`TMPDIR=$(mktemp -d)`).
   b. Install via dnf (this installs `/usr/bin/koe`, runtime deps `pipewire-utils` & `wl-clipboard`, and `/usr/lib/udev/rules.d/99-koe-uinput.rules`):
      `sudo dnf install -y "$TMPDIR"/koe-*.x86_64.rpm`
   c. Clean up `$TMPDIR`.
3. If no release RPM is published yet, fall back to Method B.

Method B — Build from source / RPM (developer fallback, requires Rust 1.85+ / 2024 edition):
1. Install runtime dependencies:
   `sudo dnf install -y pipewire-utils wl-clipboard`
   (Optional: `alsa-utils`, `fzf` for multi-session `--di`.)
2. Ensure Rust (`cargo`, `rustc` supporting edition 2024) is installed (via `rustup` or `sudo dnf install -y cargo rust`).
3. Clone into a temp or user workspace:
   `git clone --depth 1 https://github.com/SilverKurali/koe.git`
4. If `packaging/rpm/koe.spec` exists and `rpmbuild` is available, prefer building and installing the Fedora RPM via `sudo dnf install -y`.
   Otherwise build directly and install for local use:
   - `cd koe/rust && cargo build --release`
   - `./target/release/koe --install`  (installs to `~/.local/bin/koe`; remind user to add `~/.local/bin` to `$PATH` if missing)
   - Configure the `/dev/uinput` udev rule manually (since RPM did not install it):
     `echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' | sudo tee /etc/udev/rules.d/99-koe-uinput.rules`
     `sudo modprobe uinput && sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput`

PERMISSIONS & CONFIGURE:
1. Ensure user is in the `input` group (required for `/dev/input/event*` hotkeys and `/dev/uinput` GNOME auto-submit):
   `id -nG | grep -qw input || sudo usermod -aG input "$USER"`
   If the user was just added to `input`, clearly tell them to log out of GNOME and log back in before hotkeys/auto-submit will work.
2. Prepare config directory:
   `mkdir -p "$CONFIG_DIR"`
   If `"$CONFIG_DIR/config.toml"` does NOT exist, download or copy `config.toml.example` from the repo to `"$CONFIG_DIR/config.toml.example"` and copy it to `"$CONFIG_DIR/config.toml"`.
3. Verify installation:
   `koe --doctor`
4. Ask the user to fill in at least one ASR provider's credentials in `"$CONFIG_DIR/config.toml"` (or via TUI / WebUI). Reference `docs/asr-providers-guide.md` and `docs/xfyun-guide.md` for provider details.

IMPORTANT RULES:
- Always reply in the same language the user writes in (Chinese→Chinese, English→English, etc.).
- Walk the user through each step and troubleshoot failures before moving on.
- After installation, explain: default recording hotkey (`F9`), cancel (`Esc`), retry (`R`), switching ASR providers in TUI, and the WebUI at `http://127.0.0.1:8391` (`http://localhost:8391`).
- Supported ASR providers: `doubao`, `openai-realtime`, `openai-whisper`, `xfyun-spark`, `xfyun-iat`, `xfyun-rtasr`, `xfyun-rtasr-std`, `xfyun-lfasr`, `xfyun-lfasr-llm`, `xfyun-lfasr-fast`, `xiaomi-mimo-asr`, `xiaomi-mimo-asr-TokenPlan`.
```

</details>

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## Credits

- Voice input core based on [github.com/whoamihappyhacking/just-talk-go](https://github.com/whoamihappyhacking/just-talk-go)
- Detachable session (di mode) based on [github.com/whoamihappyhacking/di](https://github.com/whoamihappyhacking/di)

## License

Koe is licensed under the GNU General Public License v3.0.

**No commercial use.** This project is for learning and personal use only. Any commercial use is prohibited.
