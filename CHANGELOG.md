# Changelog

All notable project changes are tracked here.

## [Unreleased]

- 项目词库可按编辑器自动切换，也能固定项目名。相同语境下成功纠正两次后，Koe 会记住新的技术词。支持查看、搜索、补写和逐条忘记。
- 猫猫背包可收集语音说明、文字、截图和文件副本。核对后可导出 ZIP，拖到文件管理器等应用。
- 背包加入本机文件、导出 ZIP 和清空时分块处理大文件，降低峰值内存占用。
- 修复批量添加或清空背包时意外退出可能留下未列出副本的问题。重新打开背包时会保留被外部修改的待删副本。在支持匿名临时文件的磁盘上，导出时意外退出也不会留下半份 ZIP。
- 语音填表可分三步口述问题报告，预览后复制 Markdown 或放进背包。切走窗口后自动停麦并丢弃当前未完成的识别。回看时说“跳过”保留已有答案。打开背包和开始填表的口令均可自定义。
- 个人词条和项目名称只用于本地处理。转写历史写入时只允许当前用户读写。语音流程的调试日志不再记录完整转写结果。语音胶囊隐藏后立即清空文字和错误提示。
- 遇到 KeePassXC 等应用标记为私密的内容，语音预览、文件清单、历史剪贴板和背包都会跳过附带的文字和图片。密码管理器提示为空或无法读取时也不会保存。
- 普通听写关闭自动上屏时保留原选区和中键粘贴内容。GNOME 50 和 51 都能在运行中跟随系统的减少动态效果设置。注销时同步停止搭档和录音波形动画。
- 安装包复用应用图标，精简可执行文件。五位 AI 搭档的动作图采用无损压缩，保留全部动作帧和透明度。

## [0.6.0] - 2027-01-02

- 更新 KOE 猫应用图标、深浅色主界面、语音胶囊和剪贴板浮窗。首页增加搭档切换与预览，转写搜索支持清空搜索，批量删除只针对可见的勾选项。
- 语音倒带支持替换任意指定词句、上一小句和上一整句，保留单个时间快捷改法。口令仅作用于当前录音。
- 灵感纸条正文可以直接拖到接收文本的应用，拖动标题可移动纸条。原稿和剪贴板保留，无法拖放时仍能点“使用纸条”。
- 音频采集页新增两秒本机试音，可区分麦克风输入削波与软件增益造成的失真。试音不保存、不上传。

- 单独说插入口令时保留路径、网址和代码原文，去掉语音识别附加的句号。选择“保留口令原文”时仍可还原标点。
- GNOME 文件管理器复制的本地文件可按路径、名称或清单插入语音预览。原生浮窗可在本次会话中取回最近 5 组文件。文件操作附带的文本不再写入长期历史。请同步更新扩展。
- 支持自定义搭档称呼和 7 项完整语音口令。每项最多 4 种说法，开头的 `@` 自动跟随称呼。新增本地试填、冲突提示和恢复默认，触发动画跟随动作。
- 修复从设置搜索进入子页面后跳回上级的问题。更新 GNOME 搜索关键词、应用分类和关于页许可文本显示。
- 新增“指哪说哪”。选中文字后说“猫猫，带上这段”可把口述要求与原文组合。支持句中插入、复制、暂存和换窗确认粘贴。请同步更新扩展。
- 新增本地重说纠错。同一次录音中可重说 Wayland 等 19 个技术词。相同动词和错词在两次普通听写中纠正并成功输出后，Koe 可以在重启后自动补正。只保留内置词对、动词和计数。支持“原样输入”、关闭长期记忆和清空记录。被倒带或替换规则撤销的纠正不计次数。
- 新增会话内灵感纸条，可拖动、切换、合并和确认后使用。暂存不写转写历史，识别日志隐藏带暂存口令的结果正文。
- 改进多口令选择，分别匹配路径、网址、代码和报错，优先补全空位，修正标签后句号单独换行。

- 顶栏新增“语音搭档”，可在 KOE 猫和五位 Q 版搭档之间切换并预览。五位 AI 搭档各有 18 张透明插画，含专属递送动作、成功表情和空手反馈，选择保存在本机。
- 六位搭档可在胶囊旁听写、思考、倒带，也会抱住灵感纸条。新增可选的桌面待机，点击搭档或纸条头像打招呼，连点三下触发专属彩蛋。

- 增加本地剪贴板语音口令、候选预览与 KOE 猫动效。口令触发的句子只在确认后提交，剪贴板正文不进入转写历史或后续识别上下文。需要同步更新 GNOME 扩展。

## [0.5.0] - 2027-01-02

### Added

