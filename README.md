# Koe

[English](README.en.md) | [ASR 服务商配置指南](docs/asr-providers-guide.md) | [讯飞 ASR 详细指南](docs/xfyun-guide.md) | [更新日志](CHANGELOG.md)

> [!IMPORTANT]
> **平台支持范围**：本项目**仅支持 Fedora Linux 44–45 + Wayland + GNOME（Mutter）桌面环境**。其它 Linux 发行版、桌面环境或合成器（X11、KDE Plasma、Sway、Hyprland 等）、macOS 与 Windows **一概不支持**。

减少用键盘的次数，改用口喷吧。

**Koe**（命令行程序名 `koe`）是专为 **Fedora Linux 44–45 Wayland（GNOME）** 打造的纯 Rust 语音输入工具。它通过全局热键触发录音，将音频流式或批量发送到语音识别（ASR）服务，把识别文本自动复制到剪贴板，或直接上屏到当前焦点输入框。适合写代码、聊天、记笔记与长文本输入。

内置 12 个语音识别服务商，可在 TUI 或 WebUI 中一键切换。

## 截图

### TUI 界面

![TUI](docs/screenshot-tui.png)

### Web 管理界面 — 配置

![WebUI 配置](docs/screenshot-webui.png)

### Web 管理界面 — 转写历史

![WebUI 历史](docs/screenshot-webui-history.png)

## 亮点与架构

- **纯 Rust 独立工作区**：位于 `rust/` 目录，包含 5 个 crate（`ata-core`、`ata-wayland`、`ata-asr`、`ata-ui`、`ata-cli` → 最终二进制 `koe`），**零 cgo、零 OpenSSL（使用 `rustls`）、零 X11 / GTK / Qt 依赖**。
  > 说明：仓库根目录保留了早期 Go 版本源码，仅供历史参考；当前活跃开发与发布的 Rust 实现全部位于 `rust/`。
- **全局热键录音**：基于 Linux `evdev` 非独占读取（`O_RDONLY | O_NONBLOCK`，2ms 跨设备去重），支持 `toggle`（按一下开始、再按一下停止）和 `hold`（按住说话）两种模式，以及 `Esc` 取消、`R` 重试。
- **12 个语音识别服务商**，可在 TUI / WebUI 中动态切换：
  - **豆包**（`doubao`，火山引擎）— 流式 ASR，实时出字
  - **OpenAI Realtime**（`openai-realtime`）— 流式 ASR，WebSocket 实时转写
  - **OpenAI Whisper**（`openai-whisper`）— 批量转写，兼容 Ollama 等 OpenAI 协议服务
  - **讯飞星火**（`xfyun-spark`）— 流式 ASR，支持动态修正与 202 种方言
  - **讯飞语音听写**（`xfyun-iat`）— 流式 ASR，垂直领域（医疗/政务/金融）+ 方言免切
  - **讯飞实时转写**（`xfyun-rtasr`）— 流式 ASR，大模型，最长 8 小时，说话人分离
  - **讯飞实时转写标准版**（`xfyun-rtasr-std`）— 流式 ASR，标准版，最长 5 小时，apiKey 认证
  - **讯飞录音转写**（`xfyun-lfasr`）— 批量转写，标准版，最长 5 小时
  - **讯飞转写大模型**（`xfyun-lfasr-llm`）— 批量转写，202 种方言 / 37 语种免切
  - **讯飞极速转写**（`xfyun-lfasr-fast`）— 批量转写，1 小时音频约 20 秒出结果
  - **小米 MiMo**（`xiaomi-mimo-asr`）— 批量转写，支持中英双语与方言
  - **小米 MiMo Token Plan**（`xiaomi-mimo-asr-TokenPlan`）— 批量转写，国内节点
- **自动复制与自动上屏**：通过 `wl-clipboard` 复制，并通过 `/dev/uinput` 模拟 `Shift+Insert` 实现 GNOME Wayland 自动上屏（上屏后自动恢复原剪贴板内容）。
- **交互式 TUI 与内置 WebUI**：基于 Ratatui 的终端界面和内置 Axum Web 管理界面（`http://127.0.0.1:8391`），支持配置热重载、服务商动态表单、热键捕获、音频输入设备选择与转写历史查看。
- **凭据静态加密、热词与统计**：API 密钥采用 AES-256-GCM 静态加密，支持热词增强与历史次数/字数/速度统计。

## 支持平台

本项目**仅支持 Fedora Linux 44–45 Wayland GNOME 桌面**，其它系统与桌面环境一概不支持：

