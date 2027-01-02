use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ata_core::{
    Config, find_config, has_encrypted_secrets, has_plaintext_secrets, key_file_path,
    load_config_raw,
};

use crate::env::{
    FedoraRelease, GNOME_EXTENSION_UUID, GnomeExtensionStatus, desktop_info,
    detect_koe_gnome_extension_with_appindicator, find_in_path, is_gnome,
    is_supported_fedora_44_45, is_wayland_session, read_host_os_release,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Required,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub severity: Severity,
    pub detail: String,
    pub notes: Vec<String>,
    pub fix: String,
}

#[derive(Debug, Clone, Default)]
pub struct DoctorReport {
    pub info: Vec<String>,
    pub checks: Vec<Check>,
}

impl DoctorReport {
    pub fn healthy(&self) -> bool {
        self.checks
            .iter()
            .all(|c| c.severity != Severity::Required || c.ok)
    }

    pub fn format_report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Koe 环境检查");
        let _ = writeln!(out, "平台：Fedora Linux 44–45 (Wayland / GNOME 50–51) / evdev");
        for line in &self.info {
            if !line.trim().is_empty() {
                let _ = writeln!(out, "{line}");
            }
        }
        let _ = writeln!(out);

        for check in &self.checks {
            let mark = if check.ok {
                "✓"
            } else if check.severity == Severity::Warning {
                "!"
            } else {
                "✗"
            };
            if check.detail.is_empty() {
                let _ = writeln!(out, "{mark} {}", check.name);
            } else {
                let _ = writeln!(out, "{mark} {}：{}", check.name, check.detail);
            }
            for note in &check.notes {
                if !note.trim().is_empty() {
                    let _ = writeln!(out, "  {note}");
                }
            }
            if !check.ok && !check.fix.is_empty() {
                let _ = writeln!(out, "  处理：{}", check.fix);
            }
        }

        let _ = writeln!(out);
        if self.healthy() {
            let _ = writeln!(out, "结果：环境正常");
        } else {
            let _ = writeln!(out, "结果：需要处理上面的项目后再启动 Koe。");
        }
        out
    }
}

pub fn run_doctor(cfg: &Config, config_path: Option<&Path>) -> DoctorReport {
    let mut report = DoctorReport::default();

    let desktop = desktop_info();
    if !desktop.is_empty() {
        report.info.push(format!("桌面环境：{desktop}"));
    }

    let host_release = read_host_os_release();
    report
        .checks
        .push(check_fedora_os_release(host_release.as_ref()));
    report.checks.push(check_wayland_gnome_session());
    report.checks.push(check_input_access());
    report.checks.push(check_recording_backend());
    report.checks.push(check_wayland_clipboard());
    report.checks.push(check_uinput(cfg.voice.auto_submit));
    report.checks.push(check_gnome_extension());
    report
        .checks
        .push(check_secret_encryption(config_path, &key_file_path()));
    report.checks.push(check_asr_config(cfg));

    report
}

