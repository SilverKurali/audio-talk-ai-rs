# 项目结构

Koe 是专为 **Fedora Linux 44–45（GNOME 50 / 51 Wayland）** 打造的原生 Rust + GTK4 / Libadwaita 语音转文字桌面输入法。

```text
koe/
├── rust/                                          # Rust Cargo Workspace（版本 0.4.0）
│   ├── Cargo.toml                                 # Workspace 清单与公共依赖（含 KOE-CopyLite 锁定 rev）
│   ├── Cargo.lock                                 # 锁定依赖版本（RPM --locked 构建使用）
│   └── crates/
│       ├── ata-core/                              # 核心配置、加密、状态、历史与语音协调器
│       │   └── src/
│       │       ├── config.rs                      # ~/.config/koe/config.toml 解析、热重载与豆包/[clipboard] 配置读写
│       │       ├── crypto.rs                      # AES-256-GCM 凭据加密与 ~/.config/koe/key (0600)
│       │       ├── history.rs                     # ~/.local/state/koe/history.json 转写历史持久化
│       │       ├── hotkey.rs                      # 热键组合解析与合法性校验
│       │       ├── tracker.rs                     # 按键状态跟踪器（过滤内核连发）
│       │       ├── state.rs                       # AppState：状态广播、流式 partial_text、统计与日志环形缓冲
│       │       ├── voice_commands.rs              # 自定义称呼、口令匹配、冲突检查
│       │       ├── voice_clip.rs                  # 插入、选区、暂存与历史占位符
│       │       ├── rewind.rs                      # 录音中改词、改句与时间修正
│       │       ├── resay.rs                       # 重说证据和本地词对计数
│       │       └── voice.rs                       # VoiceCoordinator：录音、流式 ASR、去重上屏、Esc/R 控制
│       │
│       ├── ata-asr/                               # 豆包流式 ASR 客户端（零 OpenSSL）
│       │   └── src/
│       │       ├── lib.rs                         # AsrClient trait 与 doubao 注册入口
│       │       ├── doubao.rs                      # 字节跳动火山引擎豆包 SAUC v3 二进制 WebSocket 客户端
│       │       └── util.rs                        # 帧打包/解包与 gzip 辅助工具
│       │
│       ├── ata-wayland/                           # Fedora 44–45 GNOME Wayland 原生系统层
│       │   └── src/
│       │       ├── env.rs                         # Fedora 44/45 OS、GNOME Wayland 会话与扩展状态检测
│       │       ├── doctor.rs                      # 9 项 Fedora GNOME 环境自检与修复建议
│       │       ├── hotkey.rs                      # 只读非阻塞 /dev/input/event* evdev 全局热键（2ms 去重）
│       │       ├── recorder.rs                    # PipeWire (pw-record) 16kHz 录音与设备枚举
│       │       ├── clipboard.rs                   # wl-copy / wl-paste Wayland 剪贴板读写
│       │       └── autotype.rs                    # /dev/uinput Shift+Insert 自动上屏、双层防污染抑制（750ms+3s 哈希）与 Ctrl+V 粘贴辅助
│       │
│       ├── ata-app/                               # GTK4 + Libadwaita 桌面 UI 与托盘/D-Bus 桥接
│       │   └── src/
│       │       ├── window.rs                      # AdwApplication 单实例 8 页面主窗口与原生/GTK4 回退剪贴板浮窗（关闭隐藏至后台）
│       │       ├── page_voice.rs                  # 语音设置、热键捕获与实时状态页
│       │       ├── voice_home.rs                  # 当前状态、引导操作和统计
│       │       ├── companions.rs                  # 六位搭档的缩略图、选择与扩展同步
│       │       ├── appearance.rs / koe.css        # 插画、明暗主题、控件样式与高对比度
│       │       ├── page_audio.rs                  # 采集设备、增益与本机试音
│       │       ├── page_commands.rs               # 自定义口令编辑与本地试填
│       │       ├── page_accuracy.rs               # 识别与词库、重说记忆开关
│       │       ├── page_asr.rs / page_about.rs    # 语音引擎、应用信息与更新
│       │       ├── page_history.rs                # 转写历史搜索、复制、日期清理与导出页
│       │       ├── page_clipboard.rs              # 历史剪贴板管理、预览浮窗与 GNOME GlobalShortcuts v2 快捷键页
│       │       ├── page_doctor.rs                 # 环境诊断、一键启用 GNOME 扩展与日志页
│       │       ├── clipboard_bridge.rs            # KOE-CopyLite D-Bus 剪贴板桥接、原生浮窗控制与哈希抑制校验
│       │       ├── dbus_shell.rs                  # Session D-Bus (org.silverkurali.Koe.Shell) 扩展桥接（含 OpenClipboardPage）
│       │       ├── tray.rs                        # 纯 Rust ksni 托盘（扩展接入后自动隐藏）
│       │       ├── tray_icon.rs                   # 状态 ARGB32 托盘图标渲染
│       │       ├── autostart.rs                   # ~/.config/autostart/koe.desktop 开机静默自启管理
│       │       └── viewmodel.rs                   # 无头可测试视图模型与筛选/导出逻辑
│       │
│       └── ata-cli/                               # koe 主程序入口
│           └── src/
│               ├── main.rs                        # CLI 参数解析与 GTK4 主实例启动协调
│               └── supervisor.rs                  # BackendSupervisor：自检门控、动态恢复与指数退避
│
├── packaging/                                     # Fedora RPM 与 GNOME Shell 扩展打包资源
│   ├── gnome-extension/koe@silverkurali.org/      # GNOME Shell 50/51 ESM 伴生扩展
│   │   ├── metadata.json                          # 扩展元数据（shell-version: 50, 51）
│   │   ├── extension.js                           # 原生 .osd-window 磨砂语音胶囊与顶栏状态菜单
│   │   ├── clipboardBridge.js                     # org.silverkurali.Koe.ClipboardBridge 剪贴板读写、原生浮窗与粘贴路由桥接
│   │   ├── clipboardPopup.js                      # 原生 GNOME Shell St / uiGroup 剪贴板浮窗（零 Meta.Window、零 Dock 冲突）
│   │   ├── voicePreview.js / voiceClip.js         # 插入预览、候选切换、受保护的文字片段
│   │   ├── voiceSources.js / voiceFiles.js        # 选区读取、本地文件引用和会话记录
│   │   ├── voiceNotes.js / voiceNativeNote.js     # 临时纸条、焦点与原生窗口回退
│   │   ├── noteWindow.js                          # GJS / GTK4 纯文本拖放窗口
│   │   ├── voiceCompanions.js / voiceDelivery.js  # 搭档选择与递送动效
│   │   ├── companions/                            # 角色图集，koe.png 同时生成 RPM 彩色图标
│   │   └── stylesheet.css                         # 胶囊、顶栏状态点与 .koe-clip-* 浮窗样式
│   └── rpm/                                       # Fedora RPM 构建文件
│       ├── koe.spec                               # RPM spec（含 udev、modules-load 与扩展部署）
│       ├── build-rpm.sh                           # 本地/容器一键打包 RPM 脚本
│       ├── 70-koe-uinput.rules                    # /dev/uinput uaccess + input 组规则（编号 < 73）
│       ├── koe-uinput.conf                        # 开机自动加载 uinput 内核模块配置
│       ├── org.silverkurali.Koe.desktop           # GNOME 桌面应用入口
│       ├── org.silverkurali.Koe.metainfo.xml      # AppStream 元数据
│       └── org.silverkurali.Koe-symbolic.svg      # 顶栏单色符号图标
│
├── .github/workflows/
│   ├── ci.yml                                     # Fedora 44/45 容器 CI：测试、Clippy、RPM 构建与安装烟测
│   └── release.yml                                # Tag 发布：构建 Fedora 44/45 (x86_64 + aarch64) RPM 并发布
│
├── docs/
│   ├── assets/                                    # README 产品实机界面截图与 GNOME 桌面效果样图
│   └── superpowers/                               # 架构设计文档与实现计划
├── config.toml.example                            # Koe + 豆包流式 ASR 最小配置示例
├── Makefile                                       # 常用构建、测试、检查与 RPM 打包快捷命令
├── README.md / README.en.md                       # 中英文项目文档
├── CHANGELOG.md                                   # 版本变更日志
├── AGENTS.md                                      # 编码 Agent 仓库协作规范
└── LICENSE                                        # LicenseRef-Koe-NC-NA-1.0（非商业 + 排除 Anthropic 及不对称限制 AI 实验室）
```
