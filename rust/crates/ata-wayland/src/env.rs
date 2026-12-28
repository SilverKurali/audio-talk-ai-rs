use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn is_wayland_session() -> bool {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    !wayland_display.trim().is_empty() || session_type.trim().eq_ignore_ascii_case("wayland")
}

pub fn is_kde_plasma() -> bool {
    let xdg = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = std::env::var("DESKTOP_SESSION").unwrap_or_default();
    let kde_ver = std::env::var("KDE_SESSION_VERSION").unwrap_or_default();
    detect_kde(&xdg, &session, &kde_ver)
}

pub fn is_gnome() -> bool {
    let xdg = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = std::env::var("DESKTOP_SESSION").unwrap_or_default();
    detect_gnome(&xdg, &session)
}

pub fn desktop_info() -> String {
    let mut parts = Vec::new();
    for key in ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION", "KDE_SESSION_VERSION"] {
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

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

pub(crate) fn detect_kde(xdg_desktop: &str, session: &str, kde_ver: &str) -> bool {
    let combined = format!("{xdg_desktop} {session}").to_ascii_lowercase();
    combined.contains("kde") || combined.contains("plasma") || !kde_ver.trim().is_empty()
}

pub(crate) fn detect_gnome(xdg_desktop: &str, session: &str) -> bool {
    let combined = format!("{xdg_desktop} {session}").to_ascii_lowercase();
    combined.contains("gnome")
}

#[cfg(test)]
mod tests {
    use super::{detect_gnome, detect_kde};

    #[test]
    fn desktop_detectors_match_gnome_and_kde_strings() {
        assert!(detect_gnome("GNOME", "gnome"));
        assert!(detect_gnome("fedora:GNOME", ""));
        assert!(!detect_gnome("sway", "sway"));
        assert!(detect_kde("KDE", "", ""));
        assert!(detect_kde("plasma", "", ""));
        assert!(detect_kde("", "", "6"));
        assert!(!detect_kde("GNOME", "gnome", ""));
    }
}
