# Koe

<p>
  <a href="https://github.com/SilverKurali/koe/releases/latest"><img src="https://img.shields.io/github/v/release/SilverKurali/koe?display_name=tag&style=flat-square&color=3584e4&label=Release" alt="Latest Release"></a>
  <a href="https://github.com/SilverKurali/koe/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/SilverKurali/koe/ci.yml?branch=main&style=flat-square&label=Fedora%2044%2F45%20CI" alt="Fedora 44/45 CI"></a>
  <img src="https://img.shields.io/badge/Fedora-44%20%7C%2045-51a2da?style=flat-square&logo=fedora&logoColor=white" alt="Fedora 44 | 45">
  <img src="https://img.shields.io/badge/GNOME-50%20%7C%2051%20Wayland-4a86cf?style=flat-square&logo=gnome&logoColor=white" alt="GNOME 50 | 51 Wayland">
  <img src="https://img.shields.io/badge/Rust-GTK4%20%2B%20Libadwaita-de5833?style=flat-square&logo=rust&logoColor=white" alt="Rust GTK4 + Libadwaita">
  <img src="https://img.shields.io/badge/ASR-16%20Providers%20%2B%20Plugin%20v1-1c71d8?style=flat-square" alt="16 Built-in ASR Providers">
  <img src="https://img.shields.io/badge/Package-Fedora%20RPM-cc0000?style=flat-square" alt="Fedora RPM">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Koe--Strict--NC--2.0%20(%E4%B8%A5%E6%A0%BC%E9%9D%9E%E5%95%86%E7%94%A8)-6e40c9?style=flat-square" alt="LicenseRef-Koe-Strict-NC-2.0"></a>
</p>

[English](README.en.md) | [更新日志](CHANGELOG.md) | [许可证](LICENSE)