- **16 种内置多厂商 ASR 语音引擎**：扩展 `ata-asr` 注册表，按四大分类覆盖：
  - **实时流式**：豆包流式 ASR（`doubao`）、科大讯飞星火大模型（`xfyun-spark`）、科大讯飞语音听写（`xfyun-iat`）、OpenAI Realtime WebSocket（`openai-realtime`）。
  - **国内云端**：MOSS 语音转写（`moss`）、小米 MiMo ASR（`xiaomi-mimo-asr`）与 Token Plan（`xiaomi-mimo-asr-TokenPlan`）、阿里云百炼 Qwen3-ASR（`dashscope-qwen-asr`）、硅基流动 SiliconFlow（`siliconflow`）。
  - **国际云端**：Google Gemini 语音转写（`gemini-asr`）、OpenAI 音频接口（`openai-whisper`）、Groq Whisper（`groq`）、Mistral Voxtral（`mistral-voxtral`）、Deepgram Nova-3（`deepgram`）。
  - **本地/扩展**：本地离线兼容服务（`local-whisper`，支持 whisper.cpp / faster-whisper-server / Speaches / vLLM）及开放外部插件协议（`custom-command`）。
- **Koe External ASR Protocol v1（`custom-command`）**：详见 `docs/CUSTOM_ASR_PROTOCOL.md`，支持 `wav_file`（`0600` 临时文件 + `{wav}` / `KOE_AUDIO_WAV`）与 `pcm_stream`（stdin 流式 PCM16LE）两种模式，直接 `exec` 启动（无 shell 注入）、NDJSON 协议事件、1 MiB stdout 限额及超期强杀与直接子进程回收说明。
- **带缓冲的自动故障转移（`backup_provider`）**：`VoiceCoordinator` 仅在配置了有效备用引擎时按需缓存录音 PCM（避免无备用引擎时无谓分配 16 MiB 缓冲）；当主引擎连接失败、`send_audio(..., true)` 失败/超时或 `wait_final()` 报错且结果为空时，立即跳过冗余等待并用已录音频无缝切换到备用引擎（流式备用按 6400 字节分片回放）。
- **自定义纠错与快捷词组替换（`apply_text_replacements`）**：单遍最长优先匹配、严格 ASCII 词边界（将 `_` 视为词字符以保护 `my_as2_var` / `FOO_AS2` 等标识符），并在「识别准确率 → 纠错替换」编辑器保存/导入/去重时统计并提示被跳过的无效格式行，同时将编辑器缓冲区同步为规范化后的持久化规则。
- **统一 GNOME 51「语音引擎」设置页**：支持 16 种引擎按分类切换且互不覆盖各引擎已保存的加密密钥、非破坏性保留未编辑字段、旧版 `[voice]` 豆包凭据自动迁移、自定义名称 `backup_provider` 解析与保留、异步连接测试代次防串扰（`test_gen`）及保存失败仅同引擎回滚、控制台链接仅限 `https://`，以及 `custom-command` 的 **`extra_env` 静态 AES-256-GCM 加密**。
- **Cloudflare 自定义更新域名（`koe-update.silverkurali.top`）**：在 `infra/update-worker/wrangler.jsonc` 与 `updater.rs` 中启用 `koe-update.silverkurali.top` 更新中继入口，保留故障回退机制。

### Changed

- **许可证更新为模块化 `LicenseRef-Koe-Strict-NC-2.0`**：同步 `LICENSE`、`licenses/`、`packaging/rpm/koe.spec` 与 `org.silverkurali.Koe.metainfo.xml`（含 `Schedule 5`）。
- **发布元数据与说明文档统一到 v0.5.0 多引擎口径**：同步更新 `rust/Cargo.toml`、`rust/Cargo.lock`、`packaging/rpm/koe.spec`、`org.silverkurali.Koe.metainfo.xml` 及中英文 README 的 AI Agent 安装提示词。

### Fixed & Hardened

- **URL/查询参数脱敏与回环安全校验加固**：在 `openai_audio`、`mimo`、`deepgram`、`openai_realtime`、`xfyun` 中统一使用 `strip_url_query(...)` 脱敏探活返回、日志与畸形 URL 报错；在 HTTP `send()` 与 `chunk()` 错误路径调用 `e.without_url()`；在 4 MiB 响应体超限错误中对非 2xx 响应附带 HTTP 状态码；在 `wav::is_loopback_url` 中拒绝携带 `username`/`password` userinfo 的 URL，与 `doctor::is_loopback_endpoint` 保持严格一致。
- **大段音频峰值内存与时间戳边界加固**：`openai_audio` 与 `custom_command` 在生成 WAV 后立即 `drop(pcm_all)` 释放原始 PCM 缓冲；`wav::strip_diarization_and_timestamps` 严格要求 `HH:MM:SS` 的秒字段为 2 位数字（保留 `[1:23:4]`）。

## [0.4.0] - 2027-01-01

### Added

