use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

pub fn default_lock_path() -> PathBuf {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR")
        && !rt.trim().is_empty()
    {
        return PathBuf::from(rt).join("koe.lock");
    }
    PathBuf::from("/tmp/koe.lock")
}

pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;

        // SAFETY: `file.as_raw_fd()` is a valid open file descriptor held by `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Ok(None);
            }
            return Err(err);
        }

        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();

        Ok(Some(Self { _file: file }))
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn single_instance_flock_blocks_second_acquire_and_releases_on_drop() {
        assert_eq!(
            default_lock_path().file_name().and_then(|s| s.to_str()),
            Some("koe.lock")
        );

        let dir = tempdir().unwrap();
        let lock_path = dir.path().join("koe.lock");

        let guard1 = InstanceLock::try_acquire(&lock_path)
            .unwrap()
            .expect("first lock acquire should succeed");
        let second = InstanceLock::try_acquire(&lock_path).unwrap();
        assert!(second.is_none(), "second lock acquire should be blocked");

        drop(guard1);

        let guard2 = InstanceLock::try_acquire(&lock_path)
            .unwrap()
            .expect("lock should be re-acquirable after drop");
        drop(guard2);
    }
}