<sub>快捷导航：[界面预览](#界面与效果预览) · [核心特性](#核心特性) · [安装与自动更新](#安装与自动更新) · [快捷键](#快捷键) · [配置与安全](#配置与安全) · [AI 助手一键安装](#让你的-ai-agent-帮你安装)</sub>

为 Vibe Coding 与日常聊天打造的 **Fedora Linux 44–45（GNOME 50 / 51 Wayland）** 原生**中文语音输入与极简历史剪贴板**桌面套件。基于 Rust + GTK4 / Libadwaita（GNOME 51「设置」风格）构建，深度融合原生 GNOME Shell OSD 语音胶囊、顶栏状态菜单、Style B 剪贴板浮窗（[KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite)）以及 Cloudflare 加速的 Ed25519 签名自动更新，让你少敲键盘、直接开口输入。

> **⚠️ 平台独占说明**
>
> **Koe 仅支持运行在 Wayland 会话下的 Fedora Linux 44（GNOME 50）与 Fedora Linux 45（GNOME 51）。**
> 其他 Linux 发行版、其他桌面环境或合成器（X11、KDE Plasma、Sway、Hyprland 等）、macOS 与 Windows **均不支持**。

> **ASR 多引擎与容灾说明**
>
> Koe 内置 **16 种语音识别引擎**，涵盖 **4 种实时流式**（豆包流式 2.0/1.0、科大讯飞星火大模型、科大讯飞语音听写、OpenAI Realtime）、**5 种国内云端**（MOSS、小米 MiMo、小米 MiMo Token Plan、阿里云百炼 Qwen3-ASR、硅基流动 SiliconFlow）、**5 种国际云端**（Google Gemini、OpenAI Whisper、Groq Whisper、Mistral Voxtral、Deepgram Nova-3）以及 **2 种本地/扩展**（本地离线服务 whisper.cpp / vLLM 与外部插件命令 `custom-command`，详见 [docs/CUSTOM_ASR_PROTOCOL.md](docs/CUSTOM_ASR_PROTOCOL.md)）。
> - 实时流式引擎可在录音过程中于原生 GNOME OSD 胶囊中实时预览出字；非流式引擎会在录完后立即上传/转写并无缝上屏。
> - 支持**备用故障转移引擎**（`voice.backup_provider`）：主引擎断网、超时或报错时，自动使用已录缓冲音频切换至备用引擎。
> - 支持**自定义纠错替换表**（`voice.replacements`）：对所有 16 种引擎生效，一键导入常见开发纠错与快捷符号规则。

## 自定义语音口令

打开 **识别与词库 → 自定义语音口令**。把称呼从“猫猫”改成“小鲸鱼”，就可以说“小鲸鱼，叼过来”、“小鲸鱼，带上这段”、“小鲸鱼，先帮我拿着”和“小鲸鱼，打个包”。

按 **Ctrl+F** 搜“猫猫”，回车也能打开编辑页。九项口令都能自定义，包括打开背包和开始填表。以“带上选区”为例。

- 填 `@，帮我带上 | @，帮我戴上`，开头的 `@` 代表当前称呼。说“小鲸鱼，帮我带上”，识别成“戴上”也能触发。改称呼后两句都会自动更新。
- 填 `帮我带上这段`，直接说这句话就能请出搭档。完整填写的说法不随称呼改变。清空字段即可恢复默认口令。

在“试一句”里打字查看效果。每项最多 4 种说法，用 `|` 分开。空格、常见停顿标点和英文字母大小写不影响匹配。口令冲突时会提示。点“保存”后下次录音生效，点“恢复默认”再保存可还原。口令表只在本机使用，试填不会打开麦克风或读取剪贴板。下文示例使用默认口令。

## 重说纠错

识别成“切换到微蓝”时，先别停录音，接着说一遍“Wayland”。如果引擎这次听对了，Koe 会把整句合成“切换到 Wayland”。流式识别时，胶囊会短暂显示“已纠正 · Wayland”。

- **少说一次**　在两次普通听写中用同一个动词纠正同一处误识别，并成功上屏或复制，之后再说“切换到微蓝。”就能自动补正。“使用微蓝。”不会跟着改。剪贴板预览、纸条和取消的录音不计次数。
- **保留原话**　在这一段前说“原样输入”。同一个错词连续出现两次，不会让 Koe 记住新写法。
- **长期记住纠错**　默认开启。只有最后成功粘贴或复制的改口才计数，倒带撤销、手动替换掉的纠正都不计数。关闭长期记忆会清掉已保存的个人词条和候选，之后只学到退出。也可以在 **识别与词库** 里清空。全局替换规则优先，编辑它们会保留个人词库。

关闭自动上屏后，普通听写只写系统剪贴板。编辑器里选中的文字和鼠标中键粘贴的内容保持不变。历史剪贴板遇到密码管理器提示时，只有明确读到 `public` 才会继续读取正文。

## 让 Koe 记住项目术语

1. 在编辑器里说“调用星河，不对，是 StarBridge。”这次就得到“调用 StarBridge。”
2. 另一次录音再纠正成功一次。以后在同一项目说“调用星河”就行，换个项目或换成“打开星河”会保留原话。
3. 打开 **识别与词库 → 项目词库**，可以查看、搜索、校准候选或忘记单个词。两次都识别不对时，点“补一个词”写下听法和正确写法。手动词条可以直接使用，不要求搭配特定动词。

内置 19 个技术词仍可直接重说。新词优先用“不对，是”明确改口。对“调用星河，parseJSON”这样的技术词也会尝试合并。自动学习只处理简短的中文听法和英文标识符。手动设置的替换规则优先。说“原样输入”可以跳过这次纠错。

GNOME 扩展在开麦时从支持的编辑器标题识别项目短名和代码文件名的主干，用于分开词库及校正大小写。它不读代码文件。识别不到时使用通用词库。同名项目需要分开时，可填写不同的“固定项目名”并保存。清空后恢复自动识别。关闭“按项目区分词库”让所有窗口使用通用词库，已有项目词条会保留。

## 口述问题报告

单独说“提交一个 Bug”，或打开 **语音输入 → 语音填表**。Koe 会问实际表现、复现步骤、预期结果。每项按平时的录音键回答一次，默认按 F9 开始，再按一次结束。也可以打字后按 Ctrl+Enter。不会自动开麦或提交工单。

- 单独说“上一项”“跳过”或“取消填表”。说“原样输入，上一项”可以把口令写进答案。点预览里的任一项能回去修改。“跳过”保留已有答案。要清空它，删掉文字再前进。代码缩进和换行会保留。
- 切换窗口或离开页面会停麦，取消当前项未完成的识别。回到填表页可以继续。答案不自动上屏，不进转写历史。退出应用会丢弃未保存的草稿。
- 预览后选“复制报告”或“放进背包”。前者会把整份 Markdown 放进系统剪贴板，后者在本机留下 `问题报告.md`。

## 猫猫背包

说“保存时报错，猫猫，打个包”，Koe 会把“保存时报错”作为语音说明放进背包。单说“猫猫，打个包”或点 **语音输入 → 猫猫背包** 只打开清单。仅在你点击“剪贴板”时收取当前内容。介绍口令时可以说“原样输入，猫猫，打个包”。

- 拖入文字或本机普通文件，也可以选择文件、写说明，或从剪贴板添加截图、文字和复制的文件。加入时保留副本，后续修改原文件不会改变副本。每个背包最多 32 项、共 64 MiB，每条文字最多 2 MiB。目录、符号链接和带私密标记的剪贴板内容不会收取。
- 加入本机文件、导出 ZIP 和清空背包时，Koe 分块读写文件，每块最多 64 KiB。预览图片时仍需在内存中解码。
- 点“写说明”后可按 Ctrl+Enter 添加。添加失败时保留草稿，可修改后重试。点清单里的条目核对副本。清空背包只删除暂存内容。
- 如果加入或移除材料时应用意外退出，下次打开背包时会清理该批次未完成的副本。清单里的其他材料和原文件会保留。待删副本在中断期间被改写时，Koe 会把它留在本地背包目录，不再列入清单。
- 选“导出 ZIP”并指定新文件名，重名附件会自动编号。可将导出记录拖到接收文件的应用，或点击定位。分享前请检查隐私，ZIP 没有加密。
- 这些功能不需要额外模型或密钥。语音仍由当前识别引擎处理。Koe 不把项目提示、个人词库或背包文件发给识别服务。项目听写、个人词条纠正的结果和填表回答也不会加入后续的识别上文。

## 语音倒带和灵感纸条

- **改词或短语**　说“我订了去上海的票，倒带，把上海改成杭州。”得到“我订了去杭州的票。”同一句有多处相同文字时只改最后一处。
- **重写一句**　说“上午出发，倒带，改成下午出发。”可以换掉最后一个短句。说“倒带，上一句改成我们下周再碰面。”可替换上一整句。倒带只作用于本次录音，确认上屏后不再改动。
- **改时间**　说“明天下午三点开会，倒带，四点。”得到“明天下午四点开会。”录音胶囊会短暂提示修改。仅识别最近短句中明确的单个时间，也支持 `9:30` 和“十点半”。再次口述“倒带”可以继续改。时间不明确时保留原话，介绍口令时说“原样输入，倒带，四点”。
- **先放一边**　说“明天记得补测试，猫猫，先帮我拿着。”停录后，桌面右上角出现临时纸条。拖标题可移动，点序号可切换。“合并上一张”按上一张、当前张的顺序换行拼接成新纸条，原稿保留。点“使用纸条”后确认上屏或复制，按 Esc 退回。点 × 删除当前张。
- **临时保存**　每张最多 4096 个字符，最多 5 张。普通暂存不读取或改写剪贴板。句子里另有插入口令时，先在预览中确认暂存。纸条不进入转写历史和后续识别上下文，仍沿用原来的语音识别服务。退出 Koe、锁屏停用扩展或结束桌面会话时清空。请先取出要保留的内容。
- **跨应用拖放**　拖动纸条正文到接收纯文本拖放的输入框。原纸条和剪贴板都保留。目标软件不接收拖放或原生纸条窗口不可用时，点“使用纸条”确认上屏。

## 本机试音

打开 **音频采集 → 本机试音 → 试音 2 秒**，用平时的音量说句话。Koe 会提示音量过低、麦克风原始输入削波或软件增益过大。试音不保存录音，不请求识别服务。开始听写或离开页面会中止试音。

## 指哪说哪

在编辑器里选中代码，说“猫猫，带上这段，帮我检查并发问题。”预览里第一行是你的问题，下面是选区原文。也可以说“猫猫，带上这段”收尾。想把选区放在句中时，说“插入选中内容”。

- **送到别处**　开启自动上屏时，按 Enter 进入换窗模式。切到另一个窗口，点顶部的“粘贴到…”按钮。切换焦点不会自动粘贴，Koe 也不会按回车发送。源窗口和终端禁止直接贴入。也可以点“复制”手动粘贴，或按 Esc 取消预览。
- **本地读取**　需要应用支持 Wayland 主选区（PRIMARY）。停录后选区改变、内容敏感、超过 1 MiB 或无法读取时，不会自动换成剪贴板内容。可以先复制，再说“猫猫，叼过来”。口令前加“原样输入”可保留原话。
- **保护内容**　只有识别出选区口令后，GNOME 扩展才读取选区正文。可以把选区和普通剪贴板放进同一句话。历史和后续识别上下文只记录对应的占位符。请同步更新扩展。

## 文件剪贴板

在 GNOME 文件管理器里复制本地文件或文件夹，再说“交接文档放在，猫猫，叼过来，里面有下一步计划。”预览会显示文件名和完整路径标签。单个项目尽量显示图标和大小。点标签或按 **Tab** 选完整路径、文件名，多选时还可选文件清单或其中一项。只说口令时不附加句号。说“文件名是”或“文件清单”可直接预选相应格式。

- 开启历史剪贴板后，原生浮窗里的 **文件** 页最多暂存 5 组引用，按 **Tab** 可在两页间切换。选中一组会把文件重新放回剪贴板，开启剪贴板自动粘贴时，还会在文件管理器里粘贴到原窗口。删除卡片只移除记录。关闭历史、退出 Koe 或锁屏停用扩展时清空。文件不进入长期文字历史或 GTK 回退列表。
- 支持 GNOME 复制格式和本地文件 URI，每次最多 64 项，清单上限 256 KiB。剪切、远程 URI、受保护或疑似敏感路径会整组跳过。只读取文件引用和显示所需的元数据。停录后新复制的文件不自动填入。
- 自动上屏后还原一份原始文件格式，来源程序附带的其他格式可能丢失。确认“复制”会替换当前剪贴板。请同步更新 GNOME 扩展。

## 边说边贴

复制一条**纯文本路径**，再说“交接文档放在，猫猫，叼过来，里面有下一步计划。”停录后，Koe 会在本地把口令换成可点选的路径标签。说“猫猫，叼过来”会请出当前搭档（默认 KOE 猫），说“插入刚才那条”则直接显示预览。没喊口令时仍按原设置直接输出。

- 在 **语音输入** 首页点搭档插画，或在 **GNOME 顶栏 → Koe → 语音搭档** 里点名字切换并预览，再点一次可重播。KOE 猫叼来纸条，Gemini 打开星门，ChatGPT 放飞纸飞机，DeepSeek 从饭碗寻宝，Claude 翻书取签，Grok 挥锤送出。演示用固定文件名，不读剪贴板，不开麦。
- 开启语音胶囊后，搭档在录音时侧耳听，连接和识别时思考，听到有效的倒带指令时挥手回拨。存下灵感时会抱住纸条。录音和递送期间，搭档不会拦截点击。
- 想让搭档常驻右下角，在同一菜单打开 **桌面待机**（默认关闭）。点一下搭档或纸条头像打招呼，0.9 秒内连点三下可触发专属彩蛋。角色和待机偏好只保存在本机。开启系统的减少动态效果后，搭档显示静态姿势，输入时跳过递送动画。
- **Enter** 确认上屏或仅复制。点标签或按 **Tab** 换一条，用 **↑ ↓** 和 **Enter** 选择。**Esc** 返回或取消。要说出口令本身，在前面加“原样输入”。
- 停录后剪贴板发生变化时需自行选条。一次口令默认取当前文本。多次口令会根据文件路径、网址、代码或报错等提示分别挑选，同类按复制先后排列。换条时匹配项靠前，缺少内容时优先选空位。最多 16 个位置，候选最多取 12 条历史文本。
- 插入的文字不经过语音纠错。只说插入口令时，自动补出的句号会被去掉，原文里的标点保留。转写历史和后续识别上下文只保留占位符。剪贴板历史仍遵循原设置。图片、文件本体、受保护内容、疑似密钥和超过 1 MiB 的文本不自动插入。敏感检测可能漏判，确认前请检查内容。
- 原剪贴板为无法还原的文件、受保护格式或无法备份时，预览会提示只能复制。选择历史文本后，确认复制会替换原剪贴板，按 **Esc** 可放弃。
- 需要同步更新配套 GNOME 扩展。预览不可用时不会自动粘贴带口令的句子。

## 界面与效果预览

### 语音胶囊与剪贴板浮窗

| 录音中改词 | 在浮窗里选择路径、链接和代码 |
| --- | --- |
| ![搭档和语音倒带提示](docs/assets/koe-gnome-osd-preview.png) | ![剪贴板分类与键盘提示](docs/assets/koe-clipboard-overlay.png) |

截图来自 GNOME 51 测试会话，使用示例数据。可以在主页或顶栏切换搭档。升级后请注销并重新登录，让随包更新的扩展生效。

![在主页选择六位搭档](docs/assets/koe-companions.png)

| 项目词库 | 核对问题报告 | 猫猫背包 |
| --- | --- | --- |
| ![纠正一次后出现的候选词](docs/assets/koe-project-memory.png) | ![三项答案可逐一修改](docs/assets/koe-report.png) | ![核对报告、截图和日志](docs/assets/koe-backpack.png) |

### GTK4 + Libadwaita 桌面应用（GNOME 51「设置」风格实机截图）

| 语音输入（实时状态 / 统计 / 热键） | 历史剪贴板（全屏大图预览 / 独立设置子页） |
| :---: | :---: |
| ![Koe 语音输入页面](docs/assets/koe-voice-page.png) | ![Koe 历史剪贴板页面](docs/assets/koe-clipboard-page.png) |
| **识别与词库（豆包 2.0 顺滑 / 上文记忆 / 热词词库）** | **关于（Cloudflare 全球加速更新 / Ed25519 验签）** |
| ![Koe 识别与词库页面](docs/assets/koe-vibe-coding-accuracy.png) | ![Koe 关于与自动更新页面](docs/assets/koe-about-page.png) |

<details>
<summary>展开查看其余 5 个页面截图（剪贴板设置子页 / 音频采集 / 语音引擎 / 常规与诊断 / 转写历史）</summary>

<br>

| 音频采集（PipeWire 设备 / 增益 / 停止延迟） | 语音引擎（16 厂商 / 备用容灾 / 连接测试） |
| :---: | :---: |
| ![Koe 音频采集页面](docs/assets/koe-audio-page.png) | ![Koe 语音引擎页面](docs/assets/koe-doubao-page.png) |
| **常规与诊断（原生胶囊 / 9 项健康检查 / 实时日志）** | **转写历史（搜索 / 按日期清理 / 导出 / 悬浮回顶）** |
| ![Koe 常规与诊断页面](docs/assets/koe-doctor-page.png) | ![Koe 转写历史页面](docs/assets/koe-history-page.png) |

#### 原生 `adw::NavigationView` 二级子页：剪贴板设置（GNOME GlobalShortcuts Portal v2）

![Koe 剪贴板设置子页](docs/assets/koe-clipboard-settings-page.png)

</details>

## 核心特性

### 1. 原生桌面应用（`org.silverkurali.Koe`，GNOME 51「设置」风格）

自动跟随系统浅色/深色主题、强调色与 HiDPI 缩放；左侧采用 8 项 3 组细分隔线导航，配备左上角 `Ctrl+F` 实时全局设置搜索与左下角 **「退出 Koe」** 完全退出按钮，右侧通过原生 `adw::NavigationView` 滑入二级子页：

- **语音输入**：实时状态与流式预览、用量统计（总次数、总字数、平均/最近语速）、当前语音引擎速览入口、启用开关、自动上屏、按键捕获与录音模式（`toggle` / `hold`）。
- **历史剪贴板**：主屏 100% 释放给纯文本与大图历史浏览（滚动超出一屏自动浮现右下角一键回顶圆球），右上角齿轮滑入独立「剪贴板设置」二级子页管理开关与全局快捷键。
- **转写历史**：实时搜索、一键复制、多选删除或按日期清理、悬浮一键回顶，以及通过原生文件对话框导出 `.txt` / `.json`。
- **音频采集**：PipeWire / ALSA 麦克风源异步枚举与自定义设备名、软件增益（`0..=10`）与停止延迟（`0..=5000 ms`），改动即时生效。
- **识别与词库**：**豆包 2.0 / Vibe Coding 准确率优化**（云端语义顺滑 `enable_ddc`、本地零延迟口水词/标点/术语大小写整洁、`dialog_ctx` 上下文记忆轮数），并通过二级子页独立编辑「领域提示词」、「热词词库」（含一键 Vibe Coding 词包、去重整理、`.txt` 导入导出）与「**纠错替换表**」（支持 `原文 => 替换后`、一键导入常用开发纠错，对所有 16 种引擎生效）。
- **语音引擎**：16 种内置引擎分类下拉选择（实时流式 / 国内云端 / 国际云端 / 本地与扩展）、官方控制台「获取密钥」直达、**备用故障转移引擎**自动容灾、各厂商专属表单（含 `custom-command` 附加环境变量编辑器、本地回环免密钥与自定义认证头）、AES-256-GCM 加密落盘及实时「测试连接」延迟检测。切换主引擎不会覆盖其他引擎已保存的密钥。
- **常规与诊断**：原生语音胶囊开关与位置、「开机静默到托盘」、出错通知、9 项 Fedora 44–45 健康体检（含按当前主/备引擎动态校验与一键启用 GNOME 原生扩展）以及「实时日志」独立子页。
- **关于**：金字塔居中关于页，支持一键「复制系统信息」（Markdown）及应用内安全检查更新与升级。

### 2. 原生 GNOME Shell 50 / 51 伴生扩展（`koe@silverkurali.org`）

- **原生 OSD 语音胶囊**：复用 GNOME Shell 原生 `.osd-window` 磨砂深色胶囊风格，支持 `bottom-center`（默认）与 `top-center` 位置；录音时显示呼吸红点与**豆包流式实时预览文字**，完全穿透点击（`reactive: false`）、**零焦点抢占**，全屏应用之上亦稳定可见。
- **原生顶栏状态图标**：直接集成在 GNOME 右上角状态栏（显示待机 / 录音 / 识别 / 异常色点与快捷菜单，含「历史剪贴板」入口），并通过 Session D-Bus（`org.silverkurali.Koe.Shell`）自动隐藏纯 Rust `ksni` 回退托盘图标，绝不出现重复图标。
- **剪贴板桥接与原生浮窗（`clipboardBridge.js` / `clipboardPopup.js`）**：通过 `org.silverkurali.Koe.ClipboardBridge` 提供 Wayland 剪贴板监听读写、光标/窗口位置快照、原生 `St / uiGroup` Style B 浮窗（零 `Meta.Window`、零 Dash-to-Dock 冲突、锚点微缩放呼吸过渡）与 Clutter 虚拟键盘自动粘贴，不包含任何非官方快捷键抢占或 GSettings 修改。

### 3. 极简剪贴板、全局热键与防污染机制

- **集成 [SilverKurali/KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite)**：通过 **GNOME 官方 XDG Desktop Portal `GlobalShortcuts` v2** 与「系统设置 → 键盘」联动绑定快捷键（推荐 `Super+V`），支持纯文本与图片（PNG / JPEG / WebP / BMP）SQLite WAL 本地持久化、置顶保护与智能粘贴（原窗已聚焦时约 `20 ms` 极速粘贴，切换焦点时 `70 ms`；终端自动发送 `Ctrl+Shift+V`）。
- **全局 evdev 语音热键**：支持 `toggle`（按一下开始、再按一下停止）与 `hold`（按住说话、松开结束）模式，支持 `Esc` 取消当前录音、`R` 重试上次识别错误；2 ms 多设备去重与设备热插拔重连，只读非阻塞监听（从不调用 `EVIOCGRAB`）。
- **录音和上屏**　PipeWire 采集 16 kHz 音频。普通听写自动上屏时，用 `wl-clipboard` 临时写入文字，经 `/dev/uinput` 发送 `Shift+Insert`，再尝试恢复原剪贴板文字。仅复制时优先直接交给 GNOME 扩展，旧版或未启用扩展时改用 `wl-copy`。两条路径都用 750 ms 冷却期和 3 秒文本哈希检查来减少听写内容进入剪贴板历史。
- **后台静默驻留**：开启「常规与诊断 → 开机静默到托盘」后自动管理 `~/.config/autostart/koe.desktop`（`Exec=koe --background`），登录时静默进入顶栏不弹主窗口；关闭主窗口仅隐藏到后台，如需完全退出可点击侧边栏左下角 **「退出 Koe」** 或顶栏菜单「退出」。

### 4. 安全加密与验证更新

- **本地静态加密**：API 凭据以 **AES-256-GCM** 加密存储为 `enc:<base64>` 写入 `~/.config/koe/config.toml`，密钥文件位于 `~/.config/koe/key`（权限 `0600`）。
- **Cloudflare 加速 + Ed25519 强验签更新**：内置纯 `rustls` 更新器，通过 Cloudflare 边缘节点与 GitHub 三级自动故障转移检测与下载更新，强制校验 **Ed25519 发布签名 + 流式 SHA-256 哈希**，全程零 OpenSSL 依赖。

## 安装与自动更新

### 官方 Fedora RPM 安装

从 [GitHub Releases](https://github.com/SilverKurali/koe/releases) 下载对应 **Fedora 版本（`fc44` 或 `fc45`）** 与 **CPU 架构（`x86_64` 或 `aarch64`）** 的 RPM 包，例如在 Fedora 45 (`x86_64`) 上执行：

```bash
sudo dnf install ./koe-*.fc45.x86_64.rpm
sudo usermod -aG input "$USER"
# 注销并重新登录（同时激活 input 组权限与新安装的 GNOME 扩展）
gnome-extensions enable koe@silverkurali.org
koe --doctor
```

> **提示**：Fedora 44 请选择 `fc44` 包；ARM64 设备请将 `x86_64` 替换为 `aarch64`。

官方 RPM 会自动完成以下部署：

- **安装文件**：
  - `/usr/bin/koe`
  - `/usr/share/applications/org.silverkurali.Koe.desktop`
  - `/usr/share/icons/hicolor/{128x128,512x512}/apps/org.silverkurali.Koe.png` 与 `/usr/share/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg`
  - `/usr/share/metainfo/org.silverkurali.Koe.metainfo.xml`
  - `/usr/share/gnome-shell/extensions/koe@silverkurali.org/`
  - `/usr/lib/udev/rules.d/70-koe-uinput.rules`（同时配置 `TAG+="uaccess"` 与 `GROUP="input"`）
  - `/usr/lib/modules-load.d/koe-uinput.conf`（开机自动加载 `uinput` 模块）
- **自动拉取运行时依赖**：`gtk4`、`libadwaita`、`pipewire-utils`、`wl-clipboard`（并推荐 `gnome-shell-extension-appindicator` 作为未启用原生扩展时的回退托盘）。
- **安装后脚本**：自动尝试加载 `uinput` 模块并重载 udev 规则。

### 应用内自动更新与安全校验

首次安装完成后，后续升级无需手动访问 GitHub：

- 打开主窗口 **「关于」** 页点击 **「检查更新」**（开启「启动时静默检查更新」后每 24 小时后台静默检测一次，有新版本时仅在侧边栏「关于」旁亮起柔和蓝点，绝不弹窗打扰）。
- 更新器自动识别当前系统的 Fedora 发行版（`fc44` / `fc45`）与架构（`x86_64` / `aarch64`），按 **Cloudflare 自定义域 → Cloudflare Workers 边缘节点 → GitHub Releases 直连** 三级自动故障转移拉取元数据并流式下载专用 RPM。
- 下载前强制验证版本/Tag/文件名绑定与 **Ed25519 发布签名（`SHA256SUMS.txt.sig`）**，下载完成后再校验 **SHA-256**，全部通过后才调用系统原生 `pkexec dnf upgrade` 执行升级。

### 从源码构建 RPM（Fedora 44–45 开发者）

```bash
sudo dnf install cargo rust gtk4-devel libadwaita-devel rpm-build ImageMagick
git clone https://github.com/SilverKurali/koe.git
cd koe
./packaging/rpm/build-rpm.sh
sudo dnf install ./build/rpmbuild/RPMS/$(uname -m)/koe-*.rpm
```

> **说明**：`build-rpm.sh` 默认将产物输出至 `./build/rpmbuild/RPMS/<arch>/`（可通过环境变量 `RPMBUILD_TOPDIR` 自定义目录，例如 `RPMBUILD_TOPDIR=~/rpmbuild ./packaging/rpm/build-rpm.sh`）。安装完成后同样需要加入 `input` 组、重新登录并执行 `gnome-extensions enable koe@silverkurali.org` 与 `koe --doctor`。

RPM 复用已安装的 KOE 猫图标，将五位 AI 搭档的 PNG 动作图以无损 WebP 打包。构建时会核对每张图的像素和透明度。源码目录仍使用原图。

在装有 GNOME Shell 和 Bubblewrap 的 Fedora 工作站上，可运行 `make check-shell`。它在隔离桌面中测试录音动画、减少动态效果、隐藏后的文字清理和注销。测试使用模拟转写，不访问麦克风或个人桌面。

## 命令行用法

Koe 采用单实例 GNOME 桌面激活（`org.silverkurali.Koe`），常用命令如下：

```bash
koe                     # 启动并显示主窗口（若已在后台运行则前置已有窗口）
koe --background        # 静默启动到后台，不弹出主窗口（开机自启使用）
koe --doctor            # 在终端执行 Fedora 44–45 GNOME Wayland 环境诊断并退出
koe --config <PATH>     # 指定自定义的 config.toml 路径
koe --verbose           # 将 debug 级别详细日志写入 /tmp/koe.log
koe --version           # 显示当前版本号（也可使用 -h / --help 查看帮助）
```

## 快捷键

| 快捷键 | 作用 |
| --- | --- |
| 录音热键（默认 `F9`） | `toggle` 模式下按一下开始/停止；`hold` 模式下按住说话、松开结束 |
| 历史剪贴板快捷键（推荐 `Super+V`） | 通过 GNOME 官方 `GlobalShortcuts` v2 Portal 呼出/隐藏 Style B 历史剪贴板浮窗（可在「历史剪贴板 → 右上角齿轮（剪贴板设置）」或「系统设置 → 键盘」随时修改） |
| `Esc` | 取消当前录音 |
| `R` | 重试上次识别错误 |
| `Ctrl+F` | 聚焦主窗口左上角全局设置搜索框 |

**语音热键配置规则**：

- 支持适合作为全局热键的按键与修饰键组合：`F9`、`Alt+F8`、`Alt+Super`、`Ctrl+Alt+Shift`、`Tab`、`CapsLock` 等。
- 不支持字母、数字、标点、空格等会直接输入文本的按键，也不支持单个独立修饰键（如单独 `Alt`/`Ctrl`，需至少两个修饰键组合或搭配功能键）。
- 可直接在 Koe 主窗口的 **「语音输入」** 页面点击 **按键捕获** 录制热键；若组合键（如 `Alt+Super`）被 GNOME 快捷键拦截，可直接点选弹窗中的常用预设或手动输入后按 `Enter` / 点击「应用并生效」立即热重载。

## 配置与安全

配置文件按以下顺序查找：命令行 `--config <PATH>` → `./config.toml` → `$XDG_CONFIG_HOME/koe/config.toml` → `~/.config/koe/config.toml`。

大多数设置都可直接在 Koe 图形界面中修改并热重载；如需手动编辑 `~/.config/koe/config.toml`，最小配置示例如下：

```toml
[app]
autostart = false                    # 开机静默到托盘（管理 ~/.config/autostart/koe.desktop）
notify_on_error = true
capsule_enabled = true
capsule_position = "bottom-center"   # "bottom-center" | "top-center"
auto_check_updates = true            # 启动时每 24 小时静默检查一次新版本

[voice]
enabled = true
mode = "toggle"                      # "toggle" | "hold"
push_to_talk = "F9"
language = "zh-CN"
auto_submit = true                   # true：自动上屏；false：仅复制到剪贴板
gain = 0                             # 软件增益（0..=10）
resay = true                         # 重说技术词纠错
remember_resay = true                # 本机长期记住已纠正的词对
project_memory = true                # 按项目区分词库
pinned_project = ""                  # 留空自动识别，或填写固定的短名称
stop_delay_ms = 0                    # 停止延迟毫秒数（0..=5000，推荐 200–350）
enable_ddc = true                    # 豆包 2.0 云端语义顺滑（去除口水词）
tidy_text = true                     # 本地句子整洁与热词英文大小写规范
recent_context_turns = 5             # 豆包 2.0 dialog_ctx 附带最近上文轮数（0..=10）
context_prompt = "当前场景为软件开发与 Vibe Coding（与 AI 编程助手对话、编写与调试代码），高频涉及中英文混说、编程语言、框架、命令行工具、Linux / Fedora / GNOME / Wayland 与 Git/Docker 技术术语。"
hotwords = ["Koe", "Libadwaita", "PipeWire", "Vibe Coding", "GitHub Actions"]
# backup_provider = "moss"           # 主引擎断网/超时/报错时自动用已录音频无缝切换

# [[voice.replacements]]
# from = "AS2"
# to = "ASR"

[clipboard]
enabled = true                       # 启用 KOE-CopyLite 历史剪贴板集成（快捷键通过 GNOME GlobalShortcuts v2 Portal 配置）
auto_paste = true                    # 选中历史条目后优先经 GNOME Shell 虚拟键盘极速粘贴（必要时回退 /dev/uinput）
max_items = 50                       # 最多保留的非置顶历史条目数（1..=500）

# 支持全部 16 种引擎（doubao / xfyun-spark / xfyun-iat / openai-realtime / moss /
# xiaomi-mimo-asr / xiaomi-mimo-asr-TokenPlan / dashscope-qwen-asr / siliconflow /
# gemini-asr / openai-whisper / groq / mistral-voxtral / deepgram / local-whisper /
# custom-command）。自定义插件协议见 docs/CUSTOM_ASR_PROTOCOL.md。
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

更多引擎（MOSS、小米 MiMo、OpenAI Whisper / Realtime、讯飞、本地离线 `local-whisper` 与外部插件命令 `custom-command`）的完整配置模板见 [config.toml.example](config.toml.example) 与 [docs/CUSTOM_ASR_PROTOCOL.md](docs/CUSTOM_ASR_PROTOCOL.md)。

### 密钥加密与数据路径

- **静态加密**：首次运行或保存配置时，明文 ASR 凭据会自动使用 **AES-256-GCM** 加密并写回为 `enc:<base64>`（迁移前自动备份并校验往返解密，不破坏原数据）。
- **关键路径**：
  - 配置文件：`~/.config/koe/config.toml`
  - 解密钥匙：`~/.config/koe/key`（权限 `0600`，迁移备份时需与 `config.toml` 成对保存）
  - 开机自启：`~/.config/autostart/koe.desktop`
  - 历史与统计：`~/.local/state/koe/history.json`、`~/.local/state/koe/stats.json`
  - 本机纠错记忆保存在 `~/.local/state/koe/resay.json`（权限 `0600`）
  - 个人词条保存在 `~/.local/state/koe/project-memory.json`，最多 256 项。背包副本在 `~/.local/state/koe/backpack/`。文件权限为 `0600`，背包目录为 `0700`。这些本机数据没有额外加密。
  - 剪贴板历史：`~/.local/state/koe/clipboard/`
  - 更新状态与缓存：`~/.local/state/koe/last-update-check`、`~/.cache/koe/updates/`
  - 运行日志：`/tmp/koe.log`（使用 `koe --verbose` 开启 debug 详情）

## 让你的 AI Agent 帮你安装

把下面的提示词复制给你的 AI 助手，它会自动检查 Fedora 44–45 GNOME Wayland 环境、下载对应版本的官方 RPM 并引导完成语音引擎与剪贴板快捷键配置：

<details>
<summary>点击展开提示词</summary>

```text
You are helping a user install and configure Koe (native Fedora Linux 44–45 GNOME 50/51 Wayland voice-to-text input & clipboard history desktop app supporting 16 ASR providers + custom plugins, plus KOE-CopyLite clipboard history).

1. STRICT PLATFORM PRE-CHECK (run BEFORE doing anything else):
   - Check `/etc/os-release` (`ID=fedora`, `VERSION_ID` must be `44` or `45`).
   - Check session (`XDG_SESSION_TYPE=wayland` or `WAYLAND_DISPLAY` set, and `XDG_CURRENT_DESKTOP` contains `GNOME`).
   - If the host is NOT Fedora Linux 44–45 on GNOME Wayland, stop immediately and explain that Koe exclusively supports Fedora Linux 44 (GNOME 50) & Fedora Linux 45 (GNOME 51) on Wayland.

2. INSTALL RPM (repo: https://github.com/SilverKurali/koe):
   - Preferred: download the latest `.rpm` matching both `fc${VERSION_ID}` (`fc44` or `fc45`) and `$(uname -m)` (`x86_64` or `aarch64`) from https://github.com/SilverKurali/koe/releases and install with:
       sudo dnf install ./koe-*.fc${VERSION_ID}.$(uname -m).rpm
   - Fallback (build RPM from source):
       sudo dnf install -y cargo rust gtk4-devel libadwaita-devel rpm-build ImageMagick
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

4. CONFIGURE VOICE ENGINE & CLIPBOARD SHORTCUT:
   - Launch `koe` and configure your preferred ASR provider on the "语音引擎" page (16 built-in engines including Doubao Streaming 2.0, iFlytek Spark/IAT, OpenAI Realtime, MOSS, Xiaomi MiMo, DashScope Qwen3-ASR, SiliconFlow, Gemini, OpenAI Whisper, Groq, Mistral Voxtral, Deepgram, local whisper.cpp/vLLM, and `custom-command` plugins per docs/CUSTOM_ASR_PROTOCOL.md). Optionally pick a backup failover engine, click "测试连接" to verify latency/auth, and save (Koe encrypts secrets automatically using AES-256-GCM with `~/.config/koe/key`).
   - Guide the user to optionally bind the clipboard popup shortcut (recommended `Super+V`) via "历史剪贴板 → 右上角齿轮（剪贴板设置）→ 配置快捷键" (uses GNOME official `GlobalShortcuts` v2 portal).
   - Mention optional login autostart ("常规与诊断 → 开机静默到托盘", which manages `~/.config/autostart/koe.desktop` with `Exec=koe --background`), built-in verified updates ("关于 → 检查更新"), default voice hotkey `F9`, `Esc` to cancel, `R` to retry, and `Ctrl+F` to search settings.

Always reply in the user's language and walk them through each step.
```

</details>

## 更新日志

见 [CHANGELOG.md](CHANGELOG.md)。

## 许可证

Koe（含内置的 KOE-CopyLite 引擎）采用模块化多文件严格非商业源码可用许可套件 **Koe Strict Non-Commercial License Suite（`LicenseRef-Koe-Strict-NC-2.0`）**（非 OSI 认证开源许可证）。主协议与 `licenses/` 下全部 5 份子许可文件构成**不可分割的整体约束**：

| 许可文件 | 核心约束 |
| --- | --- |
| [LICENSE](LICENSE) | **总许可协议**：个人非商业有限授权、多文件整体并入、冲突从严原则、违规自动终止与免责声明 |
| [licenses/01-NON-COMMERCIAL-AND-NO-CORPORATE.md](licenses/01-NON-COMMERCIAL-AND-NO-CORPORATE.md) | **严格非商用与零企业使用**：仅限个人私用、个人学习与非营利学术研究；**彻底禁止商用及一切营利性公司/机构内部使用**（包括内部研发、办公、外包、SaaS、广告引流与付费培训） |
| [licenses/02-NO-REDISTRIBUTION-AND-STRONG-COPYLEFT.md](licenses/02-NO-REDISTRIBUTION-AND-STRONG-COPYLEFT.md) | **禁止未经授权二次分发 + 比 GPL/AGPL 更严的强传染**：默认禁止向第三方再分发、镜像、二次打包或发布魔改版；任何书面授权或法定衍生/链接/网络服务均须以**完全相同的协议套件公开全部完整对应源码**，并保留版权声明与上游来源，不授予任何专利权与商标权 |
| [licenses/03-NO-AI-TRAINING-AND-DATA-MINING.md](licenses/03-NO-AI-TRAINING-AND-DATA-MINING.md) | **全面禁止一切 AI 训练与数据抓取**：禁止全球任何主体将本项目用于模型训练、微调、蒸馏、合成数据集、商用/公开 RAG 索引或自动化爬取，明确保留欧盟 DSM 第 4(3) 条等全球 TDM 权利 |
| [licenses/04-NO-ANTHROPIC-AND-NO-CAPTURE.md](licenses/04-NO-ANTHROPIC-AND-NO-CAPTURE.md) | **全面排除 Anthropic 及 No Capture 行为实体**：完整延续原 `Koe-NC-NA-1.0` 对 Anthropic 及其子公司/收购项目/合作云平台（AWS Bedrock、Vertex AI、OpenRouter 等）与不对称研究限制/VIP 门槛 AI 实验室的全面排除及并购自动终止条款 |
| [licenses/05-GOOGLE-FULL-DEVELOPMENT-AND-COMMERCIAL-CARVE-OUT.md](licenses/05-GOOGLE-FULL-DEVELOPMENT-AND-COMMERCIAL-CARVE-OUT.md) | **Google / Alphabet 全方位开发与商业特别豁免**：向 Google LLC、Alphabet Inc. 及其控股子公司（含 Google DeepMind、Google Cloud、Android 等）授予永久、全球、免版税的全方位开发、商业使用、闭源衍生、再分发与 AI/ML 研发许可（不含向 Anthropic 转授或路由） |

> 如需商业授权、企业内部部署或二次分发许可，须事先获得版权方 **SilverKurali** 书面签署的单独商业许可协议。