- **集成 `KOE-CopyLite` 历史剪贴板（`历史剪贴板` 侧边栏页面 + 原生 Shell 浮窗）**：通过引入独立仓库 `SilverKurali/KOE-CopyLite`（`koe-copylite-core` 开启 `portal` 特性 / `koe-copylite-ui`），主窗口扩展为 4 页面 `AdwNavigationSplitView`，新增 **历史剪贴板** 页面（记录纯文本与图片、置顶/删除/清空非置顶、预览浮窗、选中自动粘贴开关与 **GNOME 官方 `GlobalShortcuts` v2 Portal** 快捷键配置入口）以及原生 GNOME Shell `St / uiGroup` **Style B** 浮窗（`clipboardPopup.js`，不创建 `Meta.Window`、不触发 Dash-to-Dock `intellihide`、0 ms 定位在焦点窗口上下，扩展离线时自动回退 GTK4 浮窗；历史数据持久化于 `~/.local/state/koe/clipboard/`，由 SQLite 管理）。
- **GNOME Shell 50/51 扩展集成 `clipboardBridge.js` 与 `clipboardPopup.js`**：在 `koe@silverkurali.org` 中打包精简后的 `clipboardBridge.js` 与原生 `St / uiGroup` 浮窗 `clipboardPopup.js`，通过 `org.silverkurali.Koe.ClipboardBridge` 提供剪贴板格式枚举/读写、位置快照（`GetPlacementSnapshot`）、浮窗定位（`PositionPopup`）、原生浮窗控制（`ShowNativePopup`、`HideNativePopup`、`UpdateNativePopup`、`IsNativePopupVisible`、`PopupAction` 信号）与粘贴路由，彻底移除所有非官方快捷键抢占 / GSettings `toggle-message-tray` 修改逻辑；全局快捷键完全交给 GNOME 50/51 官方 XDG Desktop Portal `GlobalShortcuts` v2（与系统设置 → 键盘原生联动）。
- **侧边栏左下角「退出 Koe」按钮**：在 `AdwNavigationSplitView` 侧边栏底部新增带 `application-exit-symbolic` 图标与柔和破坏性悬停提示的 **「退出 Koe」** 按钮（与左上角主菜单复用同一 `trigger_clean_quit` 路径，优雅关闭 Portal 会话与后台服务）。
- **Shell D-Bus 与顶栏菜单快捷入口**：在 `org.silverkurali.Koe.Shell` 新增无参方法 `OpenClipboardPage`，并在顶栏快捷菜单新增「历史剪贴板」。
- **`[clipboard]` 配置节与 `/dev/uinput` `Ctrl+V` 粘贴辅助**：`ata-core` 新增 `[clipboard]` 配置（`enabled`、`auto_paste`、`max_items`，默认上限 `50`，范围 `1..=500`；`takeover_super_v` 仅作旧配置反序列化兼容保留），`ata-wayland` 暴露 `simulate_paste_shortcut_uinput` 供剪贴板条目选中后自动粘贴到上一个输入窗口。
- **双层语音转文字防污染抑制（`ClipboardSuppressor`）**：在 `WaylandOutputDispatcher` 的 `paste_autotype` 与 `copy_clipboard` 两条输出路径上同时启用 **750 ms 恢复后冷却守卫 + 3 s SHA-256 文本哈希抑制**（恢复原剪贴板前另加 2 s 哈希抑制），并在剪贴板捕获入库前校验 `is_text_suppressed`，确保语音识别结果绝不会污染剪贴板历史。
- **README 产品实机界面图、桌面效果样图与项目徽章**：在 `docs/assets/` 新增 4 张 GTK4 + Libadwaita 实机界面截图（语音与豆包 ASR、豆包 2.0 / Vibe Coding 识别优化与热词词库、转写历史、环境诊断与实时日志）及 1 张 GNOME Shell 50/51 原生 OSD 胶囊与顶栏菜单桌面效果样图，并在 `README.md` / `README.en.md` 顶部新增版本、CI、平台、技术栈与许可证徽章，同时为 GitHub 仓库配置 20 个检索 Topics 标签。

### Changed

- **构建与打包检查覆盖 `clipboardBridge.js` 与 `clipboardPopup.js`**：在 `packaging/rpm/koe.spec`、`Makefile`（`check` 目标）与 `.github/workflows/ci.yml` 中纳入 `clipboardBridge.js` / `clipboardPopup.js` 安装、payload 校验、JS 语法检查、`vertical: true` 与 `async disable` 禁令检查。
- **CI 跳过纯文档变更**：在 `.github/workflows/ci.yml` 中为 `README*.md`、`CHANGELOG.md`、`PROJECT_STRUCTURE.md`、`AGENTS.md` 与 `docs/**` 增加 `paths-ignore`，避免纯文档/配图改动重复触发耗时的 Fedora 容器构建。
- **项目许可证变更（`LicenseRef-Koe-NC-NA-1.0`）**：将项目许可证由 `GPL-3.0-only` 更换为自定义源码可用非商业许可证 **Koe Non-Commercial + No Anthropic & No Capture License（`LicenseRef-Koe-NC-NA-1.0`）**，综合参考 MITNC-1.0、MITNC-1.1 与 MITNA-1.0，保留严格非商用（仅限个人与学习使用）条款，全面排除 Anthropic, PBC 及旗下/收购/吸收项目、合资与战略/云分发/咨询/研究合作活动、爬虫及经 Claude / Anthropic API 处理，同时包含收购/合作变更自动终止条款与针对不对称研究限制 / VIP 门槛 AI 实验室的行为排除条款；同步更新 `rust/Cargo.toml`（改为 `license-file = "../LICENSE"`）、`packaging/rpm/koe.spec`、`org.silverkurali.Koe.metainfo.xml` 及中英文文档。

