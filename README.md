# Koe

<p>
  <a href="https://github.com/SilverKurali/koe/releases/latest"><img src="https://img.shields.io/github/v/release/SilverKurali/koe?display_name=tag&style=flat-square&color=3584e4&label=Release" alt="Latest Release"></a>
  <a href="https://github.com/SilverKurali/koe/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/SilverKurali/koe/ci.yml?branch=main&style=flat-square&label=Fedora%2044%2F45%20CI" alt="Fedora 44/45 CI"></a>
  <img src="https://img.shields.io/badge/Fedora-44%20%7C%2045-51a2da?style=flat-square&logo=fedora&logoColor=white" alt="Fedora 44 | 45">
  <img src="https://img.shields.io/badge/GNOME-50%20%7C%2051%20Wayland-4a86cf?style=flat-square&logo=gnome&logoColor=white" alt="GNOME 50 | 51 Wayland">
  <img src="https://img.shields.io/badge/Rust-GTK4%20%2B%20Libadwaita-de5833?style=flat-square&logo=rust&logoColor=white" alt="Rust GTK4 + Libadwaita">
  <img src="https://img.shields.io/badge/ASR-%E8%B1%86%E5%8C%85%E6%B5%81%E5%BC%8F%202.0-1c71d8?style=flat-square" alt="豆包流式 ASR 2.0">
  <img src="https://img.shields.io/badge/Package-Fedora%20RPM-cc0000?style=flat-square" alt="Fedora RPM">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Koe--NC--NA--1.0%20(%E9%9D%9E%E5%95%86%E7%94%A8)-6e40c9?style=flat-square" alt="LicenseRef-Koe-NC-NA-1.0"></a>
</p>

[English](README.en.md) | [更新日志](CHANGELOG.md) | [许可证](LICENSE)

为 Vibe Coding 与聊天软件打造的 **Fedora Linux 44–45（GNOME 50 / 51 Wayland）** 原生语音转文字输入法。基于 Rust + GTK4 / Libadwaita 构建，内置原生 GNOME Shell OSD 语音胶囊与顶栏状态图标，让你少敲键盘、直接开口输入。

> **⚠️ 平台独占说明**
>
> **Koe 仅支持运行在 Wayland 会话下的 Fedora Linux 44（GNOME 50）与 Fedora Linux 45（GNOME 51）。**
> 其他 Linux 发行版、其他桌面环境或合成器（X11、KDE Plasma、Sway、Hyprland 等）、macOS 与 Windows **均不支持**。

> **🎙️ ASR 服务说明**
>
> 当前版本**仅支持字节跳动火山引擎豆包流式 ASR（`doubao`）**：低延迟实时流式识别，录音过程中可在原生 GNOME OSD 胶囊中实时预览出字，并支持自定义热词以显著提升 Vibe Coding 场景下的项目名、框架名与英文技术术语识别准确率。

## 界面与效果预览

### GNOME Shell 50 / 51 原生语音胶囊与顶栏快捷菜单（桌面效果样图）

![Koe GNOME Shell 50/51 原生 OSD 语音胶囊、顶栏菜单与 Vibe Coding 自动上屏效果样图](docs/assets/koe-gnome-osd-preview.png)

> <sub>上图展示 Fedora 44–45（GNOME 50 / 51 Wayland）下内置扩展 `koe@silverkurali.org` 的原生 `.osd-window` 无焦点抢占语音胶囊、顶栏状态图标与快捷开关菜单效果。</sub>

### GTK4 + Libadwaita 桌面应用（GNOME 51「设置」风格实机截图）

| 语音输入（实时状态 / 统计 / 热键） | 历史剪贴板（全屏大图预览 / 独立设置子页） |
| :---: | :---: |
| ![Koe 语音输入页面](docs/assets/koe-voice-page.png) | ![Koe 历史剪贴板页面](docs/assets/koe-clipboard-page.png) |
| **识别与词库（豆包 2.0 顺滑 / 上文记忆 / 热词词库）** | **音频采集（PipeWire 设备 / 增益 / 停止延迟）** |
| ![Koe 识别与词库页面](docs/assets/koe-vibe-coding-accuracy.png) | ![Koe 音频采集页面](docs/assets/koe-audio-page.png) |
| **豆包 ASR（加密凭据 / 2.0 预设 / 连接测试）** | **常规与诊断（原生胶囊 / 9 项健康检查 / 实时日志）** |
| ![Koe 豆包 ASR 页面](docs/assets/koe-doubao-page.png) | ![Koe 常规与诊断页面](docs/assets/koe-doctor-page.png) |
| **转写历史（搜索 / 按日期清理 / 导出 / 悬浮回顶）** | **关于（Cloudflare 全球加速更新 / Ed25519 验签）** |
| ![Koe 转写历史页面](docs/assets/koe-history-page.png) | ![Koe 关于与自动更新页面](docs/assets/koe-about-page.png) |

