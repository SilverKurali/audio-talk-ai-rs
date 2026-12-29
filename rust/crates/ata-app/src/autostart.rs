use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DESKTOP_ENTRY_CONTENT: &str = "\
[Desktop Entry]
Type=Application
Name=Koe
Comment=Koe Voice Input
Exec=koe --background
Icon=org.silverkurali.Koe
Terminal=false
Categories=Utility;Audio;
X-GNOME-Autostart-enabled=true
";

fn autostart_file_path_from(xdg: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(xdg) = xdg.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(xdg).join("autostart").join("koe.desktop");
    }
    if let Some(home) = home.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(home)
            .join(".config")
            .join("autostart")
            .join("koe.desktop");
    }
    PathBuf::from(".config/autostart/koe.desktop")
}

pub fn autostart_file_path() -> PathBuf {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    autostart_file_path_from(xdg.as_deref(), home.as_deref())
}

pub fn is_autostart_enabled() -> bool {
    is_autostart_enabled_at(&autostart_file_path())
}

pub fn is_autostart_enabled_at(path: &Path) -> bool {
    let Ok(contents) = fs::read_to_string(path) else {
        return false;
    };
    let mut has_header = false;
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line == "[Desktop Entry]" {
            has_header = true;
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let k = key.trim();
            let v = val.trim();
            if k.eq_ignore_ascii_case("Hidden") && v.eq_ignore_ascii_case("true") {
                return false;
            }
            if k.eq_ignore_ascii_case("X-GNOME-Autostart-enabled")
                && v.eq_ignore_ascii_case("false")
            {
                return false;
            }
        }
    }
    has_header
}

pub fn sync_autostart(enabled: bool) -> io::Result<()> {
    sync_autostart_at(&autostart_file_path(), enabled)
}

pub fn sync_autostart_at(path: &Path, enabled: bool) -> io::Result<()> {
    if !enabled {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        };
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("koe.desktop");
    let pid = std::process::id();
    let (tmp_path, mut file) = {
        let mut seq = 0u64;
        loop {
            let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
            match OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&candidate)
            {
                Ok(f) => break (candidate, f),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    seq = seq.saturating_add(1);
                }
                Err(err) => return Err(err),
            }
        }
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(DESKTOP_ENTRY_CONTENT.as_bytes())?;
        file.flush()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn sync_autostart_writes_background_desktop_entry_and_removes_on_disable() {
        let dir = tempdir().unwrap();
        let desktop_path = dir.path().join("autostart").join("koe.desktop");

        assert!(!is_autostart_enabled_at(&desktop_path));

        sync_autostart_at(&desktop_path, true).unwrap();
        assert!(desktop_path.exists());
        assert!(is_autostart_enabled_at(&desktop_path));

        let contents = std::fs::read_to_string(&desktop_path).unwrap();
        assert!(contents.contains("[Desktop Entry]"));
        assert!(contents.contains("Exec=koe --background"));
        assert!(contents.contains("Icon=org.silverkurali.Koe"));
        assert!(contents.contains("X-GNOME-Autostart-enabled=true"));

        sync_autostart_at(&desktop_path, false).unwrap();
        assert!(!desktop_path.exists());
        assert!(!is_autostart_enabled_at(&desktop_path));

        // Disabling again when already absent must succeed cleanly.
        sync_autostart_at(&desktop_path, false).unwrap();

        assert_eq!(
            autostart_file_path_from(Some("/tmp/xdg"), Some("/home/alice")),
            PathBuf::from("/tmp/xdg/autostart/koe.desktop")
        );
        assert_eq!(
            autostart_file_path_from(None, Some("/home/alice")),
            PathBuf::from("/home/alice/.config/autostart/koe.desktop")
        );
    }
}