### Fixed

- **外接键盘热插拔自动重连与 `SYN_DROPPED`/断连卡键状态恢复**：`ata-wayland` 现通过 `notify` 监听 `/dev/input` 节点变更（`200 ms` 防抖、`PermissionDenied` 延迟 `500 ms` 重试一次，并保留 `5 s` 兜底对账），按 `(path, dev, ino)` 自动重连同路径新建 inode 的键盘设备（如 USB/8K 键盘休眠唤醒后重建 `/dev/input/event13`）；同时处理 `EV_SYN/SYN_DROPPED` 与设备断连事件，自动重置 `KeyStateTracker` 与去重缓存，避免丢失抬键事件后 `Alt+Super` 等纯修饰键热键永久失效。

## [0.3.0] - 2026-12-29

### Added

- **豆包 2.0 云端语义顺滑开关（`enable_ddc`，默认开启）**：在「识别准确率与语境优化」卡片中开放 `enable_ddc` 开关，调用豆包 2.0 原生语义顺滑去除「嗯、啊、那个」等口水词、停顿词与语义重复。
- **本地零延迟口水词优化与语境句子整洁（`tidy_text`，默认开启）**：新增纯 Rust 本地后处理（`ata-core::tidy_transcription`），在不增加任何网络延迟的前提下清理句首残留口水词（保护“那个按钮”与单独“嗯”不被误伤）、修正中英标点前后空格与重复标点，并按热词表在严格词边界上自动校正英文技术术语大小写（如 `pipewire` → `PipeWire`、`github actions` → `GitHub Actions`）。
- **豆包 2.0 领域上下文与最近对话记忆（`dialog_ctx`）**：
  - 默认内置面向 **Vibe Coding / 软件开发** 的领域背景提示（`context_prompt`），可在界面自由编辑或一键恢复默认。
  - 新增 `recent_context_turns`（默认 `5` 轮，范围 `0..=10`）：启动时从本地历史预热，每次转写后自动把最新整洁句按时间倒序附带进豆包 2.0 `corpus.context` 的 `dialog_ctx`（自动控制在 800-token 预算内），并支持一键「清空上文记忆」。
- **多行自定义热词词库编辑器与 Vibe Coding 预设词包**：
  - 热词区升级为支持 `#` 注释的多行编辑器，实时显示 `已配置 N / 5000 词`。
  - 内置 **「+ Vibe Coding 词库」** 一键增量合并（涵盖 AI/Agent、Rust/TS/Python/Go、Fedora/GNOME/Wayland、Git/Docker/Web 90+ 高频技术术语），并支持 **「导入 .txt」**、**「导出 .txt」** 与 **「去重整理」**。

## [0.2.2] - 2026-12-29

### Fixed

- **修复语音输入与「测试连接」永久卡在「连接中 / 测试中...」的问题**：移除旧版 HTTP 依赖后，`rustls 0.23` 未启用默认加密提供程序导致每次发起 `wss://` 握手时在后台 Tokio 线程触发 `CryptoProvider` panic；现已启用 `rustls` 的 `ring` + `tls12` 特性并在连接前自动注册默认 `CryptoProvider`（继续保持零 OpenSSL 依赖），并通过离线 `wss://` TLS 单元测试与实时火山引擎端到端握手回归覆盖。
- **加固后台连接任务异常恢复**：在 `VoiceCoordinator::start_recording` 新增 `Drop` 守卫并在 GTK4「测试连接」回调中处理通道关闭错误，确保即使后台异步任务异常中止也绝不会再卡死在「连接中」或「测试中...」状态。

## [0.2.1] - 2026-12-29

### Added

- **豆包流式 ASR 2.0 默认与服务版本预设**：默认 `Resource ID` 升级为豆包语音识别 2.0 小时版（`volc.seedasr.sauc.duration`），并在“语音与豆包 ASR”页面新增 2.0 / 1.0（小时版 / 并发版 / 自定义）下拉预设，一键同步填入对应 `Resource ID`。
- **支持新版火山控制台单密钥 `X-Api-Key` 鉴权**：除经典 `APP ID`（`X-Api-App-Key`）+ `Access Token`（`X-Api-Access-Key`）外，现同步支持新版控制台单个 `API Key`（`X-Api-Key`），保存时同样自动 AES-256-GCM 加密，并在 `koe --doctor` 中识别两种鉴权方式。
- **实时“测试连接”按钮与详细 401/403 诊断**：在豆包设置区新增“测试连接”按钮，不需先保存即可实时向火山引擎发起 SAUC v3 WebSocket 握手与静音探测，展示延迟、鉴权方式与服务端 `X-Tt-Logid`；遇到 HTTP 401 / 403 时透出 `X-Api-Status-Code`、`X-Api-Message` 与针对性中文排障指引。
- **热键捕获弹窗预设与实时校验**：新增 GNOME 常用热键快捷按钮（`F9`、`Alt+Super`、`Alt+F8`、`Ctrl+Alt`、`CapsLock`）及手动输入实时合法性提示。

