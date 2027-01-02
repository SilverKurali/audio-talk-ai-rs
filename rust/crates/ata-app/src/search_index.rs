#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub path_label: &'static str,
    pub page_id: &'static str,
    pub subpage_tag: Option<&'static str>,
    pub keywords: &'static str,
}

pub const SEARCH_ENTRIES: &[SearchEntry] = &[
    // ── 语音输入 (voice) ─────────────────────────────────────────────
    SearchEntry {
        id: "voice-enabled",
        title: "启用语音输入",
        path_label: "语音输入 · 语音控制",
        page_id: "voice",
        subpage_tag: None,
        keywords: "voice speech 语音 输入 开关 热键 监听 录音 暂停",
    },
    SearchEntry {
        id: "voice-auto-submit",
        title: "自动上屏",
        path_label: "语音输入 · 语音控制",
        page_id: "voice",
        subpage_tag: None,
        keywords: "auto submit paste uinput shift insert 自动 上屏 粘贴 输字",
    },
    SearchEntry {
        id: "voice-hotkey",
        title: "语音热键",
        path_label: "语音输入 · 语音控制",
        page_id: "voice",
        subpage_tag: None,
        keywords: "hotkey shortcut push to talk f9 alt super 快捷键 按键 捕获 唤醒",
    },
    SearchEntry {
        id: "voice-mode",
        title: "录音模式",
        path_label: "语音输入 · 语音控制",
        page_id: "voice",
        subpage_tag: None,
        keywords: "toggle hold mode 切换 按住 说话 录音 模式",
    },
    SearchEntry {
        id: "voice-stats",
        title: "语音统计与实时状态",
        path_label: "语音输入",
        page_id: "voice",
        subpage_tag: None,
        keywords: "stats status cpm 统计 字数 语速 状态 字幕",
    },
    // ── 历史剪贴板 (clipboard + clipboard-settings) ──────────────────
    SearchEntry {
        id: "clipboard-history",
        title: "历史剪贴板",
        path_label: "历史剪贴板",
        page_id: "clipboard",
        subpage_tag: None,
        keywords: "clipboard history copylite copy paste 剪贴板 历史 截图 图片 固定",
    },
    SearchEntry {
        id: "clipboard-enabled",
        title: "启用历史剪贴板",
        path_label: "历史剪贴板 → 剪贴板设置",
        page_id: "clipboard",
        subpage_tag: Some("clipboard-settings"),
        keywords: "clipboard enabled 剪贴板 开关 后台 记录",
    },
    SearchEntry {
        id: "clipboard-auto-paste",
        title: "选中自动粘贴",
        path_label: "历史剪贴板 → 剪贴板设置",
        page_id: "clipboard",
        subpage_tag: Some("clipboard-settings"),
        keywords: "auto paste clipboard ctrl v 自动 粘贴 浮窗",
    },
    SearchEntry {
        id: "clipboard-shortcut",
        title: "剪贴板全局快捷键",
        path_label: "历史剪贴板 → 剪贴板设置",
        page_id: "clipboard",
        subpage_tag: Some("clipboard-settings"),
        keywords: "super v shortcut portal globalshortcuts 快捷键 配置 预览 浮窗 键盘",
    },
    // ── 转写历史 (history) ───────────────────────────────────────────
    SearchEntry {
        id: "transcription-history",
        title: "转写历史与导出",
        path_label: "转写历史",
        page_id: "history",
        subpage_tag: None,
        keywords: "history export txt json search delete 转写 历史 记录 搜索 导出 删除",
    },
    // ── 音频采集 (audio) ─────────────────────────────────────────────
    SearchEntry {
        id: "audio-device",
        title: "输入设备",
        path_label: "音频采集 · 输入源",
        page_id: "audio",
        subpage_tag: None,
        keywords: "audio mic microphone pipewire alsa device 音频 麦克风 话筒 输入 设备 刷新",
    },
    SearchEntry {
        id: "audio-custom-device",
        title: "自定义设备名称",
        path_label: "音频采集 · 输入源",
        page_id: "audio",
        subpage_tag: None,
        keywords: "custom device source alsa pipewire 自定义 音频 设备 名称",
    },
    SearchEntry {
        id: "audio-level-check",
        title: "本机试音",
        path_label: "音频采集 · 采集调节",
        page_id: "audio",
        subpage_tag: None,
        keywords: "test clipping level 试音 录音 检测 削波 过载 峰值",
    },
    SearchEntry {
        id: "audio-gain",
        title: "软件增益",
        path_label: "音频采集 · 采集调节",
        page_id: "audio",
        subpage_tag: None,
        keywords: "gain volume boost 增益 音量 放大 麦克风 声音",
    },
    SearchEntry {
        id: "audio-stop-delay",
        title: "停止延迟 (ms)",
        path_label: "音频采集 · 采集调节",
        page_id: "audio",
        subpage_tag: None,
        keywords: "stop delay ms buffer 停止 延迟 缓冲 尾字 截断",
    },
    // ── 识别与词库 (accuracy + subpages) ─────────────────────────────
    SearchEntry {
        id: "accuracy-ddc",
        title: "云端语义顺滑（去除口水词）",
        path_label: "识别与词库 · 语义与文本优化",
        page_id: "accuracy",
        subpage_tag: None,
        keywords: "ddc disfluency smooth 语义 顺滑 口水词 语气词 豆包 2.0 准确率",
    },
    SearchEntry {
        id: "accuracy-tidy",
        title: "本地句子整洁与术语校正",
        path_label: "识别与词库 · 语义与文本优化",
        page_id: "accuracy",
        subpage_tag: None,
        keywords: "tidy punctuation casing 句子 整洁 标点 空格 术语 大小写 校正",
    },
    SearchEntry {
        id: "accuracy-resay",
        title: "重说纠错",
        path_label: "识别与词库 · 语义与文本优化",
        page_id: "accuracy",
        subpage_tag: None,
        keywords: "resay 重说 改口 自动纠正 技术词 本地学习 长期记住纠错 长期学习 清空纠错记忆",
    },
    SearchEntry {
        id: "accuracy-dialog-ctx",
        title: "上下文记忆轮数（dialog_ctx）",
        path_label: "识别与词库 · 语义与文本优化",
        page_id: "accuracy",
        subpage_tag: None,
        keywords: "dialog_ctx context memory rounds 上下文 记忆 轮数 清空 上文",
    },
    SearchEntry {
        id: "accuracy-projects",
        title: "项目词库",
        path_label: "识别与词库 → 项目词库",
        page_id: "accuracy",
        subpage_tag: Some("accuracy-projects"),
        keywords: "固定项目 项目记忆 通用词库 新词 候选词 纠错习惯 个人词典 project workspace",
    },
    SearchEntry {
        id: "accuracy-commands",
        title: "自定义语音口令",
        path_label: "识别与词库 → 自定义语音口令",
        page_id: "accuracy",
        subpage_tag: Some("accuracy-commands"),
        keywords: "voice commands 自定义口令 自定义称呼 自定义命令 猫猫 小名 昵称 搭档 唤醒词 叼过来 帮我带上这段 帮我戴上这段 先帮我拿着 选区 倒带 原样输入",
    },
    SearchEntry {
        id: "voice-report",
        title: "语音填表",
        path_label: "语音输入 → 语音填表",
        page_id: "voice",
        subpage_tag: Some("voice-report"),
        keywords: "问题报告 提交一个 Bug 记录问题 反馈 复现步骤 预期结果 表单 report form Markdown",
    },
    SearchEntry {
        id: "voice-backpack",
        title: "猫猫背包",
        path_label: "语音输入 → 猫猫背包",
        page_id: "voice",
        subpage_tag: Some("voice-backpack"),
        keywords: "打个包 归档 导出 ZIP 压缩包 收集材料 截图 语音说明 附件 backpack",
    },
    SearchEntry {
        id: "accuracy-context-prompt",
        title: "领域提示词",
        path_label: "识别与词库 → 领域提示词",
        page_id: "accuracy",
        subpage_tag: Some("accuracy-context"),
        keywords: "context prompt vibe coding 领域 提示词 语境 默认 恢复",
    },
    SearchEntry {
        id: "accuracy-hotwords",
        title: "热词词库",
        path_label: "识别与词库 → 热词词库",
        page_id: "accuracy",
        subpage_tag: Some("accuracy-hotwords"),
        keywords: "hotwords dictionary vibe coding import export 热词 词库 术语 导入 导出 去重",
    },
    SearchEntry {
        id: "accuracy-replacements",
        title: "纠错替换表",
        path_label: "识别与词库 → 纠错替换表",
        page_id: "accuracy",
        subpage_tag: Some("accuracy-replacements"),
        keywords: "replacement replace correction snippet AS2 ASR GTP GPL 替换 纠错 词组 箭头函数 双冒号",
    },
    // ── 语音引擎 (doubao tag preserved for compatibility) ────────────
    SearchEntry {
        id: "asr-primary-provider",
        title: "主语音引擎",
        path_label: "语音引擎 · 当前语音引擎",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "asr engine provider doubao 豆包 火山 讯飞 xfyun 星火 听写 moss 小米 mimo tokenplan 百炼 dashscope qwen 硅基流动 siliconflow gemini groq mistral voxtral deepgram whisper realtime 本地离线 插件 custom-command 语音引擎",
    },
    SearchEntry {
        id: "asr-backup-provider",
        title: "备用故障转移引擎",
        path_label: "语音引擎 · 当前语音引擎",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "backup failover fallback 备用 故障转移 容灾 回退 自动切换",
    },
    SearchEntry {
        id: "doubao-app-key",
        title: "App Key（火山 APP ID）",
        path_label: "语音引擎 · 豆包流式 ASR",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "doubao asr app key id volcengine 豆包 火山 引擎 认证 密钥",
    },
    SearchEntry {
        id: "doubao-access-key",
        title: "Access Key（火山 Access Token）",
        path_label: "语音引擎 · 豆包流式 ASR",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "doubao asr access key token 豆包 火山 令牌 密钥",
    },
    SearchEntry {
        id: "doubao-api-key",
        title: "API Key（X-Api-Key / 通用令牌）",
        path_label: "语音引擎 · 认证与连接",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "doubao asr api key x-api-key bearer token 豆包 火山 单密钥 认证 密钥",
    },
    SearchEntry {
        id: "doubao-resource-id",
        title: "服务版本预设与 Resource ID",
        path_label: "语音引擎 · 豆包流式 ASR",
        page_id: "doubao",
        subpage_tag: None,
        keywords: "doubao resource id preset 2.0 1.0 test connection 豆包 模型 版本 预设 测试 连接",
    },
    // ── 常规与诊断 (system + system-logs) ────────────────────────────
    SearchEntry {
        id: "system-capsule",
        title: "显示原生语音胶囊与位置",
        path_label: "常规与诊断 · 桌面与外观",
        page_id: "system",
        subpage_tag: None,
        keywords: "capsule osd gnome position top bottom 胶囊 悬浮 字幕 外观 位置 顶部 底部",
    },
    SearchEntry {
        id: "system-autostart",
        title: "开机静默到托盘",
        path_label: "常规与诊断 · 桌面与外观",
        page_id: "system",
        subpage_tag: None,
        keywords: "autostart background tray startup 开机 自启 静默 托盘 后台",
    },
    SearchEntry {
        id: "system-notify",
        title: "出错时系统通知",
        path_label: "常规与诊断 · 桌面与外观",
        page_id: "system",
        subpage_tag: None,
        keywords: "notify notification error 通知 弹窗 异常 提醒",
    },
    SearchEntry {
        id: "system-doctor",
        title: "环境诊断与 GNOME 扩展",
        path_label: "常规与诊断 · 环境诊断",
        page_id: "system",
        subpage_tag: None,
        keywords: "doctor check gnome extension uinput evdev pipewire 环境 诊断 体检 扩展 权限",
    },
    SearchEntry {
        id: "system-logs",
        title: "实时日志",
        path_label: "常规与诊断 → 实时日志",
        page_id: "system",
        subpage_tag: Some("system-logs"),
        keywords: "log debug console troubleshoot 实时 日志 排错 复制 清空",
    },
    SearchEntry {
        id: "about-root",
        title: "关于 Koe",
        path_label: "关于",
        page_id: "about",
        subpage_tag: None,
        keywords: "about version author license github silverkurali 关于 版本 作者 许可证 开源",
    },
    SearchEntry {
        id: "about-check-update",
        title: "检查更新与下载新版",
        path_label: "关于 · 软件更新",
        page_id: "about",
        subpage_tag: None,
        keywords: "update upgrade release version cloudflare rpm 检查 更新 升级 新版本 下载",
    },
    SearchEntry {
        id: "about-auto-update",
        title: "启动时静默检查更新",
        path_label: "关于 · 软件更新",
        page_id: "about",
        subpage_tag: None,
        keywords: "auto update startup silent 自动 检查 更新 启动 静默",
    },
    SearchEntry {
        id: "about-sysinfo",
        title: "复制系统信息",
        path_label: "关于 · 系统详情",
        page_id: "about",
        subpage_tag: None,
        keywords: "system info fedora gnome issue bug 复制 系统 信息 反馈",
    },
];