| 平台 | 状态 | 实现说明 |
| --- | --- | --- |
| **Fedora Linux 44–45（Wayland / GNOME Mutter）** | **唯一支持** | 快捷键：`/dev/input/event*`（`input` 组，非独占 `O_RDONLY\|O_NONBLOCK`，2ms 去重）；录音：PipeWire（`pw-record` / `wpctl` / `pactl`）并支持 ALSA（`arecord`）回退；剪贴板：`wl-clipboard`（`wl-copy` / `wl-paste`）；自动上屏：`/dev/uinput`（`Shift+Insert`，因 GNOME Mutter 未实现 `zwp_virtual_keyboard_v1`）；悬浮状态胶囊：因 GNOME Mutter 未实现 `zwlr_layer_shell_v1`，自动优雅禁用，录音状态在 TUI 与 WebUI 中展示 |
| 其它 Linux 发行版 / X11 / KDE Plasma / Sway / Hyprland 等 | 不支持 | 不在支持范围内 |
| macOS / Windows | 不支持 | 不在支持范围内 |

## 安装（Fedora Linux 44–45 Wayland GNOME）

### 方式一：安装 Fedora RPM 包（官方推荐）

后续正式版本均通过 **Fedora RPM** 分发。从 [GitHub Releases](https://github.com/SilverKurali/koe/releases) 下载对应 `x86_64` 的 `.rpm` 包并使用 `dnf` 安装：

```bash
sudo dnf install ./koe-*.x86_64.rpm
```

RPM 包会自动完成以下配置：
- 自动声明并安装运行时依赖（`pipewire-utils`、`wl-clipboard`；可选手动安装 `alsa-utils` 作为 ALSA 录音回退，以及 `fzf` 用于多会话 `--di` 选择）。
- 将可执行文件安装到 `/usr/bin/koe`。
- 安装 `/usr/lib/udev/rules.d/99-koe-uinput.rules`，为 GNOME Wayland 自动上屏配置 `/dev/uinput` 权限。

安装完成后，只需将当前用户加入 `input` 组、**注销并重新登录 GNOME**，然后运行环境体检：

```bash
sudo usermod -aG input "$USER"
# 注销并重新登录 GNOME 使 input 组权限生效，然后执行：
koe --doctor
```

### 方式二：从源码构建 / 本地打包 RPM（开发者）

如果你在开发或需要自行构建（需要 Rust 2024 edition / Rust 1.85+ 工具链，建议通过 `rustup` 安装，或执行 `sudo dnf install cargo rust`）：

1. 安装运行时依赖（若未安装 RPM）：

```bash
sudo dnf install pipewire-utils wl-clipboard
# 可选：sudo dnf install alsa-utils fzf
```

2. 手动配置 `input` 组与 `/dev/uinput` udev 规则（仅未通过 RPM 安装时需要）：

```bash
sudo usermod -aG input "$USER"
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' | sudo tee /etc/udev/rules.d/99-koe-uinput.rules
sudo modprobe uinput
sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput
# 注销并重新登录 GNOME 使 input 组权限生效
```

3. 克隆仓库并编译 Release 二进制：

```bash
git clone https://github.com/SilverKurali/koe.git
cd koe/rust
cargo build --release
./target/release/koe --doctor
```

4. 构建本地 RPM 包或开发期本地安装：
   - **打包 RPM（推荐用于部署）**：使用仓库中的 Fedora RPM Spec（`packaging/rpm/koe.spec`）通过 `rpmbuild` 打包，再用 `sudo dnf install` 安装。
   - **开发期便捷安装**：`./target/release/koe --install` 会将二进制复制到 `~/.local/bin/koe`，仅用于本地开发调试，正式环境请使用 RPM 安装。

## 使用

```bash
koe                         # TUI 模式（默认，单实例）
koe --no-tui                # 无界面后台守护模式
koe --doctor                # Fedora 44-45 GNOME Wayland 环境检查
koe --d                     # 启动可断开的 TUI 会话
koe --di                    # 恢复已有会话
koe --list                  # 列出活跃会话
koe --detach <NAME|INDEX>   # 按名称或编号停止会话
koe --install               # （开发便捷）安装到 ~/.local/bin/koe
```

### 可断开会话

启动可断开会话（`koe --d`）后，按 `Ctrl+]` 或 `b` 即可断开到后台，Koe 会继续在后台监听全局热键；按 `q` 结束会话。若存在多个活跃会话，`koe --di` 可借助 `fzf` 选择要恢复的会话（仅有一个会话时自动连接）。

| 按键 | 作用 |
| --- | --- |
| `Ctrl+]` 或 `b` | 断开到后台（会话与热键保持运行） |
| `q` | 结束会话 |

### Web 管理界面

启动后浏览器打开 `http://127.0.0.1:8391`（或 `http://localhost:8391`），可以：

- 配置语音设置（热键、模式、音频设备、自动上屏等）
- 添加 / 删除 / 编辑 / 切换 ASR 服务商
- 查看、搜索与导出转写历史记录

端口可在 TUI 中修改，或在配置文件中设置：

```toml
[web]
enabled = true
port = 8391
```

## 配置与存储

### 文件路径

| 用途 | 默认路径 | 说明 |
| --- | --- | --- |
| 配置文件 | `~/.config/koe/config.toml` | 也支持 `./config.toml` 或 `$XDG_CONFIG_HOME/koe/config.toml` |
| 加密密钥 | `~/.config/koe/key` | 权限 `0600`，用于 AES-256-GCM 加解密 |
| 转写历史 | `~/.local/state/koe/history.json` | 遵循 `$XDG_STATE_HOME/koe/` |
| 使用统计 | `~/.local/state/koe/stats.json` | 遵循 `$XDG_STATE_HOME/koe/` |
| 单实例锁 | `$XDG_RUNTIME_DIR/koe.lock` | 回退路径 `/tmp/koe.lock` |
| 运行日志 | `/tmp/koe.log` | 后台与 TUI 运行日志 |
| 会话目录 | `$XDG_RUNTIME_DIR/koe/` | 可断开会话 PTY Unix Socket 目录 |

### 密钥加密与迁移

配置文件中的 API 密钥会以 **AES-256-GCM** 加密存储为 `enc:<base64>` 形式，密钥文件位于 `~/.config/koe/key`（权限 `0600`，仅当前用户可读）。明文密钥仅在程序运行时存在于内存中。

- **明文配置自动安全迁移**：首次启动或保存配置时，明文密钥会被自动加密并写回；迁移前会验证密文可正常回环解密、先创建 `.bak` 备份后再原子替换，不会损坏原配置。
- **备份与迁移**：`config.toml` 与 `key` 必须**成对**保管。丢失 `key` 将导致密文无法解密。
- **体检**：运行 `koe --doctor` 可检查“密钥加密”状态与密钥文件权限。

### 基本配置

```toml
[voice]
mode = "toggle"
push_to_talk = "F9"              # 默认 F9；也支持 Alt+Super 等修饰键组合
language = "zh-CN"
auto_submit = true               # 自动上屏；false 则仅复制到剪贴板
# hotwords = ["项目名", "人名", "术语"]
```

### ASR 服务商配置

可以配置多个服务商并在 TUI / WebUI 中动态切换。完整字段请参考 `config.toml.example`、[ASR 服务商配置指南](docs/asr-providers-guide.md) 和 [讯飞 ASR 详细指南](docs/xfyun-guide.md)。

```toml
# 豆包 ASR（流式，推荐）
[[asr_providers]]
name = "doubao"
type = "doubao"
default = true
app_key = "your_app_key"
access_key = "your_access_key"

# OpenAI Realtime（流式）
# [[asr_providers]]
# name = "openai"
# type = "openai-realtime"
# api_key = "sk-..."
# model = "gpt-4o-mini-transcribe"

# OpenAI Whisper（批量，兼容 Ollama 等第三方）
# [[asr_providers]]
# name = "whisper"
# type = "openai-whisper"
# api_key = "sk-..."
# model = "whisper-1"
# endpoint = "http://localhost:11434/v1/audio/transcriptions"

# 讯飞星火（流式，支持方言）
# [[asr_providers]]
# name = "xfyun"
# type = "xfyun-spark"
# app_id = "your_app_id"
# api_key = "your_api_key"
# api_secret = "your_api_secret"

# 小米 MiMo（批量）
# [[asr_providers]]
# name = "mimo"
# type = "xiaomi-mimo-asr"
# api_key = "your_mimo_api_key"
# model = "mimo-v2.5-asr"

# 小米 MiMo Token Plan（批量，国内节点）
# [[asr_providers]]
# name = "mimo-token"
# type = "xiaomi-mimo-asr-TokenPlan"
# api_key = "your_mimo_api_key"
# model = "mimo-v2.5-asr"
```

### 热键说明

录音热键仅支持适合作为全局快捷键的按键：

- **支持**：`F9`、`Alt+Super`、`Ctrl+Alt+Shift`、`Alt+F8`、`Tab`、`CapsLock` 等
- **不支持**：字母、数字、标点、空格等会产生文本输入的按键

| 快捷键 | 作用 |
| --- | --- |
| 录音热键（默认 `F9`） | 开始 / 停止录音（支持 `toggle` 与 `hold` 模式） |
| `Esc` | 取消当前录音 |
| `R` | 重试上次识别错误 |

## 让你的 AI agent 帮你安装这个项目

把下面的提示词复制给你的 AI 助手，它会自动在 **Fedora Linux 44–45 Wayland（GNOME）** 环境下为你安装和配置 Koe。

<details>
<summary>点击展开提示词</summary>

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

## 更新日志

见 [CHANGELOG.md](CHANGELOG.md)。

## 致谢

- 语音输入核心基于 [github.com/whoamihappyhacking/just-talk-go](https://github.com/whoamihappyhacking/just-talk-go) 开发
- 可断开会话（di 模式）基于 [github.com/whoamihappyhacking/di](https://github.com/whoamihappyhacking/di) 实现

## 许可证

Koe 使用 GNU General Public License v3.0 开源。

**禁止商用。** 本项目仅供学习和个人使用，不得用于任何商业用途。