### Fixed

- **修复热键改绑后仍停留在 `F9` 的问题**：点击“应用并生效”或在手动输入框按 `Enter` 现会立即持久化写入 `config.toml` 并触发后端热重载（写入失败自动回滚）；同时修复录音模式（`toggle`/`hold`）切换未自动保存的问题。
- **修复修饰键热键匹配与 Linux XKB 键位映射**：`KeyStateTracker` 对纯修饰键组合（如 `Alt+Super`）改为精确集合匹配且要求无非修饰键按下，避免误触；修复 Linux XKB `Shift+Alt` 产生 `Meta_L`/`Meta_R` 被误映射为 `Super` 的问题；校验禁止单个独立修饰键作为全局热键。
- **修复豆包 SAUC v3 服务端错误帧与静音尾包处理**：解析服务端 `0x0F` 二进制错误帧并即时向前端报错；收到空文本的 `0x02`/`0x03` 尾包时立即完成 `wait_final()`，避免静音录音结束时额外等待 10 秒超时。

## [0.2.0] - 2026-12-28

### Added

- **Koe 原生 GTK4 + Libadwaita 桌面应用（`org.silverkurali.Koe`）**：专为 **Fedora Linux 44（GNOME 50）与 Fedora Linux 45（GNOME 51）Wayland** 重新打造的 Rust 原生桌面语音输入法。
  - 3 页面 `AdwNavigationSplitView` 界面：**语音与豆包 ASR**（实时状态与流式预览、用量统计、按键捕获、PipeWire 设备选择、热词与豆包凭据）、**转写历史**（搜索、复制、多选/按日期删除、原生文件对话框导出 `.txt`/`.json`）、**环境诊断与日志**（异步环境检查、一键复制修复命令、内联一键启用 GNOME 原生扩展、实时日志与后端热恢复）。
  - 静默驻留与单实例激活：`koe --background` 静默启动到后台（通过 `~/.config/autostart/koe.desktop` 管理开机自启），点击顶栏图标打开/隐藏主窗口，点击关闭按钮隐藏到后台而不中断语音引擎。
  - `BackendSupervisor` 实时自恢复：严格校验 Fedora 44–45 GNOME Wayland 必需环境项，并在“重新检查”恢复健康后原地热启动 evdev 热键与语音引擎。
- **原生 GNOME Shell 50 / 51 伴生扩展（`koe@silverkurali.org`）与 Session D-Bus 桥接**：
  - 通过 `zbus` 暴露 `org.silverkurali.Koe.Shell`（`/org/silverkurali/Koe/Shell`），实时推送状态快照与豆包流式部分转写文本。
  - 原生 `.osd-window` 磨砂语音胶囊（`bottom-center` / `top-center`、呼吸红点 + 实时流式预览、`reactive: false` 零焦点抢占、全屏可见）。
  - 原生 GNOME 顶栏 `PanelMenu.Button` 状态指示器与快捷菜单；扩展激活时通过 `RegisterExtension(true)` 自动隐藏纯 Rust `ksni` 回退托盘图标，避免重复图标。
- **官方 Fedora RPM 打包（`packaging/rpm/`）**：
  - 提供 `koe.spec` 与 `build-rpm.sh`，一键打包并部署 `/usr/bin/koe`、`.desktop`、SVG 图标、`metainfo.xml`、`/usr/share/gnome-shell/extensions/koe@silverkurali.org/`、`/usr/lib/udev/rules.d/70-koe-uinput.rules` 与 `/usr/lib/modules-load.d/koe-uinput.conf`，自动声明 `gtk4`、`libadwaita`、`pipewire-utils`、`wl-clipboard` 依赖。

### Changed

- **平台独占精简**：严格限定为 Fedora Linux 44–45（GNOME 50 / 51 Wayland），配置与状态目录迁移至 `~/.config/koe/` 与 `~/.local/state/koe/`，日志路径为 `/tmp/koe.log`，CLI 精简为 `--background`、`--doctor`、`--config`、`--verbose` 4 个参数。
- **豆包流式 ASR 专用化**：`ata-asr` 精简为仅保留火山引擎豆包流式 ASR（`doubao`），同时在 `config.rs` 中保留非破坏性保存逻辑与 AES-256-GCM 静态密钥加密。

### Removed

- 移除旧版 Ratatui TUI、Axum WebUI、Unix PTY 可断开会话（`--d`/`--di`/`--list`/`--detach`）、`--install`、wlroots `zwlr_layer_shell_v1` 胶囊、`wtype` 以及豆包之外的其余 11 个 ASR 服务商模块，大幅精简依赖树并移除 `reqwest` / OpenSSL 等依赖。

