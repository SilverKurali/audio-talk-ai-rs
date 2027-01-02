# Voice clipboard implementation plan

> 采用 Superpowers 的分步执行与测试驱动开发。用下列复选框跟踪验收。

**目标**　一次说完含剪贴板路径的句子，在 GNOME 桌面预览并确认输出。

**架构**　Rust 拆分口令、隔离历史，Wayland 层把候选定向交给 GNOME Shell。Shell 仅在收到请求时读取剪贴板，原位预览，确认后向原窗口提交。

**技术栈**　Rust、Tokio、zbus、GNOME Shell、St、GJS、Node test。

**设计**　[体验与边界](../specs/2027-01-02-voice-clipboard-design.md)

## 全局约束

Fedora 44–45，GNOME 50/51 Wayland，Rust 2024。保持纯 rustls、GTK4、原有 ASR 协议、正常转写流程、非交互录音胶囊及同步清理。无外部服务。剪贴板文本上限 1 MiB。

## 审查重点

1. 口令内外停顿、长中文路径和多行代码。
2. 未完成的流式口令、显式转义及多口令。
3. 取消、超时、焦点变化、主备识别竞争和重复确认。
4. 空内容、图片、敏感标记和剪贴板被覆盖。
5. 真实插入内容进入历史、诊断或下一轮 ASR 的风险。

### Task 1 — 口令解析与单次交付

- [x] 在 `rust/crates/ata-core/src/voice.rs` 添加回归用例，断言含口令时不会直接输出口令，普通语句行为不变。先跑 `cargo test --manifest-path rust/Cargo.toml -p ata-core voice_clip`，确认旧实现失败。
- [x] `rust/crates/ata-core/src/voice_clip.rs` 实现 `Draft::parse(raw: &str, format: impl Fn(&str) -> String) -> Draft`，保存口述片段和口令，`history()` 生成脱敏文本。在 `lib.rs` 的 `OutputDispatcher` 增加 `submit_preview`。
- [x] 接入主备 ASR 完成路径。重跑测试验证原样输入、取消、单次交付、口令标点、纠错和上下文隔离。

### Task 2 — 本地选条和原文拼接

- [x] 在 `tests/voiceClip.test.mjs` 对纯逻辑写失败用例。检验 `compose` 输出与设计稿例句完全相等，包含前后空格的多行文本不变，错误类型禁止自动插入。
- [x] 在 `packaging/gnome-extension/koe@silverkurali.org/voiceClip.js` 实现按复制顺序挑选、预览缩略、显式换条、敏感保护和确认规则。运行 `node --test tests/voiceClip.test.mjs`。
- [x] `rust/crates/ata-wayland/src/{autotype,lib,voice_preview}.rs` 接入 CopyLite 历史并通过 `PreviewDictation(s) → b` 定向请求 Shell。`rust/crates/ata-cli/src/main.rs` 注入历史库。验证禁用历史与候选上限。

### Task 3 — 桌面交互与验收

- [x] 核对旧扩展没有预览方法。修改同目录 `clipboardBridge.js` 和 `extension.js`，新增 `voicePreview.js`。校验停录时间、焦点和内容类型。让 `Enter`、`Esc`、`Tab` 与换条可立即操作。通过 `stylesheet.css` 和自绘小猫完成动效。
- [x] 包装文件纳入 `packaging/rpm/koe.spec`、`Makefile`，同步 `README.md`、`README.en.md` 和 `CHANGELOG.md`。
- [x] 运行 `make check`、锁定依赖测试和隔离 GNOME 桌面验证，记录通过项与未实测项。不替换日常使用的进程或系统包。

## 2027-01-02 本地验证

- `make check` 和锁定依赖的工作区测试通过。Rust 共 237 项通过，1 项需外网的豆包握手测试默认跳过。预览逻辑 7 项和猫猫动作 4 项 Node 测试通过，Clippy、GNOME 扩展与打包脚本检查通过。
- 用独立的 GNOME 51 Wayland 会话、GTK4 文本框和临时 CopyLite 数据库验证。以预先给定的转写结果驱动 Rust 解析、D-Bus、Shell 预览和按键。逐字比对示例句及包含中文、@ 和多级目录的实际源码路径。
- 7 个桌面场景覆盖猫猫口令、普通口令换条、取消、空剪贴板下选历史并恢复为空、密码管理器标记下改为仅复制、新录音拒绝上一轮迟到的结果、动画开始 260 毫秒时直接确认长路径。
- 复现时先复制设计稿示例的路径，按既有录音热键说出例句，松开或再次按热键停录。从预览确认后，检查编辑器的整句、再次粘贴的原路径、转写历史的占位符。用“原样输入：猫猫，叼过来”检查普通文字输出。
- 未连接真实麦克风或云端识别服务，未实测 GNOME 50、其他应用及实际 RPM 安装。发送粘贴快捷键后无法从 Wayland 获取每个目标程序的插入回执。