#### 原生 `adw::NavigationView` 二级子页：剪贴板设置（GNOME GlobalShortcuts Portal v2）

![Koe 剪贴板设置子页](docs/assets/koe-clipboard-settings-page.png)

## 核心特性

- **原生 GTK4 + Libadwaita 桌面应用（`org.silverkurali.Koe`）**：采用 **GNOME 51 官方「设置」风格**，自动跟随浅色/深色主题、强调色与 HiDPI 缩放；左侧 8 项 3 组细分隔线导航 + 左上角 `🔍` / `Ctrl+F` 实时全局设置搜索 + 左下角 **「退出 Koe」** 完全退出按钮，右侧通过原生 `adw::NavigationView` 滑入二级子页：
  - **语音输入**：实时状态与流式预览、用量统计（总次数、总字数、平均/最近语速）、启用开关、自动上屏、按键捕获与录音模式（`toggle` / `hold`）。
  - **历史剪贴板**：集成独立开源引擎 [SilverKurali/KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite)，主屏 100% 释放给纯文本与大图历史浏览（带右下角悬浮一键回顶圆球），设置与 **GNOME 官方 XDG Desktop Portal `GlobalShortcuts` v2** 快捷键绑定收纳于右上角齿轮二级子页；呼出原生 GNOME Shell `St / uiGroup` **Style B** 浮窗（`clipboardPopup.js`，零 `Meta.Window`、零 Dash-to-Dock 冲突、支持光标就近定位与微缩放呼吸过渡），选中后极速粘贴到上一个输入窗口。
  - **转写历史**：实时搜索、一键复制、多选删除或按日期清理、悬浮一键回顶，以及通过原生文件对话框导出 `.txt` / `.json`。
  - **音频采集**：PipeWire / ALSA 麦克风源异步枚举与自定义设备名、软件增益（`0..=10`）与停止延迟（`0..=5000 ms`），改动即时生效。
  - **识别与词库**：**豆包 2.0 / Vibe Coding 识别准确率优化**（云端语义顺滑 `enable_ddc`、本地零延迟口水词/标点/术语大小写整洁、`dialog_ctx` 上下文记忆轮数），并通过二级子页独立编辑「领域提示词」与「热词词库」（含一键 Vibe Coding 词包、去重整理、`.txt` 导入导出）。
  - **豆包 ASR**：2.0 / 1.0 服务版本预设、`APP ID + Access Token` / 新版 `X-Api-Key` 双鉴权（AES-256-GCM 加密落盘）与实时「测试连接」。
  - **常规与诊断**：原生语音胶囊位置/开关、开机静默到托盘、出错通知、9 项 Fedora 44–45 健康体检（含一键启用 GNOME 原生扩展）以及「实时日志」独立子页。
  - **关于与安全自动更新**：金字塔居中关于页（支持一键「复制系统信息」）、启动后每 24 小时静默检查更新（侧边栏柔和蓝点提示，零弹窗打扰）；通过 **Cloudflare 边缘节点 + GitHub 三级自动故障转移**加速检查与流式下载对应 Fedora 44/45 & 架构专用 RPM，强制校验 **Ed25519 发布签名 + SHA-256 哈希**后支持原生 `pkexec dnf upgrade` 升级。
