use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const GNOME_EXTENSION_UUID: &str = "koe@silverkurali.org";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FedoraRelease {
    pub id: String,
    pub version_id: String,
    pub pretty_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GnomeExtensionStatus {
    Enabled,
    InstalledDisabled,
    NotInstalled,
}

pub fn parse_os_release(contents: &str) -> FedoraRelease {
    let mut rel = FedoraRelease::default();
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let value = unquote_os_release_value(val);
        match key.trim() {
            "ID" => rel.id = value,
            "VERSION_ID" => rel.version_id = value,
            "PRETTY_NAME" => rel.pretty_name = value,
            _ => {}
        }
    }
    rel
}

fn unquote_os_release_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn read_host_os_release() -> Option<FedoraRelease> {
    let contents = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    Some(parse_os_release(&contents))
}

pub fn is_supported_fedora_44_45(rel: &FedoraRelease) -> bool {
    rel.id.trim().eq_ignore_ascii_case("fedora") && matches!(rel.version_id.trim(), "44" | "45")
}

pub fn is_wayland_session() -> bool {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    detect_wayland_session(&wayland_display, &session_type)
}

pub fn is_gnome() -> bool {
    let xdg = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = std::env::var("DESKTOP_SESSION").unwrap_or_default();
    detect_gnome(&xdg, &session)
}

pub fn desktop_info() -> String {
    let mut parts = Vec::new();
    for key in ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                parts.push(format!("{key}={trimmed}"));
            }
        }
    }
    parts.join(" / ")
}

pub fn find_in_path(bin: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        return is_executable(&p).then_some(p);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub fn classify_gnome_extension(installed: bool, enabled_list: &str) -> GnomeExtensionStatus {
    if !installed {
        return GnomeExtensionStatus::NotInstalled;
    }
    if enabled_list_contains(enabled_list, GNOME_EXTENSION_UUID) {
        GnomeExtensionStatus::Enabled
    } else {
        GnomeExtensionStatus::InstalledDisabled
    }
}

pub fn detect_koe_gnome_extension() -> GnomeExtensionStatus {
    let (status, _) = detect_koe_gnome_extension_with_appindicator();
    status
}

pub(crate) fn detect_koe_gnome_extension_with_appindicator() -> (GnomeExtensionStatus, bool) {
    let installed = is_koe_gnome_extension_installed();
    let enabled_list = read_gnome_enabled_extensions();
    let status = classify_gnome_extension(installed, &enabled_list);
    let appindicator_enabled = is_appindicator_enabled_in_list(&enabled_list);
    (status, appindicator_enabled)
}

pub fn enable_koe_gnome_extension() -> io::Result<()> {
    let output = Command::new("gnome-extensions")
        .args(["enable", GNOME_EXTENSION_UUID])
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let msg = if stderr.is_empty() {
            format!(
                "gnome-extensions enable {GNOME_EXTENSION_UUID} exited with status {}",
                output.status
            )
        } else {
            stderr
        };
        Err(io::Error::other(msg))
    }
}

fn is_koe_gnome_extension_installed() -> bool {
    let system_dir = Path::new("/usr/share/gnome-shell/extensions").join(GNOME_EXTENSION_UUID);
    if system_dir.is_dir() {
        return true;
    }
    if let Some(home) = std::env::var_os("HOME") {
        let user_dir = PathBuf::from(home)
            .join(".local/share/gnome-shell/extensions")
            .join(GNOME_EXTENSION_UUID);
        if user_dir.is_dir() {
            return true;
        }
    }
    false
}