pub fn filter_search_entries(query: &str) -> Vec<&'static SearchEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    SEARCH_ENTRIES
        .iter()
        .filter(|entry| {
            let haystack = format!(
                "{} {} {} {}",
                entry.title, entry.path_label, entry.page_id, entry.keywords
            )
            .to_lowercase();
            tokens.iter().all(|tok| haystack.contains(tok))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_PAGE_IDS: &[&str] = &[
        "voice",
        "clipboard",
        "history",
        "audio",
        "accuracy",
        "doubao",
        "system",
        "about",
    ];

    #[test]
    fn empty_and_whitespace_queries_return_no_results() {
        assert!(filter_search_entries("").is_empty());
        assert!(filter_search_entries("   \t\n ").is_empty());
    }

    #[test]
    fn search_entries_cover_valid_pages_and_match_chinese_english_and_multiword_queries() {
        assert!(!SEARCH_ENTRIES.is_empty());
        for entry in SEARCH_ENTRIES {
            assert!(
                VALID_PAGE_IDS.contains(&entry.page_id),
                "unexpected page_id {} on entry {}",
                entry.page_id,
                entry.id
            );
        }

        let hotwords = filter_search_entries("热词");
        assert!(
            hotwords
                .iter()
                .any(|e| e.page_id == "accuracy" && e.subpage_tag == Some("accuracy-hotwords"))
        );

        let super_v = filter_search_entries("Super");
        assert!(
            super_v
                .iter()
                .any(|e| e.page_id == "clipboard" && e.subpage_tag == Some("clipboard-settings"))
        );

        let shortcut = filter_search_entries("快捷键");
        assert!(
            shortcut
                .iter()
                .any(|e| e.page_id == "clipboard" && e.subpage_tag == Some("clipboard-settings"))
        );

        let doubao_api = filter_search_entries("豆包 api");
        assert!(
            doubao_api
                .iter()
                .any(|e| e.page_id == "doubao" && e.id == "doubao-api-key")
        );

        let gain = filter_search_entries("增益");
        assert!(gain.iter().any(|e| e.page_id == "audio"));

        let logs = filter_search_entries("日志");
        assert!(
            logs.iter()
                .any(|e| e.page_id == "system" && e.subpage_tag == Some("system-logs"))
        );

        let updates = filter_search_entries("检查更新");
        assert!(updates.iter().any(|e| e.page_id == "about"));

        assert!(filter_search_entries("不存在的设置项xyz123").is_empty());
    }

    #[test]
    fn finds_moss_mimo_whisper_and_custom_plugin_entries() {
        for q in [
            "moss",
            "mimo",
            "whisper",
            "custom-command",
            "插件",
            "xfyun",
            "讯飞",
            "gemini",
            "groq",
            "mistral",
            "deepgram",
            "siliconflow",
            "qwen",
        ] {
            let hits = filter_search_entries(q);
            assert!(
                hits.iter().any(|e| e.page_id == "doubao"),
                "expected query {q:?} to match voice engine page"
            );
        }

        let backup_hits = filter_search_entries("备用");
        assert!(
            backup_hits
                .iter()
                .any(|e| e.page_id == "doubao" && e.id == "asr-backup-provider")
        );
    }

    #[test]
    fn voice_command_editor_is_searchable_by_nickname_and_action() {
        for name in [
            "猫猫",
            "自定义口令",
            "小名",
            "称呼",
            "带上这段",
            "voice commands",
        ] {
            assert!(
                filter_search_entries(name).iter().any(|e| {
                    e.page_id == "accuracy" && e.subpage_tag == Some("accuracy-commands")
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn finds_local_resay_and_manual_replacements_separately() {
        for query in ["重说", "清空纠错记忆", "长期学习", "resay"] {
            assert!(
                filter_search_entries(query).iter().any(|e| {
                    e.id == "accuracy-resay" && e.page_id == "accuracy" && e.subpage_tag.is_none()
                }),
                "{query}"
            );
        }
        let repl_hits = filter_search_entries("纠错");
        assert!(repl_hits.iter().any(|e| {
            e.page_id == "accuracy" && e.subpage_tag == Some("accuracy-replacements")
        }));
    }
}