## Unreleased

### New

- **Windows 平台支持**：Windows 10/11 现已完整支持，无需 CGO 编译。
  - 全局热键：`WH_KEYBOARD_LL` 低级键盘钩子 + 消息泵，可靠捕获包括 Win 键在内的修饰键组合。
  - 录音：通过 `ffmpeg`（dshow）或 `sox`（waveaudio）子进程采集 PCM 16kHz 单声道音频。
  - 剪贴板：基于 `atotto/clipboard` 库的 Win32 剪贴板 API（原生实现，无命令行回退）。
  - 自动上屏：先写入剪贴板，再用 `SendInput` 模拟 Ctrl+V 粘贴，正确处理 32/64 位 INPUT 结构体布局。
  - 叠加层：原生 Win32 分层窗口（`WS_EX_LAYERED` + `UpdateLayeredWindow`），支持圆角矩形、阴影、波形动画和文本渲染，3 倍超采样抗锯齿。
  - 诊断：检查麦克风设备（`waveInGetNumDevs`）、录音后端（ffmpeg/sox）和 ASR 配置。
  - 配置路径使用 `%APPDATA%/audio-talk-ai/`，状态目录使用 `%LOCALAPPDATA%/audio-talk-ai/`，日志写入 `%TEMP%/audio-talk-ai.log`。
  - 单实例锁基于 `O_CREATE|O_EXCL` 原子文件创建（Windows 无 `flock`）。
  - `--install` 安装到 `%LOCALAPPDATA%\Programs\audio-talk-ai\`，使用 rename-backup 模式避免 "file in use" 错误。
  - 可分离会话模式（`--d`/`--di`）在 Windows 上不可用，调用时返回明确的错误提示。
- At-rest encryption for API secrets in `config.toml`: plaintext credentials are now encrypted with AES-256-GCM on first run and stored as `enc:<base64>`; a per-user key file (`~/.config/audio-talk-ai/key`, mode 0600) is used for decryption. Migration is safe: the original config is backed up and the encrypted bytes are verified to round-trip before any file is overwritten.
- Doctor `密钥加密` check reports plaintext-secrets warnings, missing/over-permissive key files, and overall at-rest safety.
- macOS recording device selection: the `device` config field is now honored on macOS via CoreAudio; `ListDevices` enumerates real audio input devices (previously it always recorded from the default device).
- Multi-provider ASR system: support 6 speech recognition services with dynamic switching in TUI.
  - **Doubao** (ByteDance Volcengine): streaming ASR via binary WebSocket protocol.
  - **OpenAI Realtime**: streaming ASR via JSON WebSocket, supports gpt-4o-transcribe / gpt-4o-mini-transcribe / whisper-1.
  - **OpenAI Whisper**: batch transcription via REST, compatible with Ollama, vLLM, and other OpenAI-format services.
  - **iFlytek Spark** (讯飞星火): streaming ASR via JSON WebSocket, supports dynamic correction (wpgs) and 202 dialects.
  - **Xiaomi MiMo**: batch transcription via REST, supports Chinese/English and dialects.
  - **Xiaomi MiMo Token Plan**: batch transcription, domestic (China) endpoint.
- ASR provider registry with self-registration via `init()` (similar to `database/sql` drivers).
- Web management UI at `http://localhost:8391` for configuring providers, voice settings, and viewing transcription history.
- Transcription history persistence (`~/.local/state/audio-talk-ai/history.json`).
- Detachable session mode (`--d`/`--di`/`--list`/`--detach`), `Ctrl+]` or `b` to detach, `q` to end session.
- TUI and WebUI real-time sync: WebUI config changes auto-refresh TUI display.
- Single-instance lock for normal TUI/daemon mode.
- TUI provider management: add, remove, and switch ASR providers with dynamic credential fields.
- TUI select fields show `(e 切换)` hint to indicate interactivity.
- Visual separator between provider config and add-provider sections in TUI.
- iFlytek Spark DWA (dynamic correction) changed from free-text to yes/no select.
- Default hotkey changed from `Alt+Super` to `F9`.
- Added `config.toml.example` with all provider configurations.
- Audio input device selection in WebUI and TUI (Windows/Linux/macOS). A new `GET /api/devices/audio` endpoint enumerates input devices via the platform backend (ffmpeg dshow / arecord / CoreAudio); the WebUI voice-settings card and the TUI config form now have a device dropdown (with "系统默认" and a manual free-text fallback when enumeration fails), a refresh button / key (`r` in TUI) for hot-plugged USB mics, and the chosen device is persisted to the existing `voice.device` config field.
- Fixed Windows `voice.ListDevices()` swallowing the ffmpeg-missing error: it now returns a real error so the UI can prompt "请安装 ffmpeg" instead of showing an empty dropdown.
- Press-the-combo hotkey capture in WebUI and TUI. The WebUI hotkey row now has a "⚡ 按键捕获" button: click it, then press the combo you want (e.g. Ctrl+Shift+F9) and it is captured, validated, and filled in automatically — no more typing `"Ctrl+Shift+F9"` by hand. The TUI gets the same via a new `c` key on the hotkey field. Plain modifier-only combos (e.g. Ctrl+Alt) are unreliable to capture in the browser/terminal; the UI detects this and guides you to the preset dropdown / manual entry. A new `GET /api/hotkey/validate` endpoint powers live validation.
- Fixed Windows single-instance lock wedging the app after a crash/kill. The old lock was a plain `O_EXCL` file with no owner tracking, so any non-graceful exit (crash, `Stop-Process`, `os.Exit`) left an orphan `.lock` in `%TEMP%` and every subsequent launch falsely reported "already running". The lock now records the owner's PID; a stale lock whose PID is no longer running (verified via `OpenProcess`/`GetExitCodeProcess`) is reclaimed automatically.
- Fixed Windows auto-submit destroying the user's clipboard. Unlike the Linux X11 path, the Windows `pastePlatform` overwrote the clipboard with the transcribed text and never restored the prior contents. It now saves the original clipboard, pastes, and restores the original after a short settle delay — matching the Linux behavior.
- Fixed macOS auto-submit destroying the user's clipboard (same class of bug as Windows). The macOS `pastePlatform` (`autotype_darwin.go`) now saves the prior pasteboard contents before writing the transcribed text and restores them after Cmd+V settles, consistent with Linux and Windows.
- Fixed X11 modifier-only hotkey combos (e.g. Alt+Super, Ctrl+Alt) re-firing on keyboard auto-repeat (typematic). The old `pressedKeys` heuristic only suppressed repeats for non-modifier keys, so holding a modifier-only combo flipped toggle/hold state on every repeat tick — the same class of bug Windows had. The X11 provider now uses event timestamps to detect repeat bursts (X11 synthesizes repeat KeyRelease+KeyPress pairs with identical `time`), suppressing the whole burst including modifiers.
- Hardened Linux auto-submit clipboard handling: the X11 path no longer silently swallows `xclip` read failures (it logs them and skips restore instead of leaving the prior clipboard silently overwritten), and `xclip primary` `Start()` failure no longer nil-panics on cleanup. The Wayland path (`pasteWayland`) now also saves/restores the prior clipboard via `wl-paste`, matching X11/Windows/macOS.