fn env_detail(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| {
            let v = std::env::var(name).unwrap_or_default();
            let shown = if v.is_empty() { "<empty>" } else { v.as_str() };
            format!("{name}={shown}")
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

fn non_empty_or(val: &str) -> &str {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        "<empty>"
    } else {
        trimmed
    }
}

pub fn check_fedora_os_release(release: Option<&FedoraRelease>) -> Check {
    match release {
        Some(rel) if is_supported_fedora_44_45(rel) => {
            let detail = if rel.pretty_name.trim().is_empty() {
                format!("Fedora Linux {}", rel.version_id.trim())
            } else {
                rel.pretty_name.trim().to_string()
            };
            Check {
                name: "操作系统 (Fedora 44–45)".to_string(),
                ok: true,
                severity: Severity::Required,
                detail,
                notes: Vec::new(),
                fix: String::new(),
            }
        }
        Some(rel) => {
            let detail = if rel.pretty_name.trim().is_empty() {
                format!(
                    "不支持的系统：ID={}, VERSION_ID={}",
                    non_empty_or(&rel.id),
                    non_empty_or(&rel.version_id)
                )
            } else {
                format!(
                    "不支持的系统：{} (ID={}, VERSION_ID={})",
                    rel.pretty_name.trim(),
                    non_empty_or(&rel.id),
                    non_empty_or(&rel.version_id)
                )
            };
            Check {
                name: "操作系统 (Fedora 44–45)".to_string(),
                ok: false,
                severity: Severity::Required,
                detail,
                notes: Vec::new(),
                fix: "Koe 仅支持 Fedora Linux 44–45 (GNOME 50–51 Wayland)，不支持其他 Linux 发行版、版本或操作系统。"
                    .to_string(),
            }
        }
        None => Check {
            name: "操作系统 (Fedora 44–45)".to_string(),
            ok: false,
            severity: Severity::Required,
            detail: "无法读取 /etc/os-release".to_string(),
            notes: Vec::new(),
            fix: "请在 Fedora Linux 44 或 45 (Workstation / GNOME Wayland) 上运行 Koe。"
                .to_string(),
        },
    }
}

fn check_wayland_gnome_session() -> Check {
    let detail = env_detail(&["WAYLAND_DISPLAY", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"]);
    check_wayland_gnome_session_with(is_wayland_session(), is_gnome(), detail)
}

pub(crate) fn check_wayland_gnome_session_with(
    wayland: bool,
    gnome: bool,
    detail: String,
) -> Check {
    let ok = wayland && gnome;
    let formatted_detail = match (wayland, gnome) {
        (true, true) => detail,
        (false, false) => format!("非 Wayland 且非 GNOME 会话（{detail}）"),
        (false, true) => format!("非 Wayland 会话（{detail}）"),
        (true, false) => format!("非 GNOME 桌面会话（{detail}）"),
    };
    Check {
        name: "Wayland 与 GNOME 会话".to_string(),
        ok,
        severity: Severity::Required,
        detail: formatted_detail,
        notes: Vec::new(),
        fix: if ok {
            String::new()
        } else {
            "请在 Fedora Linux 44–45 的 GNOME on Wayland 会话中运行 Koe（不支持 X11、KDE Plasma、Sway、Hyprland 等其他会话）。"
                .to_string()
        },
    }
}

fn check_input_access() -> Check {
    let entries = match fs::read_dir("/dev/input") {
        Ok(e) => e,
        Err(err) => {
            return Check {
                name: "输入设备权限".to_string(),
                ok: false,
                severity: Severity::Required,
                detail: format!("无法读取 /dev/input：{err}"),
                notes: Vec::new(),
                fix: "确认系统存在 evdev 输入设备节点 /dev/input/event*。".to_string(),
            };
        }
    };

    let mut events = Vec::new();
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with("event"))
        {
            events.push(entry.path());
        }
    }
    events.sort();

    if events.is_empty() {
        return Check {
            name: "输入设备权限".to_string(),
            ok: false,
            severity: Severity::Required,
            detail: "没有找到 /dev/input/event*".to_string(),
            notes: Vec::new(),
            fix: "确认系统存在 evdev 输入设备。".to_string(),
        };
    }

    for dev in &events {
        if crate::hotkey::probe_readable_keyboard(dev) {
            return Check {
                name: "输入设备权限".to_string(),
                ok: true,
                severity: Severity::Required,
                detail: format!("{} 可读（键盘设备）", dev.display()),
                notes: Vec::new(),
                fix: String::new(),
            };
        }
    }

    let group_note = current_input_group_note();
    Check {
        name: "输入设备权限".to_string(),
        ok: false,
        severity: Severity::Required,
        detail: format!("未找到可读的键盘设备（/dev/input/event*）；{group_note}"),
        notes: Vec::new(),
        fix: "将当前用户加入 input 组：sudo usermod -aG input \"$USER\"，然后注销并重新登录。"
            .to_string(),
    }
}

fn current_input_group_note() -> String {
    let Ok(out) = std::process::Command::new("id").arg("-Gn").output() else {
        return "无法读取当前用户组".to_string();
    };
    if !out.status.success() {
        return "无法读取当前用户组".to_string();
    }
    let groups = String::from_utf8_lossy(&out.stdout);
    if groups.split_whitespace().any(|g| g == "input") {
        "当前用户已在 input 组，但当前登录会话可能尚未刷新".to_string()
    } else {
        "当前用户不在 input 组".to_string()
    }
}

fn check_recording_backend() -> Check {
    if let Some(p) = find_in_path("pw-record") {
        return Check {
            name: "录音后端".to_string(),
            ok: true,
            severity: Severity::Required,
            detail: format!("pw-record={}", p.display()),
            notes: Vec::new(),
            fix: String::new(),
        };
    }
    if let Some(p) = find_in_path("arecord") {
        return Check {
            name: "录音后端".to_string(),
            ok: true,
            severity: Severity::Required,
            detail: format!("arecord={}", p.display()),
            notes: vec!["建议安装 pipewire-utils 以获得原生 PipeWire 录音支持。".to_string()],
            fix: String::new(),
        };
    }
    Check {
        name: "录音后端".to_string(),
        ok: false,
        severity: Severity::Required,
        detail: "未找到 pw-record 或 arecord".to_string(),
        notes: Vec::new(),
        fix: "执行：sudo dnf install pipewire-utils（或 sudo dnf install alsa-utils）。".to_string(),
    }
}

fn check_wayland_clipboard() -> Check {
    let wl_copy = find_in_path("wl-copy");
    let wl_paste = find_in_path("wl-paste");
    match (wl_copy, wl_paste) {
        (Some(c), Some(p)) => Check {
            name: "Wayland 剪贴板".to_string(),
            ok: true,
            severity: Severity::Required,
            detail: format!("wl-copy={}, wl-paste={}", c.display(), p.display()),
            notes: Vec::new(),
            fix: String::new(),
        },
        _ => Check {
            name: "Wayland 剪贴板".to_string(),
            ok: false,
            severity: Severity::Required,
            detail: "缺少 wl-copy 或 wl-paste".to_string(),
            notes: Vec::new(),
            fix: "执行：sudo dnf install wl-clipboard".to_string(),
        },
    }
}

pub fn check_uinput(auto_submit: bool) -> Check {
    let uinput_writable = OpenOptions::new().write(true).open("/dev/uinput").is_ok();
    check_uinput_with(auto_submit, uinput_writable)
}

pub(crate) fn check_uinput_with(auto_submit: bool, uinput_writable: bool) -> Check {
    let severity = if auto_submit {
        Severity::Required
    } else {
        Severity::Warning
    };

    if uinput_writable {
        return Check {
            name: "自动上屏 (/dev/uinput)".to_string(),
            ok: true,
            severity,
            detail: "/dev/uinput 可写（GNOME Wayland Shift+Insert）".to_string(),
            notes: Vec::new(),
            fix: String::new(),
        };
    }

    let detail = if auto_submit {
        "当前用户无权写入 /dev/uinput（已开启自动上屏）".to_string()
    } else {
        "当前用户无权写入 /dev/uinput（当前为仅剪贴板模式，自动上屏暂不可用）".to_string()
    };

    Check {
        name: "自动上屏 (/dev/uinput)".to_string(),
        ok: false,
        severity,
        detail,
        notes: vec![
            "Fedora GNOME Wayland 使用 /dev/uinput 模拟 Shift+Insert 自动上屏；安装官方 RPM 会自动部署 udev 规则与模块加载配置。"
                .to_string(),
        ],
        fix: uinput_permission_fix(),
    }
}

fn uinput_permission_fix() -> String {
    "安装 Koe Fedora RPM（自动部署 /usr/lib/udev/rules.d/70-koe-uinput.rules 与 /usr/lib/modules-load.d/koe-uinput.conf），\
或手动写入 /usr/lib/udev/rules.d/70-koe-uinput.rules：\
KERNEL==\"uinput\", SUBSYSTEM==\"misc\", GROUP=\"input\", MODE=\"0660\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"，\
并在 /usr/lib/modules-load.d/koe-uinput.conf 写入 uinput；\
然后执行 sudo modprobe uinput && sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput，\
并确保当前用户已加入 input 组（sudo usermod -aG input \"$USER\" 后注销并重新登录）。"
        .to_string()
}

pub fn check_gnome_extension() -> Check {
    let (status, appindicator_enabled) = detect_koe_gnome_extension_with_appindicator();
    check_gnome_extension_status(status, appindicator_enabled)
}

pub fn check_gnome_extension_status(
    status: GnomeExtensionStatus,
    appindicator_enabled: bool,
) -> Check {
    match status {
        GnomeExtensionStatus::Enabled => Check {
            name: "GNOME 原生胶囊与顶栏扩展".to_string(),
            ok: true,
            severity: Severity::Warning,
            detail: format!("{GNOME_EXTENSION_UUID} 已启用"),
            notes: Vec::new(),
            fix: String::new(),
        },
        GnomeExtensionStatus::InstalledDisabled => {
            let mut notes =
                vec!["启用后可获得 GNOME 原生 OSD 录音胶囊与顶栏状态图标。".to_string()];
            if appindicator_enabled {
                notes.push(
                    "检测到已启用 AppIndicator 扩展（gnome-shell-extension-appindicator），当前可回退使用托盘图标。"
                        .to_string(),
                );
            }
            Check {
                name: "GNOME 原生胶囊与顶栏扩展".to_string(),
                ok: false,
                severity: Severity::Warning,
                detail: format!("{GNOME_EXTENSION_UUID} 已安装但未启用"),
                notes,
                fix: format!(
                    "执行：gnome-extensions enable {GNOME_EXTENSION_UUID}（或在 Koe 诊断页点击“一键启用 GNOME 原生扩展”）。"
                ),
            }
        }
        GnomeExtensionStatus::NotInstalled => {
            let mut notes = Vec::new();
            if appindicator_enabled {
                notes.push(
                    "检测到已启用 AppIndicator 扩展（gnome-shell-extension-appindicator），当前将回退使用托盘图标。"
                        .to_string(),
                );
            } else {
                notes.push(
                    "未检测到原生扩展；安装官方 Fedora RPM 可获得 GNOME 原生 OSD 胶囊与顶栏图标，或启用 gnome-shell-extension-appindicator 作为托盘回退。"
                        .to_string(),
                );
            }
            Check {
                name: "GNOME 原生胶囊与顶栏扩展".to_string(),
                ok: false,
                severity: Severity::Warning,
                detail: format!("未安装 {GNOME_EXTENSION_UUID}"),
                notes,
                fix: format!(
                    "通过 Fedora RPM 安装 Koe（将自动部署 /usr/share/gnome-shell/extensions/{GNOME_EXTENSION_UUID}），然后执行：gnome-extensions enable {GNOME_EXTENSION_UUID}"
                ),
            }
        }
    }
}

pub fn check_secret_encryption(config_path: Option<&Path>, key_path: &Path) -> Check {
    let resolved = config_path.map(Path::to_path_buf).or_else(find_config);
    check_secret_encryption_resolved(resolved.as_deref(), key_path, load_config_raw)
}

fn check_secret_encryption_resolved(
    resolved: Option<&Path>,
    key_path: &Path,
    loader: impl FnOnce(Option<&Path>) -> Result<Config, ata_core::ConfigError>,
) -> Check {
    let Some(display_cfg) = resolved.filter(|p| p.exists()) else {
        return Check {
            name: "密钥加密".to_string(),
            ok: true,
            severity: Severity::Warning,
            detail: "未配置密钥（无需加密）".to_string(),
            notes: Vec::new(),
            fix: String::new(),
        };
    };

    let raw = match loader(Some(display_cfg)) {
        Ok(c) => c,
        Err(err) => {
            return Check {
                name: "密钥加密".to_string(),
                ok: false,
                severity: Severity::Warning,
                detail: format!("无法读取配置文件：{err}"),
                notes: Vec::new(),
                fix: String::new(),
            };
        }
    };

    if has_plaintext_secrets(&raw) {
        return Check {
            name: "密钥加密".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: "配置文件里仍有明文密钥".to_string(),
            notes: vec![format!(
                "密钥以明文形式存在于 {}，本机其他用户或备份副本可能读取。",
                display_cfg.display()
            )],
            fix: "正常运行一次本程序即可自动把明文密钥加密为密文（enc: 前缀）。".to_string(),
        };
    }

    if has_encrypted_secrets(&raw) {
        let meta = match fs::metadata(key_path) {
            Ok(m) => m,
            Err(_) => {
                return Check {
                    name: "密钥加密".to_string(),
                    ok: false,
                    severity: Severity::Warning,
                    detail: "解密钥匙文件缺失".to_string(),
                    notes: vec![format!(
                        "配置中已有加密密钥，但解密钥匙文件 {} 不存在，密钥将无法解密。",
                        key_path.display()
                    )],
                    fix: "恢复该钥匙文件，或在 Koe 设置的「语音引擎」页面重新保存凭据。".to_string(),
                };
            }
        };
        let mode = meta.permissions().mode() & 0o777;
        if mode != 0o600 {
            return Check {
                name: "密钥加密".to_string(),
                ok: false,
                severity: Severity::Warning,
                detail: format!("钥匙文件权限 {mode:04o} 过宽"),
                notes: vec![format!(
                    "钥匙文件 {} 应仅本人可读（0600）。",
                    key_path.display()
                )],
                fix: format!("执行 chmod 600 {}", key_path.display()),
            };
        }
        return Check {
            name: "密钥加密".to_string(),
            ok: true,
            severity: Severity::Warning,
            detail: "已加密，钥匙文件权限 0600".to_string(),
            notes: Vec::new(),
            fix: String::new(),
        };
    }

    Check {
        name: "密钥加密".to_string(),
        ok: true,
        severity: Severity::Warning,
        detail: "未配置密钥（无需加密）".to_string(),
        notes: Vec::new(),
        fix: String::new(),
    }
}

fn is_loopback_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some((scheme, after_scheme)) = trimmed.split_once("://") else {
        return false;
    };
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "ws" | "wss"
    ) {
        return false;
    }
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('\\') || authority.contains('@') {
        return false;
    }
    let valid_port =
        |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok();

    if let Some(rest) = authority.strip_prefix('[') {
        let Some((v6, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        if !after_bracket.is_empty() {
            let Some(port) = after_bracket.strip_prefix(':') else {
                return false;
            };
            if !valid_port(port) {
                return false;
            }
        }
        return v6
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    }

    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port.contains(':') || !valid_port(port) {
                return false;
            }
            h
        }
        None => authority,
    };
    if host.is_empty() {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn split_command_executable(raw: &str) -> Result<String, String> {
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = raw.chars();

    while let Some(ch) = chars.next() {
        match ch {
            c if c.is_ascii_whitespace() => {
                if in_token {
                    return Ok(current);
                }
            }
            '\'' => {
                in_token = true;
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(inner);
                }
                if !closed {
                    return Err("命令中存在未闭合的单引号".to_string());
                }
            }
            '"' => {
                in_token = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => match chars.next() {
                            Some(esc @ ('"' | '\\' | '$' | '`' | '\n')) => {
                                if esc != '\n' {
                                    current.push(esc);
                                }
                            }
                            Some(other) => {
                                current.push('\\');
                                current.push(other);
                            }
                            None => {
                                return Err("命令中存在未闭合的双引号".to_string());
                            }
                        },
                        other => current.push(other),
                    }
                }
                if !closed {
                    return Err("命令中存在未闭合的双引号".to_string());
                }
            }
            '\\' => {
                in_token = true;
                match chars.next() {
                    Some('\n') => {}
                    Some(esc) => current.push(esc),
                    None => return Err("命令末尾存在悬空的反斜杠转义".to_string()),
                }
            }
            other => {
                in_token = true;
                current.push(other);
            }
        }
    }

    if in_token && !current.is_empty() {
        Ok(current)
    } else {
        Err("执行命令为空".to_string())
    }
}