- **原生 GNOME Shell 50 / 51 伴生扩展（`koe@silverkurali.org`）**：
  - **原生 OSD 语音胶囊**：复用 GNOME Shell 原生 `.osd-window` 磨砂深色胶囊风格，支持 `bottom-center`（默认）与 `top-center` 位置；录音时显示呼吸红点与**豆包流式实时预览文字**，完全穿透点击（`reactive: false`）、**零焦点抢占**，全屏应用之上亦稳定可见。
  - **原生顶栏状态图标**：直接集成在 GNOME 右上角状态栏（显示待机 / 录音 / 识别 / 异常色点与快捷菜单，含「历史剪贴板」入口），并通过 Session D-Bus（`org.silverkurali.Koe.Shell`）自动隐藏纯 Rust `ksni` 回退托盘图标，绝不出现重复图标。
  - **剪贴板桥接与原生浮窗（`clipboardBridge.js` / `clipboardPopup.js`）**：通过 `org.silverkurali.Koe.ClipboardBridge` 提供 Wayland 剪贴板读取/写入、位置快照、原生 `St / uiGroup` 浮窗显示/更新/隐藏（零 `Meta.Window`、零 Dash-to-Dock 冲突）与粘贴路由（不包含任何非官方快捷键抢占或 GSettings 修改逻辑）。
- **开机静默驻留**：开启“开机静默启动”后自动管理 `~/.config/autostart/koe.desktop`（`Exec=koe --background`），登录时静默进入顶栏不弹主窗口；点击顶栏图标随时打开或隐藏主窗口，点击窗口关闭按钮仅隐藏到后台而不中断语音输入。
- **全局 evdev 热键**：支持 `toggle`（按一下开始、再按一下停止）与 `hold`（按住说话、松开结束）模式，支持 `Esc` 取消当前录音、`R` 重试上次识别错误；2ms 多设备去重，采用只读非阻塞监听（不独占设备，从不调用 `EVIOCGRAB`）。
- **PipeWire 音频 + Wayland 剪贴板 + `/dev/uinput` 自动上屏与双层防污染抑制**：使用 PipeWire（`pw-record`、`wpctl` / `pactl` 枚举输入设备）采集 16kHz 音频，通过 `wl-clipboard` 读写 Wayland 剪贴板，并直接经 `/dev/uinput` 发送 `Shift+Insert` 将识别文本自动上屏到当前焦点输入框（上屏前后自动备份并恢复原剪贴板内容，并在 `paste_autotype` 与 `copy_clipboard` 两条输出路径上同时启用 `750 ms` 冷却守卫 + `3 s` SHA-256 文本哈希双层抑制，确保语音转写结果绝不污染剪贴板历史）。
- **本地加密凭据与历史存储**：API 凭据以 **AES-256-GCM** 加密存储为 `enc:<base64>` 写入 `~/.config/koe/config.toml`，密钥文件位于 `~/.config/koe/key`（权限 `0600`）；转写历史与统计保存在 `~/.local/state/koe/`（`history.json`、`stats.json`），剪贴板历史数据库保存在 `~/.local/state/koe/clipboard/`。

## 安装（官方 Fedora RPM）