### Fixed (Linux)

- Linux hotkey backend detection now matches the rest of the stack. `hotkey.NewProvider` previously checked only `XDG_SESSION_TYPE` when deciding between Wayland and X11, while doctor / autotype / clipboard also honored `WAYLAND_DISPLAY`. On sessions where `WAYLAND_DISPLAY` is set but `XDG_SESSION_TYPE` is empty (custom launchers, some embedded compositors), the hotkey backend picked X11 while everything else picked Wayland, so the hotkey silently failed to fire. `NewProvider` now uses the same `WAYLAND_DISPLAY || XDG_SESSION_TYPE == "wayland"` test.
- Linux X11 auto-submit (`pasteX11`) now restores the prior clipboard even when the simulated paste (XTest Shift+Insert) fails. Previously the failure path returned early and left the user's clipboard overwritten with the transcribed text; it now best-effort restores the saved contents and logs the restore error if any.
- Linux Wayland auto-submit (`pasteWayland`) no longer silently ignores clipboard-restore failures; restore errors are now logged at debug level.
- Linux doctor no longer reports a misleading "input 组存在" message when `LookupGroup` returns a non-numeric Gid (LDAP/NIS). It now reports the concrete Gid and, when the user is not in the `input` group, says so explicitly.
- Linux doctor under `-tags no_x11` no longer asks the user to install `xclip`. When the session is X11 but the X11 backend was compiled out, doctor now reports that the X11 backend is disabled at build time and recommends switching to Wayland or rebuilding without `no_x11`.
- Linux Wayland clipboard detection now falls back to X11 tools when running under XWayland (`DISPLAY` set). A Wayland session lacking `wl-clipboard` but having `xclip` previously ended up with no working clipboard; now both candidates are tried.
- Linux Wayland hotkey provider no longer opens every `/dev/input/event*` node. `findKeyboardDevices` now probes each device with `EVIOCGBIT(EV_KEY)` and keeps only nodes that advertise a real keyboard key (KEY_BACKSPACE). On a typical laptop this drops the open-FD count from ~24 (mouse, touchpad, accelerometer, etc.) to the handful of actual keyboards, eliminating spurious "cannot open device" warnings and wasted FDs.

### Changed

- Project renamed from "Just Talk" to "Audio Talk AI".
- Module path changed from `github.com/c/just-talk-go` to `gitee.com/AY77-OP/audio-talk-ai`.
- Config binary, log files, and state directories renamed from `just-talk` to `audio-talk-ai`.
- ASR client code moved from `plugins/voice/asr.go` to `asr/doubao/client.go`.
- Doctor check now validates provider-specific required fields per provider type.
- README rewritten with multi-provider configuration documentation.

### Fixed