fn read_gnome_enabled_extensions() -> String {
    let Ok(output) = Command::new("gsettings")
        .args(["get", "org.gnome.shell", "enabled-extensions"])
        .output()
    else {
        return String::new();
    };
    if !output.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn enabled_list_contains(enabled_list: &str, uuid: &str) -> bool {
    enabled_list
        .split(|c: char| matches!(c, '[' | ']' | ',' | '\'' | '"') || c.is_whitespace())
        .any(|token| token == uuid)
}

pub(crate) fn is_appindicator_enabled_in_list(enabled_list: &str) -> bool {
    enabled_list_contains(enabled_list, "appindicatorsupport@rgcjonas.gmail.com")
        || enabled_list_contains(enabled_list, "ubuntu-appindicators@ubuntu.com")
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

pub(crate) fn detect_wayland_session(wayland_display: &str, session_type: &str) -> bool {
    !wayland_display.trim().is_empty() || session_type.trim().eq_ignore_ascii_case("wayland")
}

pub(crate) fn detect_gnome(xdg_desktop: &str, session: &str) -> bool {
    let combined = format!("{xdg_desktop} {session}").to_ascii_lowercase();
    combined.contains("gnome")
}

#[cfg(test)]
mod tests {
    use super::{
        GNOME_EXTENSION_UUID, GnomeExtensionStatus, classify_gnome_extension, detect_gnome,
        is_supported_fedora_44_45, parse_os_release,
    };

    #[test]
    fn desktop_detectors_match_gnome_strings() {
        assert!(detect_gnome("GNOME", "gnome"));
        assert!(detect_gnome("fedora:GNOME", ""));
        assert!(!detect_gnome("sway", "sway"));
        assert!(!detect_gnome("KDE", "plasma"));
    }

    #[test]
    fn parse_os_release_accepts_only_fedora_44_and_45() {
        let f44_unquoted = parse_os_release(
            "# Fedora 44\nNAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=44\nPRETTY_NAME=\"Fedora Linux 44 (Workstation Edition)\"\n",
        );
        assert_eq!(f44_unquoted.id, "fedora");
        assert_eq!(f44_unquoted.version_id, "44");
        assert_eq!(
            f44_unquoted.pretty_name,
            "Fedora Linux 44 (Workstation Edition)"
        );
        assert!(is_supported_fedora_44_45(&f44_unquoted));

        let f45_quoted = parse_os_release(
            "ID=\"fedora\"\nVERSION_ID=\"45\"\nPRETTY_NAME=\"Fedora Linux 45 (Workstation Edition)\"\n",
        );
        assert_eq!(f45_quoted.id, "fedora");
        assert_eq!(f45_quoted.version_id, "45");
        assert!(is_supported_fedora_44_45(&f45_quoted));

        let f44_single_quoted = parse_os_release("ID='fedora'\nVERSION_ID='44'\n");
        assert!(is_supported_fedora_44_45(&f44_single_quoted));

        let f43 = parse_os_release("ID=fedora\nVERSION_ID=43\nPRETTY_NAME=\"Fedora Linux 43\"\n");
        assert!(!is_supported_fedora_44_45(&f43));

        let f46 = parse_os_release("ID=fedora\nVERSION_ID=46\nPRETTY_NAME=\"Fedora Linux 46\"\n");
        assert!(!is_supported_fedora_44_45(&f46));

        let ubuntu = parse_os_release(
            "ID=ubuntu\nVERSION_ID=\"24.04\"\nPRETTY_NAME=\"Ubuntu 24.04.2 LTS\"\n",
        );
        assert!(!is_supported_fedora_44_45(&ubuntu));

        let arch = parse_os_release("ID=arch\nPRETTY_NAME=\"Arch Linux\"\n");
        assert!(!is_supported_fedora_44_45(&arch));
    }

    #[test]
    fn classify_gnome_extension_distinguishes_enabled_disabled_and_missing() {
        assert_eq!(
            classify_gnome_extension(false, &format!("['{GNOME_EXTENSION_UUID}']")),
            GnomeExtensionStatus::NotInstalled
        );
        assert_eq!(
            classify_gnome_extension(true, "@as []"),
            GnomeExtensionStatus::InstalledDisabled
        );
        assert_eq!(
            classify_gnome_extension(true, "['fake-koe@silverkurali.org']"),
            GnomeExtensionStatus::InstalledDisabled
        );
        assert_eq!(
            classify_gnome_extension(
                true,
                &format!("['appindicatorsupport@rgcjonas.gmail.com', '{GNOME_EXTENSION_UUID}']"),
            ),
            GnomeExtensionStatus::Enabled
        );
    }
}
