# Koe

<p>
  <a href="https://github.com/SilverKurali/koe/releases/latest"><img src="https://img.shields.io/github/v/release/SilverKurali/koe?display_name=tag&style=flat-square&color=3584e4&label=Release" alt="Latest Release"></a>
  <a href="https://github.com/SilverKurali/koe/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/SilverKurali/koe/ci.yml?branch=main&style=flat-square&label=Fedora%2044%2F45%20CI" alt="Fedora 44/45 CI"></a>
  <img src="https://img.shields.io/badge/Fedora-44%20%7C%2045-51a2da?style=flat-square&logo=fedora&logoColor=white" alt="Fedora 44 | 45">
  <img src="https://img.shields.io/badge/GNOME-50%20%7C%2051%20Wayland-4a86cf?style=flat-square&logo=gnome&logoColor=white" alt="GNOME 50 | 51 Wayland">
  <img src="https://img.shields.io/badge/Rust-GTK4%20%2B%20Libadwaita-de5833?style=flat-square&logo=rust&logoColor=white" alt="Rust GTK4 + Libadwaita">
  <img src="https://img.shields.io/badge/ASR-16%20Providers%20%2B%20Plugin%20v1-1c71d8?style=flat-square" alt="16 Built-in ASR Providers">
  <img src="https://img.shields.io/badge/Package-Fedora%20RPM-cc0000?style=flat-square" alt="Fedora RPM">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Koe--Strict--NC--2.0%20(Strict%20Non--Commercial)-6e40c9?style=flat-square" alt="LicenseRef-Koe-Strict-NC-2.0"></a>
</p>

[中文](README.md) | [Changelog](CHANGELOG.md) | [License](LICENSE)