fn provider_default_endpoint(provider_type: &str) -> &'static str {
    match provider_type {
        "moss" => "https://api.mosi.cn/v1/audio/transcriptions",
        "xiaomi-mimo-asr" => "https://api.xiaomimimo.com/v1/chat/completions",
        "xiaomi-mimo-asr-TokenPlan" => "https://token-plan-cn.xiaomimimo.com/v1/chat/completions",
        "dashscope-qwen-asr" => "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
        "siliconflow" => "https://api.siliconflow.cn/v1/audio/transcriptions",
        "gemini-asr" => "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        "openai-whisper" => "https://api.openai.com/v1/audio/transcriptions",
        "groq" => "https://api.groq.com/openai/v1/audio/transcriptions",
        "mistral-voxtral" => "https://api.mistral.ai/v1/audio/transcriptions",
        "deepgram" => "https://api.deepgram.com/v1/listen",
        "openai-realtime" => "wss://api.openai.com/v1/realtime?intent=transcription",
        "local-whisper" => "http://127.0.0.1:8000/v1/audio/transcriptions",
        _ => "",
    }
}

pub fn check_asr_config(cfg: &Config) -> Check {
    const CHECK_NAME: &str = "语音引擎 (ASR) 配置";
    const OPEN_PAGE_FIX: &str = "请在 Koe 窗口的「语音引擎」页面选择并补全当前引擎凭据或连接参数。";

    let Some(active) = cfg.resolve_active_asr_provider() else {
        return Check {
            name: CHECK_NAME.to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: "未配置语音引擎 (ASR) 凭据".to_string(),
            notes: Vec::new(),
            fix: "请在 Koe 窗口的「语音引擎」页面选择并配置语音引擎（豆包、讯飞、MOSS、小米 MiMo、OpenAI Whisper、本地离线服务或外部插件命令）。"
                .to_string(),
        };
    };

    let ptype = active.provider_type.trim();
    let backup_suffix = cfg
        .resolve_backup_asr_provider()
        .map(|b| format!("，备用引擎={}", b.provider_type))
        .unwrap_or_default();

    let ok_check = |detail: String| Check {
        name: CHECK_NAME.to_string(),
        ok: true,
        severity: Severity::Warning,
        detail: format!("{detail}{backup_suffix}"),
        notes: Vec::new(),
        fix: String::new(),
    };
    let warn_check = |detail: String, fix: &str| Check {
        name: CHECK_NAME.to_string(),
        ok: false,
        severity: Severity::Warning,
        detail,
        notes: Vec::new(),
        fix: fix.to_string(),
    };

    match ptype {
        "doubao" => {
            let has_api_key = !active.api_key.trim().is_empty();
            let has_pair =
                !active.app_key.trim().is_empty() && !active.access_key.trim().is_empty();
            if !has_api_key && !has_pair {
                let mut missing = Vec::new();
                if active.app_key.trim().is_empty() {
                    missing.push("app_key (火山 APP ID)");
                }
                if active.access_key.trim().is_empty() {
                    missing.push("access_key (火山 Access Token)");
                }
                return warn_check(
                    format!(
                        "豆包流式 ASR (doubao) 缺少必填字段：{}（或填写新版 api_key）",
                        missing.join(", ")
                    ),
                    "请在 Koe 窗口的「语音引擎」页面补全火山 APP ID 与 Access Token（不是 Secret Key），或填写新版单密钥 API Key。",
                );
            }
            let auth_mode = if has_api_key {
                "X-Api-Key"
            } else {
                "APP ID + Access Token"
            };
            ok_check(format!(
                "豆包流式 ASR (doubao) 已配置（鉴权={auth_mode}, resource_id={}）",
                active.resource_id.trim()
            ))
        }
        "xfyun-spark" | "xfyun-iat" => {
            let mut missing = Vec::new();
            if active.app_id.trim().is_empty() {
                missing.push("app_id");
            }
            if active.api_key.trim().is_empty() {
                missing.push("api_key");
            }
            if active.api_secret.trim().is_empty() {
                missing.push("api_secret");
            }
            if !missing.is_empty() {
                return warn_check(
                    format!("{ptype} 缺少必填字段：{}", missing.join(", ")),
                    "请在 Koe 窗口的「语音引擎」页面补全讯飞 App ID、API Key 与 API Secret。",
                );
            }
            ok_check(format!("{ptype} 已配置（HMAC-SHA256 鉴权就绪）"))
        }
        "custom-command" => {
            let raw_cmd = active.command.trim();
            if raw_cmd.is_empty() {
                return warn_check(
                    "外部插件命令 (custom-command) 未填写执行命令".to_string(),
                    "请在 Koe 窗口的「语音引擎」页面填写可执行命令路径或脚本（详见 docs/CUSTOM_ASR_PROTOCOL.md）。",
                );
            }
            let exe = match split_command_executable(raw_cmd) {
                Ok(e) => e,
                Err(err) => {
                    return warn_check(
                        format!("外部插件命令 (custom-command) 命令格式无效：{err}"),
                        OPEN_PAGE_FIX,
                    );
                }
            };
            if find_in_path(&exe).is_none() {
                return warn_check(
                    format!("外部插件命令 (custom-command) 找不到可执行文件：{exe}"),
                    "请确认命令路径存在且具备可执行权限 (chmod +x)，或位于 PATH 中。",
                );
            }
            let mode = if active.mode.trim().is_empty() {
                "wav_file"
            } else {
                active.mode.trim()
            };
            ok_check(format!(
                "外部插件命令 (custom-command) 已配置（命令={exe}, 模式={mode}）"
            ))
        }
        "moss"
        | "xiaomi-mimo-asr"
        | "xiaomi-mimo-asr-TokenPlan"
        | "dashscope-qwen-asr"
        | "siliconflow"
        | "gemini-asr"
        | "openai-whisper"
        | "groq"
        | "mistral-voxtral"
        | "deepgram"
        | "openai-realtime"
        | "local-whisper" => {
            let effective_url = if active.base_url.trim().is_empty() {
                provider_default_endpoint(ptype)
            } else {
                active.base_url.trim()
            };
            let has_key = !active.api_key.trim().is_empty();
            let loopback = is_loopback_endpoint(effective_url);
            if !has_key && !loopback && !active.allow_empty_key {
                return warn_check(
                    format!(
                        "{ptype} 缺少必填字段：api_key（非回环地址需要 API Key，或开启允许留空）"
                    ),
                    OPEN_PAGE_FIX,
                );
            }
            let auth_desc = if has_key {
                "API Key"
            } else if loopback {
                "本地回环免密钥"
            } else {
                "允许留空密钥"
            };
            ok_check(format!("{ptype} 已配置（鉴权={auth_desc}）"))
        }
        other => warn_check(
            format!("未知语音引擎类型：{other}"),
            "请在 Koe 窗口的「语音引擎」页面重新选择受支持的语音引擎。",
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use ata_core::{AsrProviderConfig, load_or_create_key_at, save_config};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn report_healthy_fails_only_on_required_checks() {
        let mut rep = DoctorReport {
            info: vec![],
            checks: vec![Check {
                name: "密钥加密".to_string(),
                ok: false,
                severity: Severity::Warning,
                detail: "明文".to_string(),
                notes: vec![],
                fix: String::new(),
            }],
        };
        assert!(rep.healthy());

        rep.checks.push(Check {
            name: "输入设备权限".to_string(),
            ok: false,
            severity: Severity::Required,
            detail: "无权限".to_string(),
            notes: vec![],
            fix: "sudo usermod -aG input $USER".to_string(),
        });
        assert!(!rep.healthy());
        let formatted = rep.format_report();
        assert!(formatted.contains("Koe 环境检查"));
        assert!(formatted.contains("Fedora Linux 44–45 (Wayland / GNOME 50–51) / evdev"));
        assert!(formatted.contains("✗ 输入设备权限"));
        assert!(formatted.contains("后再启动 Koe。"));
    }

    #[test]
    fn uinput_check_is_required_when_auto_submit_enabled_and_warning_when_disabled() {
        let req_fail = check_uinput_with(true, false);
        assert!(!req_fail.ok);
        assert_eq!(req_fail.severity, Severity::Required);
        assert!(
            req_fail.fix.contains("70-koe-uinput.rules"),
            "expected 70-koe-uinput.rules in fix, got: {}",
            req_fail.fix
        );
        assert!(req_fail.fix.contains("TAG+=\"uaccess\""));
        assert!(req_fail.fix.contains("koe-uinput.conf"));

        let warn_fail = check_uinput_with(false, false);
        assert!(!warn_fail.ok);
        assert_eq!(warn_fail.severity, Severity::Warning);
        assert!(
            warn_fail.fix.contains("70-koe-uinput.rules"),
            "expected 70-koe-uinput.rules in fix, got: {}",
            warn_fail.fix
        );

        let report_clipboard_only = DoctorReport {
            info: vec![],
            checks: vec![warn_fail],
        };
        assert!(
            report_clipboard_only.healthy(),
            "missing /dev/uinput must not fail healthy() when auto_submit is disabled"
        );

        let report_auto_submit = DoctorReport {
            info: vec![],
            checks: vec![req_fail],
        };
        assert!(
            !report_auto_submit.healthy(),
            "missing /dev/uinput must fail healthy() when auto_submit is enabled"
        );

        let req_ok = check_uinput_with(true, true);
        assert!(req_ok.ok);
        assert_eq!(req_ok.severity, Severity::Required);

        let warn_ok = check_uinput_with(false, true);
        assert!(warn_ok.ok);
        assert_eq!(warn_ok.severity, Severity::Warning);
    }

    #[test]
    fn check_asr_config_validates_moss_mimo_localhost_whisper_and_custom_command() {
        let assert_no_emoji = |chk: &Check| {
            for s in [&chk.name, &chk.detail, &chk.fix] {
                assert!(
                    !s.chars().any(|c| {
                        matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F)
                    }),
                    "doctor check must not contain emoji: {s:?}"
                );
            }
            for note in &chk.notes {
                assert!(
                    !note.chars().any(|c| {
                        matches!(c as u32, 0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F)
                    }),
                    "doctor check note must not contain emoji: {note:?}"
                );
            }
            assert!(
                !chk.fix.contains("语音与豆包 ASR") && !chk.detail.contains("语音与豆包 ASR"),
                "stale page reference in doctor check: {chk:?}"
            );
        };

        // Empty config -> warning failure pointing to 语音引擎
        let empty_cfg = Config::default();
        let chk_empty = check_asr_config(&empty_cfg);
        assert!(!chk_empty.ok);
        assert_eq!(chk_empty.severity, Severity::Warning);
        assert!(chk_empty.fix.contains("语音引擎"));
        assert_no_emoji(&chk_empty);

        // Doubao missing access_key -> flags access_key
        let mut missing_access = Config::default();
        missing_access.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            app_key: "app-123".to_string(),
            ..Default::default()
        });
        let chk_missing_access = check_asr_config(&missing_access);
        assert!(!chk_missing_access.ok);
        assert_eq!(chk_missing_access.severity, Severity::Warning);
        assert!(chk_missing_access.detail.contains("access_key"));
        assert!(chk_missing_access.fix.contains("语音引擎"));
        assert_no_emoji(&chk_missing_access);

        // Doubao legacy [voice] fallback passes
        let mut legacy_voice = Config::default();
        legacy_voice.voice.app_key = "app-legacy".to_string();
        legacy_voice.voice.access_key = "acc-legacy".to_string();
        let chk_legacy_voice = check_asr_config(&legacy_voice);
        assert!(chk_legacy_voice.ok);
        assert_no_emoji(&chk_legacy_voice);

        // Doubao single X-Api-Key auth passes
        let mut api_key_cfg = Config::default();
        api_key_cfg.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            api_key: "volc-api-key-123".to_string(),
            resource_id: "volc.seedasr.sauc.duration".to_string(),
            ..Default::default()
        });
        let chk_api_key = check_asr_config(&api_key_cfg);
        assert!(chk_api_key.ok);
        assert!(chk_api_key.detail.contains("X-Api-Key"));
        assert!(chk_api_key.detail.contains("volc.seedasr.sauc.duration"));
        assert_no_emoji(&chk_api_key);

        // MOSS: missing key on default cloud fails; present key passes; localhost empty key passes
        let mut moss_missing = Config::default();
        moss_missing.asr_providers.push(AsrProviderConfig {
            name: "moss".to_string(),
            provider_type: "moss".to_string(),
            default: true,
            ..Default::default()
        });
        let chk_moss_missing = check_asr_config(&moss_missing);
        assert!(!chk_moss_missing.ok);
        assert!(chk_moss_missing.fix.contains("语音引擎"));
        assert_no_emoji(&chk_moss_missing);

        let mut moss_key = moss_missing.clone();
        moss_key.asr_providers[0].api_key = "sk-moss".to_string();
        let chk_moss_key = check_asr_config(&moss_key);
        assert!(chk_moss_key.ok);
        assert_no_emoji(&chk_moss_key);

        let mut moss_local = moss_missing;
        moss_local.asr_providers[0].base_url = "http://127.0.0.1:8080/v1".to_string();
        let chk_moss_local = check_asr_config(&moss_local);
        assert!(chk_moss_local.ok);
        assert_no_emoji(&chk_moss_local);

        // MiMo: missing key fails; present key passes; backup failover appended
        let mut mimo_missing = Config::default();
        mimo_missing.asr_providers.push(AsrProviderConfig {
            name: "mimo".to_string(),
            provider_type: "xiaomi-mimo-asr".to_string(),
            default: true,
            ..Default::default()
        });
        let chk_mimo_missing = check_asr_config(&mimo_missing);
        assert!(!chk_mimo_missing.ok);
        assert_no_emoji(&chk_mimo_missing);

        let mut mimo_ok = mimo_missing;
        mimo_ok.asr_providers[0].api_key = "sk-mimo".to_string();
        mimo_ok.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: false,
            api_key: "vk-backup".to_string(),
            ..Default::default()
        });
        mimo_ok.voice.backup_provider = "doubao".to_string();
        let chk_mimo_ok = check_asr_config(&mimo_ok);
        assert!(chk_mimo_ok.ok);
        assert!(
            chk_mimo_ok.detail.contains("，备用引擎=doubao"),
            "expected backup suffix in detail, got: {}",
            chk_mimo_ok.detail
        );
        assert_no_emoji(&chk_mimo_ok);

        // xfyun-spark: requires app_id, api_key, api_secret
        let mut xfyun_missing = Config::default();
        xfyun_missing.asr_providers.push(AsrProviderConfig {
            name: "xfyun-spark".to_string(),
            provider_type: "xfyun-spark".to_string(),
            default: true,
            app_id: "1234".to_string(),
            api_key: "key".to_string(),
            ..Default::default()
        });
        let chk_xfyun_missing = check_asr_config(&xfyun_missing);
        assert!(!chk_xfyun_missing.ok);
        assert!(chk_xfyun_missing.detail.contains("api_secret"));
        assert_no_emoji(&chk_xfyun_missing);

        xfyun_missing.asr_providers[0].api_secret = "secret".to_string();
        let chk_xfyun_ok = check_asr_config(&xfyun_missing);
        assert!(chk_xfyun_ok.ok);
        assert_no_emoji(&chk_xfyun_ok);

        // local-whisper: empty URL defaults to loopback so empty key passes; remote requires key unless allow_empty_key
        let mut local_default = Config::default();
        local_default.asr_providers.push(AsrProviderConfig {
            name: "local-whisper".to_string(),
            provider_type: "local-whisper".to_string(),
            default: true,
            ..Default::default()
        });
        let chk_local_default = check_asr_config(&local_default);
        assert!(chk_local_default.ok, "got: {}", chk_local_default.detail);
        assert_no_emoji(&chk_local_default);

        let mut local_remote = local_default.clone();
        local_remote.asr_providers[0].base_url = "https://asr.example.com/v1".to_string();
        assert!(!check_asr_config(&local_remote).ok);
        local_remote.asr_providers[0].allow_empty_key = true;
        assert!(check_asr_config(&local_remote).ok);

        // openai-whisper: localhost and [::1] allow empty key; remote and spoofing hosts require key
        for ok_url in [
            "http://localhost:8000/v1/audio/transcriptions",
            "http://[::1]:8000/v1",
            "http://127.0.0.1:8080/v1",
        ] {
            let mut cfg = Config::default();
            cfg.asr_providers.push(AsrProviderConfig {
                name: "oai".to_string(),
                provider_type: "openai-whisper".to_string(),
                default: true,
                base_url: ok_url.to_string(),
                ..Default::default()
            });
            let chk = check_asr_config(&cfg);
            assert!(chk.ok, "expected loopback URL {ok_url} to pass, got: {}", chk.detail);
            assert_no_emoji(&chk);
        }
        for bad_url in [
            "https://api.openai.com/v1/audio/transcriptions",
            "https://localhost.evil.example/v1",
        ] {
            let mut cfg = Config::default();
            cfg.asr_providers.push(AsrProviderConfig {
                name: "oai".to_string(),
                provider_type: "openai-whisper".to_string(),
                default: true,
                base_url: bad_url.to_string(),
                ..Default::default()
            });
            assert!(!check_asr_config(&cfg).ok, "expected {bad_url} without key to fail");
        }

        // custom-command: missing command fails, missing binary fails, valid executable passes
        let mut cc_empty = Config::default();
        cc_empty.asr_providers.push(AsrProviderConfig {
            name: "plugin".to_string(),
            provider_type: "custom-command".to_string(),
            default: true,
            ..Default::default()
        });
        assert!(!check_asr_config(&cc_empty).ok);

        let mut cc_missing_bin = cc_empty.clone();
        cc_missing_bin.asr_providers[0].command =
            "definitely-nonexistent-koe-asr-bin-xyz --flag".to_string();
        assert!(!check_asr_config(&cc_missing_bin).ok);

        let mut cc_unclosed = cc_empty.clone();
        cc_unclosed.asr_providers[0].command = "\"/bin/sh".to_string();
        assert!(!check_asr_config(&cc_unclosed).ok);

        let mut cc_ok = cc_empty;
        cc_ok.asr_providers[0].command = "/bin/sh -c 'echo ok'".to_string();
        let chk_cc_ok = check_asr_config(&cc_ok);
        assert!(chk_cc_ok.ok, "expected /bin/sh to pass, got: {}", chk_cc_ok.detail);
        assert_no_emoji(&chk_cc_ok);
    }

    #[test]
    fn is_loopback_endpoint_rejects_authority_confusion_bad_ports_and_missing_scheme() {
        assert!(is_loopback_endpoint("http://127.0.0.1:8000/v1"));
        assert!(is_loopback_endpoint("http://localhost/v1"));
        assert!(is_loopback_endpoint("ws://[::1]:9000/v1"));
        assert!(is_loopback_endpoint("https://sub.localhost:8443/v1"));

        assert!(!is_loopback_endpoint(r"http://evil.com\@127.0.0.1"));
        assert!(!is_loopback_endpoint("http://user@127.0.0.1:8000/v1"));
        assert!(!is_loopback_endpoint("127.0.0.1:8000"));
        assert!(!is_loopback_endpoint("http://127.0.0.1:notaport/v1"));
        assert!(!is_loopback_endpoint("http://127.0.0.1:99999/v1"));
        assert!(!is_loopback_endpoint("http://[::1]:notaport/v1"));
        assert!(!is_loopback_endpoint("http://::1/v1"));
        assert!(!is_loopback_endpoint("ftp://127.0.0.1/v1"));
        assert!(!is_loopback_endpoint("https://localhost.evil.example/v1"));
    }

    #[test]
    fn gnome_extension_check_reports_enabled_disabled_and_missing() {
        use crate::env::{GNOME_EXTENSION_UUID, GnomeExtensionStatus};

        let enabled = check_gnome_extension_status(GnomeExtensionStatus::Enabled, false);
        assert!(enabled.ok);
        assert_eq!(enabled.severity, Severity::Warning);
        assert!(enabled.detail.contains(GNOME_EXTENSION_UUID));
        let formatted_enabled = DoctorReport {
            info: vec![],
            checks: vec![enabled],
        }
        .format_report();
        assert!(formatted_enabled.contains("✓ GNOME 原生胶囊与顶栏扩展"));

        let disabled =
            check_gnome_extension_status(GnomeExtensionStatus::InstalledDisabled, true);
        assert!(!disabled.ok);
        assert_eq!(disabled.severity, Severity::Warning);
        assert!(
            disabled
                .fix
                .contains(&format!("gnome-extensions enable {GNOME_EXTENSION_UUID}")),
            "unexpected disabled fix: {}",
            disabled.fix
        );
        assert!(
            disabled
                .notes
                .iter()
                .any(|n| n.contains("gnome-shell-extension-appindicator"))
        );
        let formatted_disabled = DoctorReport {
            info: vec![],
            checks: vec![disabled],
        }
        .format_report();
        assert!(formatted_disabled.contains("! GNOME 原生胶囊与顶栏扩展"));
        assert!(
            formatted_disabled.contains(&format!("gnome-extensions enable {GNOME_EXTENSION_UUID}"))
        );

        let missing = check_gnome_extension_status(GnomeExtensionStatus::NotInstalled, false);
        assert!(!missing.ok);
        assert_eq!(missing.severity, Severity::Warning);
        assert!(missing.detail.contains(GNOME_EXTENSION_UUID));
        assert!(missing.fix.contains("RPM"));
        assert!(
            missing
                .fix
                .contains(&format!("gnome-extensions enable {GNOME_EXTENSION_UUID}"))
        );
    }

    #[test]
    fn secret_encryption_check_flags_plaintext_and_loose_key_permissions() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        // Plaintext secret on disk -> Warning fail
        fs::write(
            &cfg_path,
            "[[asr_providers]]\nname = \"doubao\"\ntype = \"doubao\"\napp_key = \"app-plain\"\naccess_key = \"acc-plain\"\n",
        )
        .unwrap();
        let chk_plain = check_secret_encryption(Some(&cfg_path), &key_path);
        assert!(!chk_plain.ok);
        assert_eq!(chk_plain.severity, Severity::Warning);

        // Encrypted config with 0644 key -> flags chmod 600
        let _ = load_or_create_key_at(&key_path).unwrap();
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            app_key: "app-plain".to_string(),
            access_key: "acc-plain".to_string(),
            ..Default::default()
        });
        save_config(&cfg, Some(&cfg_path), Some(&key_path)).unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();

        let chk_loose = check_secret_encryption(Some(&cfg_path), &key_path);
        assert!(!chk_loose.ok);
        assert!(chk_loose.fix.contains("chmod 600"));

        // Fix permissions to 0600 -> ok
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
        let chk_good = check_secret_encryption(Some(&cfg_path), &key_path);
        assert!(chk_good.ok);
    }

    #[test]
    fn secret_encryption_check_passes_when_config_file_does_not_exist() {
        let dir = tempdir().unwrap();
        let missing_cfg = dir.path().join("does-not-exist.toml");
        let missing_key = dir.path().join("does-not-exist.key");

        let chk = check_secret_encryption(Some(&missing_cfg), &missing_key);
        assert!(chk.ok, "expected ok for missing config, got: {}", chk.detail);
        assert_eq!(chk.detail, "未配置密钥（无需加密）");
        assert!(chk.notes.is_empty());

        let chk_missing = check_secret_encryption_resolved(
            Some(&missing_cfg),
            &missing_key,
            |_| panic!("must not call load_config_raw when config file does not exist"),
        );
        assert!(chk_missing.ok);
        assert_eq!(chk_missing.detail, "未配置密钥（无需加密）");

        let chk_none = check_secret_encryption_resolved(
            None,
            &missing_key,
            |_| panic!("must not call load_config_raw when no config path resolved"),
        );
        assert!(chk_none.ok);
        assert_eq!(chk_none.detail, "未配置密钥（无需加密）");
    }

    #[test]
    fn fedora_os_check_requires_fedora_44_or_45() {
        let f44 = FedoraRelease {
            id: "fedora".to_string(),
            version_id: "44".to_string(),
            pretty_name: "Fedora Linux 44 (Workstation Edition)".to_string(),
        };
        let chk_44 = check_fedora_os_release(Some(&f44));
        assert!(chk_44.ok);
        assert_eq!(chk_44.severity, Severity::Required);
        assert!(chk_44.detail.contains("Fedora Linux 44"));

        let f43 = FedoraRelease {
            id: "fedora".to_string(),
            version_id: "43".to_string(),
            pretty_name: "Fedora Linux 43".to_string(),
        };
        let chk_43 = check_fedora_os_release(Some(&f43));
        assert!(!chk_43.ok);
        assert_eq!(chk_43.severity, Severity::Required);

        let ubuntu = FedoraRelease {
            id: "ubuntu".to_string(),
            version_id: "24.04".to_string(),
            pretty_name: "Ubuntu 24.04 LTS".to_string(),
        };
        let chk_ubuntu = check_fedora_os_release(Some(&ubuntu));
        assert!(!chk_ubuntu.ok);
        assert_eq!(chk_ubuntu.severity, Severity::Required);

        let chk_none = check_fedora_os_release(None);
        assert!(!chk_none.ok);
        assert_eq!(chk_none.severity, Severity::Required);
    }

    #[test]
    fn wayland_gnome_session_check_rejects_non_wayland_and_non_gnome() {
        let ok = check_wayland_gnome_session_with(
            true,
            true,
            "WAYLAND_DISPLAY=wayland-0 / XDG_SESSION_TYPE=wayland / XDG_CURRENT_DESKTOP=GNOME"
                .to_string(),
        );
        assert!(ok.ok);
        assert_eq!(ok.severity, Severity::Required);

        let x11_gnome = check_wayland_gnome_session_with(false, true, "X11".to_string());
        assert!(!x11_gnome.ok);
        assert_eq!(x11_gnome.severity, Severity::Required);

        let wayland_kde = check_wayland_gnome_session_with(true, false, "KDE".to_string());
        assert!(!wayland_kde.ok);
        assert_eq!(wayland_kde.severity, Severity::Required);

        let neither = check_wayland_gnome_session_with(false, false, "none".to_string());
        assert!(!neither.ok);
        assert_eq!(neither.severity, Severity::Required);
    }

    #[test]
    fn run_doctor_emits_all_9_checks() {
        let dir = tempdir().unwrap();
        let missing_cfg = dir.path().join("nonexistent.toml");
        let mut cfg = Config::default();
        cfg.voice.auto_submit = true;
        let report_auto = run_doctor(&cfg, Some(&missing_cfg));
        assert_eq!(report_auto.checks.len(), 9);
        assert_eq!(report_auto.checks[0].severity, Severity::Required);
        assert_eq!(report_auto.checks[1].severity, Severity::Required);
        assert_eq!(report_auto.checks[2].severity, Severity::Required);
        assert_eq!(report_auto.checks[3].severity, Severity::Required);
        assert_eq!(report_auto.checks[4].severity, Severity::Required);
        assert_eq!(report_auto.checks[5].severity, Severity::Required);
        assert_eq!(report_auto.checks[6].severity, Severity::Warning);
        assert_eq!(report_auto.checks[7].severity, Severity::Warning);
        assert_eq!(report_auto.checks[8].severity, Severity::Warning);

        cfg.voice.auto_submit = false;
        let report_clip = run_doctor(&cfg, Some(&missing_cfg));
        assert_eq!(report_clip.checks.len(), 9);
        assert_eq!(report_clip.checks[5].severity, Severity::Warning);
    }
}