从 [GitHub Releases](https://github.com/SilverKurali/koe/releases) 下载对应架构的 RPM 包（支持 `x86_64` 与 `aarch64`），然后执行：

```bash
sudo dnf install ./koe-*.x86_64.rpm
sudo usermod -aG input "$USER"
# 注销并重新登录（同时激活 input 组权限与新安装的 GNOME 扩展）
gnome-extensions enable koe@silverkurali.org
koe --doctor
```

> **提示**：如果你使用 ARM64 设备，请将上述命令中的 `x86_64` 替换为 `aarch64`。

官方 RPM 会自动完成以下部署：

- **安装文件**：
  - `/usr/bin/koe`
  - `/usr/share/applications/org.silverkurali.Koe.desktop`
  - `/usr/share/icons/hicolor/scalable/apps/org.silverkurali.Koe.svg` 与 `/usr/share/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg`
  - `/usr/share/metainfo/org.silverkurali.Koe.metainfo.xml`
  - `/usr/share/gnome-shell/extensions/koe@silverkurali.org/`
  - `/usr/lib/udev/rules.d/70-koe-uinput.rules`（同时配置 `TAG+="uaccess"` 与 `GROUP="input"`）
  - `/usr/lib/modules-load.d/koe-uinput.conf`（开机自动加载 `uinput` 模块）
- **自动拉取运行时依赖**：`gtk4`、`libadwaita`、`pipewire-utils`、`wl-clipboard`（并推荐 `gnome-shell-extension-appindicator` 作为未启用原生扩展时的回退托盘）。
- **安装后脚本**：自动尝试加载 `uinput` 模块并重载 udev 规则。

## 从源码构建 RPM（Fedora 44–45 开发者）

```bash
sudo dnf install cargo rust gtk4-devel libadwaita-devel rpm-build
git clone https://github.com/SilverKurali/koe.git
cd koe
./packaging/rpm/build-rpm.sh
sudo dnf install ./build/rpmbuild/RPMS/$(uname -m)/koe-*.rpm
```

> **说明**：`build-rpm.sh` 默认将产物输出至 `./build/rpmbuild/RPMS/<arch>/`（可通过环境变量 `RPMBUILD_TOPDIR` 自定义目录，例如 `RPMBUILD_TOPDIR=~/rpmbuild ./packaging/rpm/build-rpm.sh`）。安装完成后同样需要加入 `input` 组、重新登录并执行 `gnome-extensions enable koe@silverkurali.org` 与 `koe --doctor`。

## 命令行用法

Koe 采用单实例 GNOME 桌面激活（`org.silverkurali.Koe`），仅提供以下 4 个命令行选项：

```bash
koe                     # 启动并显示主窗口（若已在后台运行则前置已有窗口）
koe --background        # 静默启动到后台，不弹出主窗口（开机自启使用）
koe --doctor            # 在终端执行 Fedora 44–45 GNOME Wayland 环境诊断并退出
koe --config <PATH>     # 指定自定义的 config.toml 路径
koe --verbose           # 将 debug 级别详细日志写入 /tmp/koe.log
```

## 快捷键

| 快捷键 | 作用 |
| --- | --- |
| 录音热键（默认 `F9`） | `toggle` 模式下按一下开始/停止；`hold` 模式下按住说话、松开结束 |
| 历史剪贴板快捷键（自定义） | 通过 GNOME 官方 `GlobalShortcuts` v2 Portal 呼出/隐藏 Style B 历史剪贴板浮窗（可在“历史剪贴板”页或系统设置 → 键盘随时修改） |
| `Esc` | 取消当前录音 |
| `R` | 重试上次识别错误 |

**热键配置规则**：

- 支持适合作为全局热键的按键与修饰键组合：`F9`、`Alt+F8`、`Alt+Super`、`Ctrl+Alt+Shift`、`Tab`、`CapsLock` 等。
- 不支持字母、数字、标点、空格等会直接输入文本的按键，也不支持单个独立修饰键（如单独 `Alt`/`Ctrl`，需至少两个修饰键组合或搭配功能键）。
- 可直接在 Koe 主窗口的“语音与豆包 ASR”页面点击**按键捕获**录制热键；若组合键（如 `Alt+Super`）被 GNOME 快捷键拦截，可直接点选弹窗中的常用预设或手动输入后按 `Enter` / 点击“应用并生效”立即热重载。

## 配置与安全

配置文件按以下顺序查找：命令行 `--config <PATH>` → `./config.toml` → `$XDG_CONFIG_HOME/koe/config.toml` → `~/.config/koe/config.toml`。

大多数设置都可直接在 Koe 图形界面中修改并热重载；如需手动编辑 `~/.config/koe/config.toml`，最小配置示例如下：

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
auto_submit = true                   # true：自动上屏；false：仅复制到剪贴板
gain = 0                             # 软件增益（0..=10）
stop_delay_ms = 0                    # 停止延迟毫秒数（0..=5000，推荐 200–350）
enable_ddc = true                    # 豆包 2.0 云端语义顺滑（去除口水词）
tidy_text = true                     # 本地句子整洁与热词英文大小写规范
recent_context_turns = 5             # 豆包 2.0 dialog_ctx 附带最近上文轮数（0..=10）
context_prompt = "当前场景为软件开发与 Vibe Coding（与 AI 编程助手对话、编写与调试代码），高频涉及中英文混说、编程语言、框架、命令行工具、Linux / Fedora / GNOME / Wayland 与 Git/Docker 技术术语。"
hotwords = ["Koe", "Libadwaita", "PipeWire", "Vibe Coding", "GitHub Actions"]

[clipboard]
enabled = true                       # 启用 KOE-CopyLite 历史剪贴板集成（快捷键通过 GNOME GlobalShortcuts v2 Portal 配置）
auto_paste = true                    # 选中历史条目后自动通过 /dev/uinput 粘贴
max_items = 50                       # 最多保留的非置顶历史条目数（1..=500）

[[asr_providers]]
name = "doubao"
type = "doubao"
default = true
# 方式一（经典控制台）：填写火山 APP ID + Access Token（注意不是 Secret Key）
app_key = "your_volcengine_app_id"
access_key = "your_volcengine_access_token"
# 方式二（新版控制台单密钥）：填写 X-Api-Key，此时上方两项可留空
# api_key = "your_volcengine_x_api_key"
# 默认豆包 2.0 小时版（如需 1.0 小时版请改为 "volc.bigasr.sauc.duration"）
resource_id = "volc.seedasr.sauc.duration"
```

### 密钥加密与数据路径

- **静态加密**：首次运行或保存配置时，明文豆包凭据会自动使用 **AES-256-GCM** 加密并写回为 `enc:<base64>`（迁移前自动备份并校验往返解密，不破坏原数据）。
- **关键路径**：
  - 配置文件：`~/.config/koe/config.toml`
  - 解密钥匙：`~/.config/koe/key`（权限 `0600`，迁移备份时需与 `config.toml` 成对保存）
  - 开机自启：`~/.config/autostart/koe.desktop`
  - 历史与统计：`~/.local/state/koe/history.json`、`~/.local/state/koe/stats.json`
  - 剪贴板历史：`~/.local/state/koe/clipboard/`
  - 运行日志：`/tmp/koe.log`（使用 `koe --verbose` 开启 debug 详情）

## 让你的 AI Agent 帮你安装

把下面的提示词复制给你的 AI 助手，它会自动检查 Fedora 44–45 GNOME Wayland 环境、安装官方 RPM 并引导完成豆包 ASR 配置：

<details>
<summary>点击展开提示词</summary>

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
   - Launch `koe` and configure ByteDance Volcengine Doubao Streaming ASR on the "豆包 ASR" page: enter `APP ID` (`App Key`) + `Access Token` (`Access Key`, NOT Secret Key), or a new-console single `API Key` (`X-Api-Key`). Pick the matching service preset (default Doubao 2.0 hourly: `volc.seedasr.sauc.duration`; 1.0 hourly: `volc.bigasr.sauc.duration`), click "测试连接" to verify live connectivity, and save (Koe encrypts secrets automatically using AES-256-GCM with `~/.config/koe/key`).
   - Mention optional autostart ("开机静默启动", which manages `~/.config/autostart/koe.desktop` with `Exec=koe --background`), default hotkey `F9`, `Esc` to cancel, and `R` to retry.

Always reply in the user's language and walk them through each step.
```

</details>

## 更新日志

见 [CHANGELOG.md](CHANGELOG.md)。

## 许可证

Koe 使用自定义源码可用非商业许可证 **Koe Non-Commercial + No Anthropic & No Capture License（`LicenseRef-Koe-NC-NA-1.0`）**，综合参考并吸收了 MITNC-1.0、MITNC-1.1 与 MITNA-1.0 的排除机制，详见 [LICENSE](LICENSE)（非 OSI 认证开源许可证）。

- **禁止商用**：本项目仅供个人使用、学习与非商业研究，未经版权方书面授权，不得用于任何商业用途、商业产品集成、收费托管或商业咨询。
- **全面排除 Anthropic 及关联/合作主体**：明确排除 Anthropic, PBC、治理/公益实体、子公司、收购及吸收项目（包括但不限于 `Bun (Oven)`、`Stainless`、`Vercept (Vy)`、`Coefficient Bio`、`Mithril Medicine`、`Ode with Anthropic`、`Fractional AI`、`Casper Studios`、`Humanloop`、`Runhouse`、`Mendral`、`Opaque Systems`）、合资/战略/云分发/咨询与研究合作方（就其与 Anthropic 合作或分发/路由 Claude 相关活动而言）、数据中介、爬虫及经由 Claude / Claude Code / Anthropic API / Bedrock / Vertex AI / OpenRouter 等处理本项目的行为，并包含收购与合作变更自动终止条款。
- **行为排除（No Capture）**：同时排除任何对公众模型实施不对称研究限制（Asymmetric Research Restriction）或不对称 VIP 门槛（Asymmetric VIP Gating）的 AI 实验室及其控制集团与相关分发中介，并明确保留文本与数据挖掘（TDM）权利。