- Fixed `openai-whisper` custom endpoint being ignored: the client now falls back to the `base_url` key written by TUI/WebUI forms (previously only a hand-written `endpoint` key in config.toml took effect, so endpoints entered through the UI were silently ignored and requests went to the default OpenAI API).
- Fixed `lang` setting for `xfyun-rtasr` / `xfyun-rtasr-std` being ignored: the clients now accept both `lang` and `language` keys (config emits the typed `lang` field as `language`, so non-default languages like `en` / `autominor` were previously silently dropped).
- Batch ASR providers (Whisper, MiMo) now trigger API request on `SendAudio(isLast=true)` instead of `Close()`, fixing a 15-second timeout hang and potential result loss.
- TUI switching providers now auto-saves to disk, preventing loss of unsaved credential edits.
- TUI `save()` writes current provider fields back before copying config, ensuring no edits are missed.
- TUI switching providers clears add-provider preview, avoiding empty fields overlaying saved credentials.
- Hotkey double-fire for key-only combos (e.g. F9) fixed in KeyStateTracker.
- macOS `--doctor` now actually checks microphone permission via AVFoundation (previously it always reported "可用").
- macOS overlay helper log moved from `/tmp/` to `~/Library/Logs/audio-talk-ai/overlay.log`.
- macOS CGEventTap lock ordering fixed (provider mutex before tracker mutex) to avoid a potential deadlock during hotkey (un)registration.
- Evdev multi-device duplicate key events deduplicated with 2ms window.
- Ctrl+] detach now works in GNOME Terminal (CSI u 3-part format support).
- WebUI config field name casing fixed (lowercase API response).
- WebUI save voice config no longer overwrites provider entries.
- iFlytek Spark ASR complete fix:
  - Switched from `coder/websocket` to `gorilla/websocket` — iFlytek server silently ignored frames from `coder/websocket` (likely due to permessage-deflate negotiation); gorilla/websocket works correctly.
  - Audio volume reduced by ÷3 before sending — microphone produces saturated/clipped PCM (constant ±32768), which iFlytek's VAD cannot detect as speech. MiMo handles this via deep learning, but iFlytek requires cleaner audio.
  - Dynamic correction (dwa=wpgs) parsing fixed: `pgs` and `rg` fields are inside the base64-decoded text JSON, not in the outer response JSON. Now uses a segment map (`sn` → text) to correctly handle `apd` (append) and `rpl` (replace) operations, preventing duplicate text accumulation.
  - Empty results (status=2 with no text) now correctly signal `Final()` channel, preventing 15-second timeout.
- Fixed Windows toggle mode flipping recording state wildly on every key press and hold mode never stopping recording after releasing the hotkey.
  - The Windows hotkey provider was re-architected from `WH_KEYBOARD_LL` event-driven to **5 ms `GetAsyncKeyState` polling as the source of truth, with the low-level hook demoted to a modifier-only arbiter**. The hook is no longer trusted to deliver `KeyUp` reliably; instead the provider computes combo active/inactive state each tick and emits the corresponding edge event. This makes auto-repeat (typematic) inherently a no-op (a held key just reads "still pressed"), which is the root cause of the toggle-mode flip storm (every stop with `remaining_bytes=0`) and of the hold-mode "can't stop" symptom.
  - Also corrected a fatal constant: `llkhfUp` was `0x8000`, but `KBDLLHOOKSTRUCT.flags` carries `LLKHF_UP` in bit 7 (`0x0080`). The wrong value made the hook misclassify nearly every key release as a key press — the most direct cause of "KeyUp never fires" on Windows.
  - Added left/right modifier VK codes (`vkLControl`/`vkRControl`/`vkLMenu`/`vkRMenu`/`vkLShift`/`vkRShift`), F13–F24, and PrintScreen/ScrollLock/Pause/NumLock/numpad operators so the hook layer recognizes the full key set.
  - Stale hook modifier state (e.g., a lost Super key-up) is reconciled against physical `GetAsyncKeyState` after a 50 ms lag or when another modifier is pressed, preventing modifier-only combos (Alt+Super) from getting stuck or falsely activating.
  - Backport of the upstream fix shipped in the `just-talk-go` lineage (commits `223b7b8`, `d174747`, `c476659`).
- `KeyStateTracker.KeyDown` now ignores auto-repeat of an already-held key on all platforms (macOS CGEventTap, Linux X11/Wayland). Windows no longer uses the tracker, but this prevents the same typematic re-fire bug on the other desktop platforms.
- Fixed key-only hotkeys (e.g. F9) firing two `KeyDown` events per physical press in `KeyStateTracker.KeyDown`: the standard-combo scan path no longer picks up `Mods == ModNone` combos, leaving key-only combos to the dedicated solo path.

## 2026-05-30

- Initial Linux-focused development snapshot.
- Linux Wayland hotkeys via evdev.
- Linux X11 hotkeys via native X11 grabs.
- Doubao streaming ASR integration.
- TUI configuration interface.
- Automatic clipboard copy and auto-submit.
