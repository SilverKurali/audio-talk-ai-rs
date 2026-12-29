use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ata_core::{
    Config, find_config, has_encrypted_secrets, has_plaintext_secrets, key_file_path,
    load_config_raw,
};

use crate::env::{desktop_info, find_in_path, is_gnome, is_kde_plasma, is_wayland_session};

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
        let _ = writeln!(out, "平台：Linux (Fedora Wayland) / evdev");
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
    if is_gnome() {
        report.info.push(
            "GNOME 说明：Mutter 不支持 zwlr_layer_shell_v1 与 wtype 虚拟键盘协议，悬浮胶囊会自动禁用，自动上屏将使用 /dev/uinput。"
                .to_string(),
        );
    }

    report.checks.push(check_wayland_session());
    report.checks.push(check_input_access());
    report.checks.push(check_recording_backend());
    report.checks.push(check_wayland_clipboard());
    report.checks.push(check_wayland_autotype());
    report
        .checks
        .push(check_secret_encryption(config_path, &key_file_path()));
    if cfg.voice.enabled {
        report.checks.push(check_asr_config(cfg));
    }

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

fn check_wayland_session() -> Check {
    Check {
        name: "Wayland 会话".to_string(),
        ok: is_wayland_session(),
        severity: Severity::Required,
        detail: env_detail(&["WAYLAND_DISPLAY", "XDG_SESSION_TYPE"]),
        notes: Vec::new(),
        fix: "请在 Fedora Wayland 会话（如 GNOME on Wayland）中运行本程序。".to_string(),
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
        if fs::File::open(dev).is_ok() {
            return Check {
                name: "输入设备权限".to_string(),
                ok: true,
                severity: Severity::Required,
                detail: format!("{} 可读", dev.display()),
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
        detail: format!("无法读取 /dev/input/event*；{group_note}"),
        notes: Vec::new(),
        fix: "将当前用户加入 input 组：sudo usermod -aG input $USER，然后注销并重新登录。"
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

fn check_wayland_autotype() -> Check {
    let gnome = is_gnome();
    let kde = is_kde_plasma();
    let uinput_writable = OpenOptions::new().write(true).open("/dev/uinput").is_ok();
    let wtype_path = find_in_path("wtype");

    // On GNOME (Mutter) and KDE Plasma (KWin), wtype's virtual-keyboard protocol is unsupported;
    // /dev/uinput is required for reliable auto-submit.
    if gnome || kde {
        let desktop_label = if gnome { "GNOME" } else { "KDE Plasma" };
        if uinput_writable {
            return Check {
                name: "Wayland 自动上屏".to_string(),
                ok: true,
                severity: Severity::Required,
                detail: format!("/dev/uinput 可写（{desktop_label} Wayland）"),
                notes: Vec::new(),
                fix: String::new(),
            };
        }
        return Check {
            name: "Wayland 自动上屏".to_string(),
            ok: false,
            severity: Severity::Required,
            detail: format!("检测到 {desktop_label} Wayland，且当前用户无权写入 /dev/uinput"),
            notes: vec![format!(
                "{desktop_label} 不支持 wtype 的虚拟键盘协议，必须使用 /dev/uinput 实现自动上屏。"
            )],
            fix: uinput_permission_fix(desktop_label),
        };
    }

    if let Some(p) = wtype_path {
        return Check {
            name: "Wayland 自动上屏".to_string(),
            ok: true,
            severity: Severity::Required,
            detail: format!("wtype={}", p.display()),
            notes: Vec::new(),
            fix: String::new(),
        };
    }
    if uinput_writable {
        return Check {
            name: "Wayland 自动上屏".to_string(),
            ok: true,
            severity: Severity::Required,
            detail: "/dev/uinput 可写".to_string(),
            notes: Vec::new(),
            fix: String::new(),
        };
    }
    Check {
        name: "Wayland 自动上屏".to_string(),
        ok: false,
        severity: Severity::Required,
        detail: "wtype 不可用，且当前用户不能写 /dev/uinput".to_string(),
        notes: Vec::new(),
        fix: format!(
            "wlroots 合成器可执行：sudo dnf install wtype；或配置 /dev/uinput：{}",
            uinput_permission_fix("Wayland")
        ),
    }
}

fn uinput_permission_fix(desktop: &str) -> String {
    format!(
        "{desktop} 建议使用 /dev/uinput。执行：sudo groupadd -f uinput && sudo usermod -aG uinput $USER；\
写入 /etc/udev/rules.d/70-uinput.rules：KERNEL==\"uinput\", MODE=\"0660\", GROUP=\"uinput\", OPTIONS+=\"static_node=uinput\"；\
然后执行 sudo modprobe uinput && sudo udevadm control --reload-rules && sudo udevadm trigger /dev/uinput，最后注销并重新登录。"
    )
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
                    fix: "恢复该钥匙文件，或删除配置中的对应服务商后重新填写密钥。".to_string(),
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

fn required_fields_for_provider(provider_type: &str) -> Option<&'static [&'static str]> {
    match provider_type {
        "doubao" => Some(&["app_key", "access_key"]),
        "openai-realtime"
        | "openai-whisper"
        | "xiaomi-mimo-asr"
        | "xiaomi-mimo-asr-TokenPlan" => Some(&["api_key"]),
        "xfyun-rtasr-std" => Some(&["app_id", "api_key"]),
        "xfyun-spark" | "xfyun-iat" | "xfyun-rtasr" | "xfyun-lfasr" | "xfyun-lfasr-llm"
        | "xfyun-lfasr-fast" => Some(&["app_id", "api_key", "api_secret"]),
        _ => None,
    }
}

pub fn check_asr_config(cfg: &Config) -> Check {
    let providers = cfg.resolve_asr_providers();
    if providers.is_empty() {
        return Check {
            name: "ASR 配置".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: "未配置任何 ASR 服务商".to_string(),
            notes: Vec::new(),
            fix: "在 TUI、WebUI 或 config.toml 中添加至少一个 [[asr_providers]] 配置。".to_string(),
        };
    }

    let active = providers
        .iter()
        .find(|p| p.default)
        .unwrap_or(&providers[0]);

    let Some(required) = required_fields_for_provider(&active.provider_type) else {
        return Check {
            name: "ASR 配置".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: format!(
                "默认服务商 {} 使用了未知类型：{}",
                active.name, active.provider_type
            ),
            notes: Vec::new(),
            fix: "请在 TUI、WebUI 或 config.toml 中将 type 修改为支持的 ASR 服务商类型。"
                .to_string(),
        };
    };

    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|key| active.get(key).trim().is_empty())
        .collect();

    if !missing.is_empty() {
        return Check {
            name: "ASR 配置".to_string(),
            ok: false,
            severity: Severity::Warning,
            detail: format!(
                "默认服务商 {} ({}) 缺少必填字段：{}",
                active.name,
                active.provider_type,
                missing.join(", ")
            ),
            notes: Vec::new(),
            fix: "请在 TUI、WebUI 或 config.toml 中补全对应凭据字段。".to_string(),
        };
    }

    Check {
        name: "ASR 配置".to_string(),
        ok: true,
        severity: Severity::Warning,
        detail: format!("默认服务商：{} ({})", active.name, active.provider_type),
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
        assert!(formatted.contains("Fedora Wayland"));
        assert!(formatted.contains("✗ 输入设备权限"));
        assert!(formatted.contains("后再启动 Koe。"));
    }

    #[test]
    fn asr_check_validates_required_fields_for_all_12_types() {
        let all_12 = [
            ("doubao", &["app_key", "access_key"][..]),
            ("openai-realtime", &["api_key"]),
            ("openai-whisper", &["api_key"]),
            ("xiaomi-mimo-asr", &["api_key"]),
            ("xiaomi-mimo-asr-TokenPlan", &["api_key"]),
            ("xfyun-rtasr-std", &["app_id", "api_key"]),
            ("xfyun-spark", &["app_id", "api_key", "api_secret"]),
            ("xfyun-iat", &["app_id", "api_key", "api_secret"]),
            ("xfyun-rtasr", &["app_id", "api_key", "api_secret"]),
            ("xfyun-lfasr", &["app_id", "api_key", "api_secret"]),
            ("xfyun-lfasr-llm", &["app_id", "api_key", "api_secret"]),
            ("xfyun-lfasr-fast", &["app_id", "api_key", "api_secret"]),
        ];

        for (ptype, required_keys) in all_12 {
            let mut cfg = Config::default();
            cfg.asr_providers.push(AsrProviderConfig {
                name: ptype.to_string(),
                provider_type: ptype.to_string(),
                default: true,
                ..Default::default()
            });
            let chk = check_asr_config(&cfg);
            assert!(!chk.ok, "expected failure for empty {ptype}");

            for k in required_keys {
                cfg.asr_providers[0].set(k, "val".to_string());
            }
            let chk_ok = check_asr_config(&cfg);
            assert!(
                chk_ok.ok,
                "expected pass for populated {ptype}: {}",
                chk_ok.detail
            );
        }
    }

    #[test]
    fn secret_encryption_check_flags_plaintext_and_loose_key_permissions() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");

        // Plaintext secret on disk -> Warning fail
        fs::write(
            &cfg_path,
            "[[asr_providers]]\nname = \"oai\"\ntype = \"openai-whisper\"\napi_key = \"sk-plain\"\n",
        )
        .unwrap();
        let chk_plain = check_secret_encryption(Some(&cfg_path), &key_path);
        assert!(!chk_plain.ok);
        assert_eq!(chk_plain.severity, Severity::Warning);

        // Encrypted config with 0644 key -> flags chmod 600
        let _ = load_or_create_key_at(&key_path).unwrap();
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "oai".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-plain".to_string(),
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
    fn asr_check_flags_unknown_provider_type() {
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "typo".to_string(),
            provider_type: "doubao-typo".to_string(),
            default: true,
            ..Default::default()
        });
        let chk = check_asr_config(&cfg);
        assert!(
            !chk.ok,
            "unknown provider_type must fail check instead of silently passing"
        );
        assert_eq!(chk.severity, Severity::Warning);
        assert!(chk.detail.contains("doubao-typo"));
    }
}
