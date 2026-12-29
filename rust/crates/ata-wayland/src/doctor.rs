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
                    fix: "恢复该钥匙文件，或在 Koe 设置中重新保存豆包 ASR 凭据。".to_string(),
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

pub fn check_asr_config(cfg: &Config) -> Check {
    let Some(doubao) = cfg.resolve_doubao_provider() else {
        return Check {
            name: "豆包流式 ASR 配置".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: "未配置豆包流式 ASR (doubao) 凭据".to_string(),
            notes: Vec::new(),
            fix: "请在 Koe 窗口的“语音与豆包 ASR”页面填写火山 APP ID + Access Token（或新版单密钥 API Key），2.0 小时版 Resource ID 为 volc.seedasr.sauc.duration。"
                .to_string(),
        };
    };

    let has_api_key = !doubao.api_key.trim().is_empty();
    let has_pair = !doubao.app_key.trim().is_empty() && !doubao.access_key.trim().is_empty();

    if !has_api_key && !has_pair {
        let mut missing = Vec::new();
        if doubao.app_key.trim().is_empty() {
            missing.push("app_key (火山 APP ID)");
        }
        if doubao.access_key.trim().is_empty() {
            missing.push("access_key (火山 Access Token)");
        }
        return Check {
            name: "豆包流式 ASR 配置".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: format!(
                "豆包流式 ASR (doubao) 缺少必填字段：{}（或填写新版 api_key）",
                missing.join(", ")
            ),
            notes: Vec::new(),
            fix: "请在 Koe 窗口的“语音与豆包 ASR”页面补全火山 APP ID 与 Access Token（不是 Secret Key），或填写新版单密钥 API Key。"
                .to_string(),
        };
    }

    let auth_mode = if has_api_key {
        "X-Api-Key"
    } else {
        "APP ID + Access Token"
    };
    let resource_id = doubao.resource_id.trim();
    Check {
        name: "豆包流式 ASR 配置".to_string(),
        ok: true,
        severity: Severity::Warning,
        detail: format!("豆包流式 ASR (doubao) 已配置（鉴权={auth_mode}, resource_id={resource_id}）"),
        notes: Vec::new(),
        fix: String::new(),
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
    fn asr_check_validates_doubao_credentials_only() {
        // Empty config -> warning failure
        let empty_cfg = Config::default();
        let chk_empty = check_asr_config(&empty_cfg);
        assert!(!chk_empty.ok);
        assert_eq!(chk_empty.severity, Severity::Warning);

        // Legacy non-Doubao entry only -> still fails Doubao check
        let mut legacy_only = Config::default();
        legacy_only.asr_providers.push(AsrProviderConfig {
            name: "legacy-oai".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-legacy".to_string(),
            ..Default::default()
        });
        let chk_legacy_only = check_asr_config(&legacy_only);
        assert!(!chk_legacy_only.ok);
        assert_eq!(chk_legacy_only.severity, Severity::Warning);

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

        // Doubao missing app_key -> flags app_key
        let mut missing_app = Config::default();
        missing_app.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: true,
            access_key: "acc-456".to_string(),
            ..Default::default()
        });
        let chk_missing_app = check_asr_config(&missing_app);
        assert!(!chk_missing_app.ok);
        assert_eq!(chk_missing_app.severity, Severity::Warning);
        assert!(chk_missing_app.detail.contains("app_key"));

        // Valid Doubao credentials pass even when a legacy non-Doubao entry exists as default=true
        let mut mixed = Config::default();
        mixed.asr_providers.push(AsrProviderConfig {
            name: "legacy-oai".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-legacy".to_string(),
            ..Default::default()
        });
        mixed.asr_providers.push(AsrProviderConfig {
            name: "doubao".to_string(),
            provider_type: "doubao".to_string(),
            default: false,
            app_key: "app-123".to_string(),
            access_key: "acc-456".to_string(),
            ..Default::default()
        });
        let chk_mixed = check_asr_config(&mixed);
        assert!(
            chk_mixed.ok,
            "expected valid Doubao credentials to pass alongside legacy entry, got: {}",
            chk_mixed.detail
        );
        assert_eq!(chk_mixed.severity, Severity::Warning);

        // Legacy [voice] app_key/access_key fallback resolves via resolve_doubao_provider()
        let mut legacy_voice = Config::default();
        legacy_voice.voice.app_key = "app-legacy".to_string();
        legacy_voice.voice.access_key = "acc-legacy".to_string();
        let chk_legacy_voice = check_asr_config(&legacy_voice);
        assert!(chk_legacy_voice.ok);
        assert_eq!(chk_legacy_voice.severity, Severity::Warning);

        // New console single X-Api-Key auth passes without app_key/access_key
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