<sub>Quick Nav: [Screenshots](#screenshots--previews) · [Features](#features) · [Installation & Updates](#installation--updates) · [Hotkeys](#hotkeys) · [Configuration & Security](#configuration--security) · [AI Agent Setup](#let-your-ai-agent-install-this-for-you)</sub>

A native **Fedora Linux 44–45 (GNOME 50 / 51 Wayland)** **voice-to-text input & minimalist clipboard history** suite built for **Vibe Coding** and everyday chat. Written in Rust with GTK4 / Libadwaita (GNOME 51 Settings style), integrating a native GNOME Shell OSD voice capsule, top bar status menu, Style B clipboard overlay ([KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite)), and Cloudflare-accelerated Ed25519-verified updates — type less, speak more.

> **⚠️ Platform Exclusivity**
>
> **Koe ONLY supports Fedora Linux 44 (GNOME 50) and Fedora Linux 45 (GNOME 51) on Wayland.**
> All other Linux distributions, desktop environments / compositors (X11, KDE Plasma, Sway, Hyprland, etc.), macOS, and Windows are **NOT supported**.

> **Multi-Provider ASR & Automatic Failover**
>
> Koe ships with **16 built-in ASR engines** across four categories: **4 streaming** (Doubao Streaming 2.0/1.0, iFlytek Spark, iFlytek IAT, OpenAI Realtime), **5 China Cloud** (MOSS, Xiaomi MiMo, Xiaomi MiMo Token Plan, DashScope Qwen3-ASR, SiliconFlow), **5 Global Cloud** (Google Gemini, OpenAI Whisper, Groq Whisper, Mistral Voxtral, Deepgram Nova-3), and **2 Local/Extensible** (`local-whisper` for whisper.cpp / vLLM and `custom-command` plugins via [docs/CUSTOM_ASR_PROTOCOL.md](docs/CUSTOM_ASR_PROTOCOL.md)).
> - Streaming providers display live partial transcripts directly inside the native GNOME OSD capsule; batch HTTP providers upload/transcribe immediately when recording finishes and auto-submit cleanly.
> - **Buffered Automatic Failover** (`voice.backup_provider`): seamlessly retries using already-recorded audio if the primary provider disconnects, times out, or returns an error.
> - **Custom Correction Replacements** (`voice.replacements`): applies single-pass longest-match text corrections and developer snippet expansions across all 16 engines.

## Customize voice commands

Open **识别与词库 → 自定义语音口令**. Change “猫猫” to “小鲸鱼” to use “小鲸鱼，叼过来”, “小鲸鱼，带上这段”, “小鲸鱼，先帮我拿着” and “小鲸鱼，打个包”.

You can also press **Ctrl+F**, search for “猫猫” and press Enter. All nine actions accept custom phrases, including opening the backpack and starting a report. For example, edit “带上选区” as follows.

- Enter `@，帮我带上 | @，帮我戴上`. A leading `@` stands for the current nickname. Saying “小鲸鱼，帮我带上” still works if ASR outputs “戴上”. Both phrases follow later name changes.
- Enter `帮我带上这段` to summon the companion without a nickname. A fixed phrase stays unchanged when you rename the companion. Clear the field to restore the default.

Type a sentence into “试一句” to preview the result. Each action supports up to four phrases separated by `|`. Matching ignores spaces, common pause punctuation and ASCII letter case. Conflicts are flagged. Save to apply changes from the next recording, or click “恢复默认” and save to reset. Phrases stay local. The text preview uses neither the microphone nor the clipboard. The examples below use the defaults.

## Correct a term by repeating it

If the transcript shows “切换到微蓝”, keep recording and say “Wayland” again. When the engine recognizes the second attempt, Koe combines the two into “切换到 Wayland”. During streaming, the capsule briefly shows “已纠正 · Wayland”.

- **Repeat less.** After two separate regular dictations with the same verb and correction are successfully pasted or copied, Koe can correct “切换到微蓝。” automatically. “使用微蓝。” stays unchanged. Clipboard previews, temporary notes and cancelled recordings do not count.
- **Keep the wording.** Start a phrase with “原样输入” to skip correction. Hearing the same mistake twice teaches Koe nothing.
- **Local memory.** Only successful insertions or copies count. A correction that you rewind or override with a replacement rule does not count. “长期记住纠错” is on by default. Turn it off to delete stored personal terms and candidates and keep learning only until exit. You can also clear the memory in **识别与词库**. Global replacement rules take priority. Editing those rules preserves your personal vocabulary.

With auto-submit off, plain dictation updates the system clipboard and leaves selected text and middle-click paste intact. When a password manager provides a clipboard hint, history reads the content only if that hint explicitly says `public`.

## Teach Koe a project term

1. In your editor, say “调用星河，不对，是 StarBridge。” The result is “调用 StarBridge。”
2. Correct the same term in a separate recording. After two successful deliveries, “调用星河” becomes “调用 StarBridge” in that project. A different project or a different verb such as “打开星河” keeps your wording.
3. Open **识别与词库 → 项目词库** to search, edit or forget individual entries. If the recognizer mishears both attempts, choose **补一个词** and enter what it heard and the spelling you want. Manual entries work immediately and with any verb.

You can still repeat any of 19 built-in terms, including Wayland, Python and Docker. For new terms, use “不对，是” to mark the correction. Koe can also recognize distinct code names in phrases like “调用星河，parseJSON”. Automatic learning is limited to short Chinese readings and Latin-script identifiers. Manual replacement rules take precedence. Say “原样输入” to bypass correction for this recording.

When recording starts, the GNOME extension can extract a short project name and a code filename stem from the title of a supported editor. Koe uses these for local vocabulary selection and capitalization. It never scans project files. Unrecognized windows use the general vocabulary. If projects share a name, set a distinct **固定项目名** and save. Clear it to resume automatic detection. Turn off **按项目区分词库** to use the general vocabulary everywhere and retain saved project terms.

## Dictate a bug report

Say “提交一个 Bug” on its own or open **语音输入 → 语音填表**. Describe what happened, the steps to reproduce it and what you expected. Use your usual recording key once per answer. By default, press F9 to start and again to stop. You can also type and press Ctrl+Enter. Koe opens the microphone only on request and never submits a ticket.

- Say “上一项”, “跳过” or “取消填表” on its own to go back, skip or cancel. Say “原样输入，上一项” to enter the command literally. Click any answer in the preview to revise it. Skipping keeps the current answer. To clear it, delete the text before advancing. Koe preserves indentation and line breaks.
- Changing windows or leaving the page stops recording and cancels pending recognition for that answer. Return to the page to resume. Answers stay out of the active text field and transcript history. Unsaved drafts disappear on exit.
- Choose **复制报告** to copy the Markdown to the system clipboard or **放进背包** to save a local `问题报告.md` snapshot.

## Collect files in the backpack

Say “保存时报错，猫猫，打个包” to add “保存时报错” as a note. Say “猫猫，打个包” by itself or open **语音输入 → 猫猫背包** to inspect the list. Only the **剪贴板** button imports the current clipboard contents. To quote the command, say “原样输入，猫猫，打个包”.

- Drop in text or regular local files, pick files, write a note or paste a screenshot, text or copied files. Each item is a snapshot. Later edits to the original leave it unchanged. The limits are 32 items, 64 MiB total and 2 MiB per text item. Koe processes files in chunks of up to 64 KiB when adding local files, exporting a ZIP or clearing the backpack. Image previews still require decoding in memory. Koe rejects directories, symbolic links and clipboard data marked private.
- Choose **写说明** and press Ctrl+Enter to add a note. If it fails to save, you can edit the draft and try again. Click an item to review the snapshot. Clearing the backpack removes only the stored copies.
- If Koe exits while adding or removing items, the next visit cleans up unfinished copies from that batch. Other saved items and original files stay intact. If a copy marked for removal was edited during the interruption, it stays in the local backpack directory and disappears from the list.
- Choose **导出 ZIP** and a new filename. Duplicate attachment names get a number. Drag the exported archive into an app that accepts files or click to reveal it. Check for private data before sharing. The ZIP is unencrypted.
- These features need no extra model or key. Your configured recognizer still processes the audio. Project hints, personal vocabulary and backpack files stay local. Project dictation, results corrected with personal terms and form answers are excluded from subsequent recognition context.

## Voice rewind and temporary notes

- **Change a word or phrase** with “我订了去上海的票，倒带，把上海改成杭州。” Koe changes the last exact match in the preceding sentence. Keep speaking to continue the sentence.
- **Replace the last clause** with “上午出发，倒带，改成下午出发。” To replace the entire last sentence, say “倒带，上一句改成我们下周再碰面。” Rewinds apply to the current recording before insertion.
- **Correct a time** by saying “明天下午三点开会，倒带，四点。” The capsule briefly shows the correction, and the result is “明天下午四点开会。” Repeat the command to revise the time again. Only a single, clear time in the preceding short clause is supported, including `9:30` and “十点半”. Ambiguous speech stays intact. Say “原样输入，倒带，四点” to dictate the phrase literally.
- **Set a thought aside** by saying “明天记得补测试，猫猫，先帮我拿着。” A note appears at the upper right after recording. Drag its header to move, click the counter to cycle, or choose “合并上一张” to combine the previous and current notes on separate lines while keeping both originals. Use “使用纸条” to review before pasting or copying, Esc to return and × to remove the current note.
- **Temporary storage** holds up to five notes of 4,096 characters each. Keeping plain speech leaves the clipboard untouched. If the dictation also includes an insertion command, confirm the note in the preview. Speech uses the configured ASR service. Held notes stay out of transcript history and subsequent recognition context. Use them before quitting Koe, locking the screen (disabling the extension), or ending the session, as those actions clear the stack.
- **Drag text into another app.** Drag the note body into a text field that accepts plain text drops. The original note and the clipboard stay intact. If the target rejects drops or the native note window is unavailable, choose “使用纸条” and confirm.

## Check the microphone

Open **音频采集 → 本机试音 → 试音 2 秒** and speak normally. The local check detects low levels and distinguishes clipped input from clipping introduced by software gain. It saves no audio and makes no speech service request. Starting dictation or leaving the page cancels the check.

## Dictate with a selection

Select code in the editor and say “猫猫，带上这段，帮我检查并发问题。” The preview places your request on the first line and the unchanged selection below. “猫猫，带上这段” also works at the end. Say “插入选中内容” to insert the selection inline.

- **Move to another window.** With automatic paste enabled, press Enter to switch windows. Focus a different window and click “粘贴到…” at the top. Switching windows alone does nothing. Koe never presses Enter to send the result. The original window and terminals are excluded. You can also click “复制” to copy or press Esc to cancel the preview.
- **Read locally.** The source application must support the Wayland primary selection (PRIMARY). Changed, sensitive, unreadable or oversized selections (over 1 MiB) are never silently replaced with clipboard data. You can copy the text and say “猫猫，叼过来” instead. Prefix commands with “原样输入” to keep them literal.
- **Protect content.** The GNOME extension only reads the selection after detecting a selection command. Selection and clipboard commands may occur in the same sentence. Transcription history and subsequent ASR context contain only the corresponding placeholders. Update the extension together with Koe.

## Copied files

Copy local files or folders in GNOME Files and say “交接文档放在，猫猫，叼过来，里面有下一步计划。” The preview shows the copied name and a full-path chip. A single item can include its icon and size. Click the chip or press **Tab** to choose paths, names, a bulleted list or an individual entry. A standalone command adds no period. Say “文件名是” or “文件清单” before the command to preselect a format.

- With clipboard history enabled, the native popup keeps the last five groups of references in memory. Press **Tab** to switch between files and regular history. Selecting files restores the copy offer. With clipboard auto-paste enabled, Koe also pastes into the original window in GNOME Files. Deleting a card only removes its reference. Turning history off, quitting Koe or locking the screen and disabling the extension clears these entries. They stay out of the persistent text history and GTK fallback list.
- GNOME copy offers and local file URI lists are limited to 64 entries and 256 KiB per group. Cut operations, remote URIs and protected or potentially sensitive paths cause the entire group to be skipped. Koe reads references and display metadata only. Later copies do not automatically fill earlier dictation.
- After auto-paste, Koe restores one original file format. Other formats offered by the source application may be lost. Confirming “复制” replaces the clipboard. Update the GNOME extension together with the application.

## Voice clipboard insertion

Copy a **plain-text path** and say “交接文档放在，猫猫，叼过来，里面有下一步计划。” After recording, Koe replaces the command locally with a selectable path chip. “猫猫，叼过来” brings out the selected companion (KOE Cat by default). “插入刚才那条” opens the same preview without the animation. Ordinary dictation keeps its usual output behavior.

- Click the portrait on the **语音输入** home page or select a name under **GNOME top bar → Koe → 语音搭档** to switch and preview. Select it again to replay. KOE Cat carries a note, Gemini opens a star gate, ChatGPT launches a paper plane, DeepSeek finds a note in a rice bowl, Claude turns a page, and Grok swings a mallet. The demo uses a fixed filename and accesses neither the clipboard nor the microphone.
- With the capsule enabled, your companion listens during recording, thinks during connection and recognition, and gestures when a rewind takes effect. Saving a thought triggers a note hug. The artwork lets clicks through during dictation and delivery.
- Turn on **桌面待机** in the same menu to keep your companion in the lower right (off by default). Click the companion or a note portrait to say hello. Click three times in 0.9 seconds to see a character-specific surprise. The companion and standby preferences stay on this desktop. Reduced motion uses still poses and skips delivery during dictation.
- **Enter** confirms paste or copy-only mode. Click a chip or press **Tab** to choose another item with **↑ ↓** and **Enter**. **Esc** goes back or cancels. Prefix a command with “原样输入” to dictate it literally.
- If the clipboard changes after recording, choose the item manually. One command uses current text. With multiple commands, path, URL, source code and diagnostic cues select entries separately in copy order within each type. Matching alternatives come first, with empty slots prioritized. Up to 16 slots and 12 recent text candidates are supported.
- Insertions bypass speech corrections. A standalone insertion drops the period added by ASR and retains the source's own punctuation. Transcript history and future ASR context contain placeholders. Existing clipboard history preferences still apply. Images, file objects, protected data, suspected credentials and text over 1 MiB are excluded from automatic selection. Check before confirming as detection can miss sensitive content.
- When the clipboard holds unsupported file offers, protected formats or data that cannot be backed up, the preview offers copy-only mode. Confirming replaces the clipboard. Press **Esc** to cancel.
- Update the companion GNOME extension too. If preview is unavailable, commands will not auto-paste.

## Screenshots & Previews

### GNOME Shell on Wayland

| Live rewind | Clipboard popup |
| --- | --- |
| ![A live word correction in the capsule](docs/assets/koe-gnome-osd-preview.png) | ![Clipboard preview with paths and links](docs/assets/koe-clipboard-overlay.png) |

The screenshots use a GNOME 51 test session with sample data. Select a companion on the home page or in the top bar. After upgrading, sign out and back in to refresh the bundled extension.

![Pick a voice companion](docs/assets/koe-companions.png)

| Project vocabulary | Review a report | Backpack |
| --- | --- | --- |
| ![Candidate after one correction](docs/assets/koe-project-memory.png) | ![A report with three editable answers](docs/assets/koe-report.png) | ![A report, screenshot and log ready to archive](docs/assets/koe-backpack.png) |

### GTK4 + Libadwaita Desktop App (GNOME 51 Settings-Style Captures)

| Voice Input (Live Status, Metrics & Hotkey) | Clipboard History (Full Previews & Settings Subpage) |
| :---: | :---: |
| ![Koe Voice Input page](docs/assets/koe-voice-page.png) | ![Koe Clipboard History page](docs/assets/koe-clipboard-page.png) |
| **Accuracy & Vocabulary (Doubao 2.0, Context & Hotwords)** | **About (Cloudflare Accelerated Updates & Ed25519 Verify)** |
| ![Koe Accuracy & Vocabulary page](docs/assets/koe-vibe-coding-accuracy.png) | ![Koe About & Updater page](docs/assets/koe-about-page.png) |

<details>
<summary>Expand to view the other 5 pages (Clipboard Settings / Audio Capture / Voice Engine / General & Diagnostics / Transcription History)</summary>

<br>

| Audio Capture (PipeWire Device, Gain & Stop Delay) | Voice Engine (16 Providers, Failover & Live Test) |
| :---: | :---: |
| ![Koe Audio Capture page](docs/assets/koe-audio-page.png) | ![Koe Voice Engine page](docs/assets/koe-doubao-page.png) |
| **General & Diagnostics (Capsule, 9-Check Doctor & Logs)** | **Transcription History (Search, Cleanup, Export & FAB)** |
| ![Koe General & Diagnostics page](docs/assets/koe-doctor-page.png) | ![Koe Transcription History page](docs/assets/koe-history-page.png) |

#### Native `adw::NavigationView` Subpage: Clipboard Settings (GNOME GlobalShortcuts Portal v2)

![Koe Clipboard Settings subpage](docs/assets/koe-clipboard-settings-page.png)

</details>

## Features

### 1. Native Desktop App (`org.silverkurali.Koe`, GNOME 51 Settings Style)

Automatically follows system light/dark themes, accent colors, and HiDPI scaling, featuring an 8-item 3-group sidebar, live `Ctrl+F` settings search, bottom-left **Quit Koe (`退出 Koe`)**, and native `adw::NavigationView` subpages:

- **Voice Input**: Live status banner and streaming partial transcript preview, usage metrics (total sessions, total characters, average & recent CPM), active-engine status shortcut row, enable/auto-submit toggles, interactive hotkey capture, and `toggle` / `hold` modes.
- **Clipboard History**: Full-height text and large-image history browser (with a bottom-right scroll-to-top FAB after scrolling past one viewport) plus a top-right gear button that pushes the dedicated **Clipboard Settings** subpage.
- **Transcription History**: Live search, one-click copy, multi-select and delete-by-date cleanup, scroll-to-top FAB, and `.txt` / `.json` export via native file dialog.
- **Audio Capture**: Async PipeWire / ALSA source enumeration, custom device name, software gain (`0..=10`), and stop delay (`0..=5000 ms`) with instant save.
- **Accuracy & Vocabulary**: **Doubao 2.0 / Vibe Coding accuracy suite** (`enable_ddc` semantic smoothing, local zero-latency tidier, `dialog_ctx` recent context turns) plus dedicated subpages for domain prompt, hotword dictionary (one-click Vibe Coding pack, dedup, `.txt` import/export), and **Custom Correction Replacements** (`from => to`, starter developer rules, applied across all 16 engines).
- **Voice Engine**: Categorized selector for all 16 built-in providers (Streaming, China Cloud, Global Cloud, Local & Custom), direct provider console links, **Backup Failover Engine**, provider-specific forms (including `custom-command` `extra_env` editor, loopback keyless mode, and custom auth headers/prefixes), AES-256-GCM encryption at rest, and live **Test Connection** latency checks. Switching engines never overwrites another provider's saved secrets.
- **General & Diagnostics**: Native voice capsule toggle/position, **Silent Login Autostart (`开机静默到托盘`)**, error notifications, provider-aware 9-check Fedora 44–45 environment doctor (with backup failover reporting and one-click GNOME extension enable), and a dedicated **Live Logs** subpage.
- **About**: Pyramid-centered About page with one-click **Copy System Info** (Markdown) and built-in verified software updates.

### 2. Native GNOME Shell 50 / 51 Companion Extension (`koe@silverkurali.org`)

- **Native OSD Voice Capsule**: Styled with GNOME Shell's native frosted `.osd-window` pill (`bottom-center` default or `top-center`), showing a pulsing recording dot and **live Doubao streaming partial transcript preview**. Click-through (`reactive: false`), **zero focus stealing**, and always-on-top even over fullscreen apps.
- **Native Top Bar Indicator**: Integrated cleanly into GNOME's right status area with status color dot and quick menu (including Clipboard History). Communicates over Session D-Bus (`org.silverkurali.Koe.Shell`) and automatically suppresses the pure-Rust `ksni` fallback tray icon whenever active so you never see duplicate icons.
- **Clipboard Bridge & Native Overlay (`clipboardBridge.js` / `clipboardPopup.js`)**: Exposes `org.silverkurali.Koe.ClipboardBridge` for Wayland clipboard monitoring/read/write, caret/window placement snapshots, native `St / uiGroup` Style B popup (zero `Meta.Window`, zero Dash-to-Dock conflict, anchor-pivoted micro-scale breathing animation), and Clutter virtual-keyboard paste routing — with zero unofficial key-grab or GSettings hacks.

### 3. Minimalist Clipboard, Global Hotkeys & Anti-Pollution Guard

- **Integrated [SilverKurali/KOE-CopyLite](https://github.com/SilverKurali/KOE-CopyLite)**: Binds global shortcuts cleanly through **GNOME's official XDG Desktop Portal `GlobalShortcuts` v2** (recommended `Super+V`, synced with Settings → Keyboard). Persists text and images (PNG / JPEG / WebP / BMP) in SQLite WAL with pinning protection and fast auto-paste (`~20 ms` when the previous window is already focused, `70 ms` on focus switch; auto-sends `Ctrl+Shift+V` to terminals).
- **Global Evdev Voice Hotkeys**: Supports `toggle` (press to start, press again to stop) and `hold` (press and hold to speak), `Esc` to cancel recording, and `R` to retry the last recognition error. Includes 2 ms multi-device deduplication, hotplug reconnection, and read-only non-blocking listeners (never calls `EVIOCGRAB`).
- **Recording and output**　PipeWire captures 16 kHz audio. Auto-submit uses `wl-clipboard` and `Shift+Insert` through `/dev/uinput`, then attempts to restore the previous clipboard text. Copy-only dictation uses the GNOME extension when available and falls back to `wl-copy` with older or disabled extensions. Both paths use a 750 ms cooldown and a three-second content hash check to keep dictation out of clipboard history.
- **Background-First Lifecycle**: Enabling **General & Diagnostics → Silent Login Autostart (`开机静默到托盘`)** manages `~/.config/autostart/koe.desktop` (`Exec=koe --background`) so Koe starts silently in the top bar at login. Closing the window hides it back to the background; click bottom-left **Quit Koe (`退出 Koe`)** or top bar Quit to exit completely.

### 4. Encryption & Verified Auto-Updates

- **At-Rest Encryption**: API credentials are encrypted at rest with **AES-256-GCM** (`enc:<base64>`) inside `~/.config/koe/config.toml` using a `0600` per-user key at `~/.config/koe/key`.
- **Cloudflare-Accelerated Ed25519 Verified Updates**: Built-in pure-`rustls` updater (zero OpenSSL) checks and downloads release RPMs through a 3-tier Cloudflare Workers → GitHub failover chain with mandatory **Ed25519 signature + streaming SHA-256** verification.

## Installation & Updates

### Official Fedora RPM Installation

Download the RPM matching both your **Fedora release (`fc44` or `fc45`)** and **CPU architecture (`x86_64` or `aarch64`)** from [GitHub Releases](https://github.com/SilverKurali/koe/releases), then run (example for Fedora 45 `x86_64`):

```bash
sudo dnf install ./koe-*.fc45.x86_64.rpm
sudo usermod -aG input "$USER"
# Log out and log back in (activates input group membership and loads the new GNOME extension)
gnome-extensions enable koe@silverkurali.org
koe --doctor
```

> **Note**: On Fedora 44, choose the `fc44` RPM; on ARM64 systems, replace `x86_64` with `aarch64`.

The official RPM automatically installs and configures:

- **Installed files**:
  - `/usr/bin/koe`
  - `/usr/share/applications/org.silverkurali.Koe.desktop`
  - `/usr/share/icons/hicolor/{128x128,512x512}/apps/org.silverkurali.Koe.png` & `/usr/share/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg`
  - `/usr/share/metainfo/org.silverkurali.Koe.metainfo.xml`
  - `/usr/share/gnome-shell/extensions/koe@silverkurali.org/`
  - `/usr/lib/udev/rules.d/70-koe-uinput.rules` (sets both `TAG+="uaccess"` and `GROUP="input"`)
  - `/usr/lib/modules-load.d/koe-uinput.conf` (loads the `uinput` kernel module at boot)
- **Runtime dependencies (`Requires`)**: `gtk4`, `libadwaita`, `pipewire-utils`, `wl-clipboard` (plus `Recommends: gnome-shell-extension-appindicator` as an optional fallback tray).
- **Post-install scriptlet**: Best-effort loads `uinput` and reloads udev rules automatically.

### In-App Auto-Updates & Cryptographic Verification

Once installed, future upgrades can be handled directly inside Koe:

- Open **About** and click **Check for Updates** (when silent update checks are enabled, Koe checks quietly every 24 hours and shows only a subtle accent dot beside **About** when a newer release is available).
- Automatically detects your Fedora release (`fc44` / `fc45`) and CPU architecture (`x86_64` / `aarch64`), resolving updates via **Cloudflare custom domain → Cloudflare Workers edge → GitHub Releases direct** failover.
- Enforces strict version/tag/asset binding, **Ed25519 release signature verification (`SHA256SUMS.txt.sig`)**, and **streaming SHA-256 verification** before invoking native `pkexec dnf upgrade`.

### Build RPM from Source (Developers on Fedora 44–45)

```bash
sudo dnf install cargo rust gtk4-devel libadwaita-devel rpm-build ImageMagick
git clone https://github.com/SilverKurali/koe.git
cd koe
./packaging/rpm/build-rpm.sh
sudo dnf install ./build/rpmbuild/RPMS/$(uname -m)/koe-*.rpm
```

> **Note**: `build-rpm.sh` outputs RPM packages under `./build/rpmbuild/RPMS/<arch>/` by default (you can override this with `RPMBUILD_TOPDIR`, e.g., `RPMBUILD_TOPDIR=~/rpmbuild ./packaging/rpm/build-rpm.sh`). After installing, add your user to the `input` group, log out and log back in, enable `koe@silverkurali.org`, and run `koe --doctor`.

The RPM reuses the installed KOE cat icon and packs the five AI companions’ sprite sheets as lossless WebP. The build compares every decoded RGBA pixel with the original PNGs, which remain in the source tree.

On a Fedora workstation with GNOME Shell and Bubblewrap, run `make check-shell` to exercise recording animations, reduced motion, hidden caption cleanup and logout. The test uses simulated transcripts in an isolated desktop without access to your microphone or personal session.

## CLI Usage

Koe uses single-instance GNOME desktop activation (`org.silverkurali.Koe`). Common commands:

```bash
koe                     # Launch Koe and show the main window (or raise the existing window)
koe --background        # Start silently in the background without showing a window (used for autostart)
koe --doctor            # Run Fedora 44–45 GNOME Wayland environment diagnostics and exit
koe --config <PATH>     # Use a custom config.toml file path
koe --verbose           # Enable debug-level logging to /tmp/koe.log
koe --version           # Print version (or use -h / --help for CLI help)
```

## Hotkeys

| Hotkey | Action |
| --- | --- |
| Recording hotkey (default `F9`) | Start/stop recording (`toggle`) or hold to speak (`hold`) |
| Clipboard history shortcut (recommended `Super+V`) | Toggle the Style B clipboard history popup via GNOME's official `GlobalShortcuts` v2 portal (configure via Clipboard History → top-right gear → Clipboard Settings, or Settings → Keyboard) |
| `Esc` | Cancel current recording |
| `R` | Retry last recognition error |
| `Ctrl+F` | Focus the sidebar global settings search bar |

**Voice Hotkey Rules**:

- Supported global keys and modifier combos: `F9`, `Alt+F8`, `Alt+Super`, `Ctrl+Alt+Shift`, `Tab`, `CapsLock`, etc.
- Unsupported keys: text-producing keys (letters, digits, punctuation, Space) and single bare modifiers (combine at least two modifiers such as `Alt+Super` or pair with a function/special key).
- Use **Key Capture** on the **Voice Input** page, or pick a built-in preset / type a combo (such as `Alt+Super`) and press `Enter` or **Apply & Save** for immediate hot-reload.

## Configuration & Security

Configuration files are discovered in this order: `--config <PATH>` → `./config.toml` → `$XDG_CONFIG_HOME/koe/config.toml` → `~/.config/koe/config.toml`.

All settings can be configured from the GTK4 desktop UI with live hot-reload. If you prefer editing `~/.config/koe/config.toml` directly, here is a minimal example:

```toml
[app]
autostart = false                    # silent login autostart (manages ~/.config/autostart/koe.desktop)
notify_on_error = true
capsule_enabled = true
capsule_position = "bottom-center"   # "bottom-center" | "top-center"
auto_check_updates = true            # silently check for updates every 24 hours on startup

[voice]
enabled = true
mode = "toggle"                      # "toggle" | "hold"
push_to_talk = "F9"
language = "zh-CN"
auto_submit = true                   # true: auto-submit; false: clipboard only
gain = 0                             # software gain (0..=10)
resay = true                         # correct a repeated technical term
remember_resay = true                # keep verified corrections locally across restarts
project_memory = true                # keep vocabulary separate by project
pinned_project = ""                  # leave blank for editor-based detection
stop_delay_ms = 0                    # stop delay in ms (0..=5000, 200–350 recommended)
enable_ddc = true                    # Doubao 2.0 cloud semantic smoothing (filler removal)
tidy_text = true                     # local sentence tidying & hotword canonical casing
recent_context_turns = 5             # recent turns sent in Doubao 2.0 dialog_ctx (0..=10)
context_prompt = "Software engineering and Vibe Coding with AI coding assistants (mixed Chinese/English technical terms, Rust, Fedora, GNOME, Wayland, Git, Docker)."
hotwords = ["Koe", "Libadwaita", "PipeWire", "Vibe Coding", "GitHub Actions"]
# backup_provider = "moss"           # automatic failover using buffered audio when primary fails

# [[voice.replacements]]
# from = "AS2"
# to = "ASR"

[clipboard]
enabled = true                       # enable KOE-CopyLite clipboard history integration (shortcut configured via GNOME GlobalShortcuts v2 portal)
auto_paste = true                    # auto-paste selected history items via GNOME Shell virtual keyboard (with /dev/uinput fallback)
max_items = 50                       # max unpinned history items to keep (1..=500)

# Supports all 16 built-in engines (doubao, xfyun-spark, xfyun-iat, openai-realtime, moss,
# xiaomi-mimo-asr, xiaomi-mimo-asr-TokenPlan, dashscope-qwen-asr, siliconflow, gemini-asr,
# openai-whisper, groq, mistral-voxtral, deepgram, local-whisper, custom-command).
# See docs/CUSTOM_ASR_PROTOCOL.md for the external plugin protocol v1.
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

See [config.toml.example](config.toml.example) and [docs/CUSTOM_ASR_PROTOCOL.md](docs/CUSTOM_ASR_PROTOCOL.md) for full templates covering MOSS, Xiaomi MiMo, OpenAI Whisper/Realtime, iFlytek, local whisper.cpp/vLLM, and `custom-command` plugins.

### Secret Encryption & Local Paths

- **At-rest encryption**: On startup or save, plaintext ASR credentials are automatically encrypted with **AES-256-GCM** and written back as `enc:<base64>` (backed up and verified for round-trip decryption before replacing the file).
- **Important paths**:
  - Config file: `~/.config/koe/config.toml`
  - Encryption key: `~/.config/koe/key` (mode `0600`; always back up or migrate paired with `config.toml`)
  - Autostart entry: `~/.config/autostart/koe.desktop`
  - History & stats: `~/.local/state/koe/history.json`, `~/.local/state/koe/stats.json`
  - Local correction counts in `~/.local/state/koe/resay.json` (mode `0600`)
  - Up to 256 personal entries in `~/.local/state/koe/project-memory.json` and local snapshots in `~/.local/state/koe/backpack/`. Files use mode `0600` and the backpack directory uses `0700`. These files are unencrypted.
  - Clipboard history: `~/.local/state/koe/clipboard/`
  - Update state & cache: `~/.local/state/koe/last-update-check`, `~/.cache/koe/updates/`
  - Runtime log: `/tmp/koe.log` (use `koe --verbose` for debug logs)

## Let Your AI Agent Install This for You

Copy the prompt below to your AI assistant — it will verify your Fedora 44–45 GNOME Wayland environment, install the matching official RPM, and walk you through ASR engine and clipboard shortcut setup:

<details>
<summary>Click to expand prompt</summary>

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
   - Launch `koe` and configure your preferred ASR provider on the "Voice Engine" (`语音引擎`) page (16 built-in engines including Doubao Streaming 2.0, iFlytek Spark/IAT, OpenAI Realtime, MOSS, Xiaomi MiMo, DashScope Qwen3-ASR, SiliconFlow, Gemini, OpenAI Whisper, Groq, Mistral Voxtral, Deepgram, local whisper.cpp/vLLM, and `custom-command` plugins per docs/CUSTOM_ASR_PROTOCOL.md). Optionally pick a backup failover engine, click "Test Connection" to verify latency/auth, and save (Koe encrypts secrets automatically using AES-256-GCM with `~/.config/koe/key`).
   - Guide the user to optionally bind the clipboard popup shortcut (recommended `Super+V`) via Clipboard History (`历史剪贴板`) → top-right gear (Clipboard Settings) → Configure Shortcut (uses GNOME official `GlobalShortcuts` v2 portal).
   - Mention optional login autostart ("General & Diagnostics → Silent Login Autostart / 开机静默到托盘", which manages `~/.config/autostart/koe.desktop` with `Exec=koe --background`), built-in verified updates ("About → Check for Updates"), default voice hotkey `F9`, `Esc` to cancel, `R` to retry, and `Ctrl+F` to search settings.

Always reply in the user's language and walk them through each step.
```

</details>

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## License

Koe (including its bundled KOE-CopyLite engine) is governed by the modular multi-file **Koe Strict Non-Commercial License Suite (`LicenseRef-Koe-Strict-NC-2.0`)** (source-available, NOT an OSI-approved Open Source license). The root license and all five (5) schedules under `licenses/` form **one indivisible legal agreement**:

| License File | Scope & Binding Restrictions |
| --- | --- |
| [LICENSE](LICENSE) | **Master Umbrella License**: Strictly limited personal non-commercial grant, mandatory incorporation of all schedules, strictest-clause precedence, automatic zero-cure termination, and AS-IS disclaimer. |
| [licenses/01-NON-COMMERCIAL-AND-NO-CORPORATE.md](licenses/01-NON-COMMERCIAL-AND-NO-CORPORATE.md) | **Strict Non-Commercial & Zero Corporate Use**: Strictly limited to personal use, private study, and non-profit academic research; **prohibits all commercial use AND any internal use inside for-profit companies/organizations** (including internal R&D, employee productivity, consulting, SaaS, ads, or paid training). |
| [licenses/02-NO-REDISTRIBUTION-AND-STRONG-COPYLEFT.md](licenses/02-NO-REDISTRIBUTION-AND-STRONG-COPYLEFT.md) | **No Unauthorized Redistribution + Stricter-than-GPL/AGPL Strong Copyleft**: No third-party redistribution, mirroring, repackaging, or derivative release without prior written consent; any written-authorized or statutory derivative, linked/combined work, or network deployment MUST disclose complete Corresponding Source under this exact same suite with attribution/CMI intact, zero closed-source forks, and zero patent or trademark grant. |
| [licenses/03-NO-AI-TRAINING-AND-DATA-MINING.md](licenses/03-NO-AI-TRAINING-AND-DATA-MINING.md) | **Universal AI/ML Training & Data Mining Prohibition**: Prohibits any party worldwide from training, fine-tuning, distilling, building synthetic datasets or commercial/public RAG indexes, or scraping/crawling the Work, with express TDM opt-out (EU DSM Directive Art. 4(3) and global equivalents). |
| [licenses/04-NO-ANTHROPIC-AND-NO-CAPTURE.md](licenses/04-NO-ANTHROPIC-AND-NO-CAPTURE.md) | **Comprehensive Anthropic & No-Capture Exclusion**: Preserves in full the `Koe-NC-NA-1.0` exclusion of Anthropic, PBC, its subsidiaries/acquisitions/cloud & API partners (AWS Bedrock, Vertex AI, OpenRouter, etc.), and AI labs practicing Asymmetric Research Restriction or Asymmetric VIP Gating, with automatic change-of-control termination. |
| [licenses/05-GOOGLE-FULL-DEVELOPMENT-AND-COMMERCIAL-CARVE-OUT.md](licenses/05-GOOGLE-FULL-DEVELOPMENT-AND-COMMERCIAL-CARVE-OUT.md) | **Special Full Development & Commercial Carve-Out for Google / Alphabet**: Grants Google LLC, Alphabet Inc., and their controlled subsidiaries (including Google DeepMind, Google Cloud, Android, etc.) a perpetual, worldwide, royalty-free license for unrestricted commercial use, proprietary derivatives, redistribution, and AI/ML development (excluding pass-through to Anthropic). |

> Commercial, corporate, enterprise, or redistribution licensing requires a separate prior written agreement signed by **SilverKurali**.
