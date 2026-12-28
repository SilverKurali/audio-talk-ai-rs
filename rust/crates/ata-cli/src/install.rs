use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn install_self() -> io::Result<PathBuf> {
    let home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME environment variable unset"))?;

    let target_dir = PathBuf::from(home).join(".local").join("bin");
    fs::create_dir_all(&target_dir)?;

    let exe = std::env::current_exe()?;
    let src = fs::canonicalize(&exe).unwrap_or(exe);
    let target = target_dir.join("audio-talk-ai");

    if same_path(&src, &target) {
        println!("audio-talk-ai is already installed at {}", target.display());
        print_path_note(&target_dir);
        return Ok(target);
    }

    let tmp_path = target_dir.join(format!(".audio-talk-ai.tmp.{}", std::process::id()));
    let copy_res = (|| -> io::Result<()> {
        let mut reader = File::open(&src)?;
        let mut writer = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755))?;
        fs::rename(&tmp_path, &target)?;
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    println!("Installed audio-talk-ai to {}", target.display());
    print_path_note(&target_dir);
    Ok(target)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

fn print_path_note(dir: &Path) {
    let in_path = std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|p| {
                p == dir || fs::canonicalize(&p).ok() == fs::canonicalize(dir).ok()
            })
        })
        .unwrap_or(false);
    if !in_path {
        println!(
            "Note: {} is not in PATH. Add it to your shell profile to run audio-talk-ai directly.",
            dir.display()
        );
    }
}
