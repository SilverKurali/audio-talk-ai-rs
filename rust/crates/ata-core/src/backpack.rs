//! A private, restartable box of snapshots. All operations are blocking and
//! run on the worker pool. Only explicitly added items are read. Source paths
//! are never persisted. Neither the index nor previews go into exported ZIPs.
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::File,
    io::{Read, Seek, Write},
    os::{
        fd::AsFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use rustix::{
    fs::{
        AtFlags, CWD, FileType, Mode, OFlags, RenameFlags, ResolveFlags, linkat, mkdirat, openat,
        openat2, renameat_with, statat, unlinkat,
    },
    io::Errno,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub const MAX_ITEMS: usize = 32;
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TEXT: usize = 2 * 1024 * 1024;
const INDEX_LIMIT: u64 = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Note,
    Text,
    Voice,
    Image,
    File,
    Report,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub size: u64,
    checksum: String,
}

pub enum Source {
    Note(String),
    Text(String),
    Voice(String),
    Image(Vec<u8>),
    File(PathBuf),
    Report(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u8,
    items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<Pending>,
}

// IDs in pending are exclusively uncommitted additions or removals.
// A successfully committed index retains its original v1 encoding.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    id: u64,
    ino: u64,
}

pub struct Backpack {
    root: PathBuf,
    serial: Mutex<()>,
}

fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 248
        && !s.ends_with([' ', '.'])
        && !s.starts_with([' ', '.'])
        && !s.chars().any(|c| {
            c.is_control()
                || r#"\/:*?"<>|"#.contains(c)
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn name_for(s: &str, current: &[Item]) -> Result<String, String> {
    let name = if s.starts_with('.') {
        format!("附件{s}")
    } else {
        s.to_owned()
    };
    if !safe_name(&name) {
        return Err("文件名过长或无法安全导出，请改名后重试。".into());
    }
    let (stem, ext) = name
        .rsplit_once('.')
        .map_or((name.as_str(), String::new()), |(base, ext)| {
            (base, format!(".{ext}"))
        });
    let mut result = name.clone();
    let mut suffix = 2;
    while current
        .iter()
        .any(|item| item.name.to_lowercase() == result.to_lowercase())
    {
        result = format!("{stem} ({suffix}){ext}");
        if !safe_name(&result) {
            return Err("同名文件太长，无法追加编号。".into());
        }
        suffix += 1;
    }
    Ok(result)
}

fn open_regular(dir: impl AsFd, path: &Path) -> Result<File, String> {
    // A FIFO must not park the worker thread. Reject links in any path component.
    let fd = openat2(
        dir,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| "无法打开文件，请检查权限、文件位置和符号链接。")?;
    let file = File::from(fd);
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("只能添加普通文件，暂不支持文件夹或设备。".into());
    }
    Ok(file)
}

fn bytes(dir: impl AsFd, path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let file = open_regular(dir, path)?;
    let meta = file.metadata().map_err(|_| "无法读取文件信息。")?;
    if meta.len() > max {
        return Err("材料超出剩余空间，背包最多可放 64 MiB。".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    (&file)
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取文件失败，请检查文件权限。")?;
    if bytes.len() as u64 != meta.len()
        || file.metadata().and_then(|m| m.modified()).ok() != meta.modified().ok()
    {
        return Err("读取期间文件发生变化，请重试。".into());
    }
    Ok(bytes)
}

impl Source {
    fn read(self, remaining: u64, items: &[Item]) -> Result<(Kind, String, Vec<u8>), String> {
        let (kind, title, text) = match self {
            Self::File(path) => {
                let title = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("请选用 UTF-8 文件名。")?;
                return Ok((
                    Kind::File,
                    name_for(title, items)?,
                    bytes(CWD, &path, remaining)?,
                ));
            }
            Self::Image(data) => {
                if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
                    return Err("无法读取剪贴板图片。".into());
                }
                if data.len() as u64 > remaining {
                    return Err("图片太大，背包最多可放 64 MiB。".into());
                }
                return Ok((Kind::Image, name_for("截图.png", items)?, data));
            }
            Self::Voice(text) => (Kind::Voice, "语音说明.txt", text),
            Self::Text(text) => (Kind::Text, "剪贴板.txt", text),
            Self::Note(text) => (Kind::Note, "文字说明.txt", text),
            Self::Report(text) => (Kind::Report, "问题报告.md", text),
        };
        if text.trim().is_empty() {
            return Err("没有可以放进背包的文字。".into());
        }
        if text.len() > MAX_TEXT || text.len() as u64 > remaining {
            return Err("单条文字最多 2 MiB，背包总计最多 64 MiB。".into());
        }
        Ok((kind, name_for(title, items)?, text.into_bytes()))
    }
}

fn io_error(e: std::io::Error) -> String {
    format!("无法写入本机文件，请检查权限和剩余空间。{e}")
}

/// Walk the parent chain without following links, including on first use.
/// Hold the directory open throughout the transaction. An ancestor renamed
/// after validation cannot redirect a write, rollback or cleanup.
fn directory(path: &Path, create: bool) -> Result<File, String> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let base = if path.is_absolute() { "/" } else { "." };
    let mut current = openat(CWD, base, flags, Mode::empty()).map_err(sys_error)?;
    for part in path.components() {
        if matches!(part, Component::CurDir | Component::RootDir) {
            continue;
        }
        let segment = part.as_os_str();
        let open = || openat(&current, segment, flags, Mode::empty());
        current = match open() {
            Err(Errno::NOENT) if create => {
                match mkdirat(&current, segment, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(err) => return Err(sys_error(err)),
                }
                open()
            }
            other => other,
        }
        .map_err(|_| "无法打开目录，请检查权限及路径中的符号链接。")?;
    }
    Ok(File::from(current))
}

fn sys_error(err: Errno) -> String {
    io_error(err.into())
}

fn unlink(dir: &File, name: &str) -> Result<(), String> {
    match unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(sys_error(err)),
    }
}

fn publish_error(err: Errno) -> String {
    if err == Errno::EXIST {
        "同名文件已存在，请换个文件名。".to_owned()
    } else {
        sys_error(err)
    }
}

/// All filenames passed here are single components. Publish only after
/// writing the whole file. Only the private index is replaceable.
fn publish(
    dir: &File,
    name: &OsStr,
    flags: RenameFlags,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    // A large ZIP should not leave a partial copy behind if the process
    // exits. On filesystems without O_TMPFILE keep the named fallback.
    if flags == RenameFlags::NOREPLACE
        && let Ok(fd) = openat(
            dir,
            ".",
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
    {
        let mut output = File::from(fd);
        write(&mut output)?;
        output.sync_all().map_err(io_error)?;
        match linkat(&output, "", dir, name, AtFlags::EMPTY_PATH) {
            Ok(()) => return Ok(()),
            // Some mounts allow anonymous writing but restrict publishing
            // through an empty path. Never retry a collision or rerun the writer.
            Err(Errno::PERM | Errno::ACCESS | Errno::NOENT | Errno::OPNOTSUPP | Errno::INVAL) => {
                output.rewind().map_err(io_error)?;
                return publish_named(dir, name, flags, |f| {
                    std::io::copy(&mut output, f).map(|_| ()).map_err(io_error)
                });
            }
            Err(err) => return Err(publish_error(err)),
        }
    }
    publish_named(dir, name, flags, write)
}

fn publish_named(
    dir: &File,
    name: &OsStr,
    flags: RenameFlags,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let temporary = format!(".koe-{:032x}.tmp", rand::random::<u128>());
    let mut output = File::from(
        openat(
            dir,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(sys_error)?,
    );
    let result = (|| {
        write(&mut output)?;
        output.sync_all().map_err(io_error)?;
        renameat_with(dir, temporary.as_str(), dir, name, flags).map_err(publish_error)
    })();
    if result.is_err() {
        let _ = unlink(dir, &temporary);
    }
    result
}

fn blob(id: u64) -> String {
    format!("item-{id:016x}.dat")
}

const INDEX: &str = "index.json";

/// An open private directory for one operation.
struct Storage(File);

impl Storage {
    fn open(root: &Path) -> Result<Self, String> {
        let dir = directory(root, true)?;
        if dir.metadata().map_err(io_error)?.permissions().mode() & 0o077 != 0 {
            return Err("背包目录不是私有目录，请检查本机状态目录权限。".into());
        }
        // O_PATH cannot be locked or synced. Lock the directory inode,
        // which survives index replacement and protects concurrent reopen.
        let dir = File::from(
            openat(
                &dir,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(sys_error)?,
        );
        dir.try_lock()
            .map_err(|_| "背包正在使用中或无法锁定，请稍后重试。")?;
        Ok(Self(dir))
    }

    fn identity(&self, id: u64) -> Result<Option<Pending>, String> {
        match statat(&self.0, blob(id).as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(sys_error(e)),
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile => Ok(None),
            Ok(stat) => Ok(Some(Pending {
                id,
                ino: stat.st_ino,
            })),
        }
    }

    // Recovery never enumerates a folder or trusts a filename from disk.
    // If another file took this name after interruption, leave it alone.
    fn erase(&self, pending: &[Pending]) -> Result<(), String> {
        for entry in pending {
            match self.identity(entry.id)? {
                None => continue,
                Some(current) if current == *entry => unlink(&self.0, &blob(entry.id))?,
                Some(_) => tracing::warn!("backpack copy replaced, preserving the new file"),
            }
        }
        self.0.sync_all().map_err(io_error)
    }

    // Reserve all names exclusively and persist their identities before the
    // first byte of material is written. Keep the original descriptors.
    fn reserve(&self, items: &[Item], count: usize) -> Result<(Vec<File>, Vec<Pending>), String> {
        let mut files = Vec::with_capacity(count);
        let mut pending = Vec::with_capacity(count);
        let prepare = (|| {
            for _ in 0..count {
                let id = rand::random();
                if items.iter().any(|item| item.id == id) {
                    return Err("背包编号冲突，请重试。".to_owned());
                }
                let name = blob(id);
                let file = File::from(
                    openat(
                        &self.0,
                        name.as_str(),
                        OFlags::WRONLY
                            | OFlags::CREATE
                            | OFlags::EXCL
                            | OFlags::CLOEXEC
                            | OFlags::NOFOLLOW,
                        Mode::RUSR | Mode::WUSR,
                    )
                    .map_err(sys_error)?,
                );
                let metadata = file.metadata().map_err(|e| {
                    let _ = unlink(&self.0, &name);
                    io_error(e)
                })?;
                pending.push(Pending {
                    id,
                    ino: metadata.ino(),
                });
                files.push(file);
            }
            self.save(items, &pending)
        })();
        if let Err(e) = prepare {
            self.erase(&pending)?;
            return Err(e);
        }
        Ok((files, pending))
    }

    fn discard(&self, kept: &[Item], removed: &[Item]) -> Result<(), String> {
        let mut pending = Vec::new();
        for item in removed {
            if let Some(entry) = self.identity(item.id)? {
                // A user may have replaced a private copy with another file.
                // Only delete the same inode whose contents we verified.
                if self.checked(item).is_ok() {
                    pending.push(entry);
                } else {
                    tracing::warn!("preserving a changed or unreadable backpack copy");
                }
            }
        }
        if !pending.is_empty() {
            self.save(kept, &pending)?;
            self.erase(&pending)?;
        }
        self.save(kept, &[])
    }

    fn read_index(&self) -> Result<Vec<Item>, String> {
        if matches!(
            statat(&self.0, INDEX, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        ) {
            return Ok(Vec::new());
        }
        let data = bytes(&self.0, Path::new(INDEX), INDEX_LIMIT)
            .map_err(|_| "背包清单无法读取，已保留原文件。")?;
        let invalid = "背包清单有损坏，已保留原文件。";
        let index: Index = serde_json::from_slice(&data).map_err(|_| invalid)?;
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        if index.version != 1
            || index.items.len() + index.pending.len() > MAX_ITEMS
            || index.pending.iter().any(|entry| !ids.insert(entry.id))
            || index.items.iter().any(|item| {
                !safe_name(&item.name)
                    || !ids.insert(item.id)
                    || !names.insert(item.name.to_lowercase())
                    || item.size > MAX_BYTES
                    || item.checksum.len() != 64
                    || !item.checksum.bytes().all(|b| b.is_ascii_hexdigit())
            })
            || index.items.iter().map(|i| i.size).sum::<u64>() > MAX_BYTES
        {
            return Err(invalid.into());
        }
        if !index.pending.is_empty() {
            self.erase(&index.pending)?;
            self.save(&index.items, &[])?;
        }
        Ok(index.items)
    }

    fn save(&self, items: &[Item], pending: &[Pending]) -> Result<(), String> {
        if items.is_empty() && pending.is_empty() {
            unlink(&self.0, INDEX)?;
            return self.0.sync_all().map_err(io_error);
        }
        let data = serde_json::to_vec(&Index {
            version: 1,
            items: items.to_owned(),
            pending: pending.to_owned(),
        })
        .map_err(|_| "无法生成背包清单。")?;
        publish(&self.0, OsStr::new(INDEX), RenameFlags::empty(), |f| {
            f.write_all(&data).map_err(io_error)
        })?;
        self.0.sync_all().map_err(io_error)
    }

    fn checked(&self, item: &Item) -> Result<Vec<u8>, String> {
        let err = || {
            format!(
                "「{}」的本机副本已丢失或损坏，请移除后重新添加。",
                item.name
            )
        };
        let data = bytes(&self.0, Path::new(&blob(item.id)), item.size).map_err(|_| err())?;
        if data.len() as u64 != item.size || hex::encode(Sha256::digest(&data)) != item.checksum {
            return Err(err());
        }
        Ok(data)
    }
}

impl Backpack {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            serial: Mutex::new(()),
        }
    }

    pub fn list(&self) -> Result<Vec<Item>, String> {
        let _lock = self.serial.lock().unwrap();
        Storage::open(&self.root)?.read_index()
    }

    pub fn preview(&self, id: u64) -> Result<Vec<u8>, String> {
        let _lock = self.serial.lock().unwrap();
        let storage = Storage::open(&self.root)?;
        let items = storage.read_index()?;
        storage.checked(items.iter().find(|i| i.id == id).ok_or("材料已被移除。")?)
    }

    /// Commit the list only after every source has been snapshotted. Clean up
    /// this batch's files if any one read or the final index write fails.
    pub fn add(&self, sources: Vec<Source>) -> Result<Vec<Item>, String> {
        let _lock = self.serial.lock().unwrap();
        let storage = Storage::open(&self.root)?;
        let mut items = storage.read_index()?;
        let old = items.len();
        if sources.is_empty() {
            return Err("未选择材料。".into());
        }
        if sources.len() > MAX_ITEMS - old {
            return Err("背包最多可以放入 32 项，请先移除部分材料。".into());
        }
        let (files, pending) = storage.reserve(&items, sources.len())?;
        let result = (|| {
            let mut remaining = MAX_BYTES - items.iter().map(|i| i.size).sum::<u64>();
            for ((source, mut file), entry) in sources.into_iter().zip(files).zip(&pending) {
                let (kind, name, data) = source.read(remaining, &items)?;
                file.write_all(&data).map_err(io_error)?;
                file.sync_all().map_err(io_error)?;
                let size = data.len() as u64;
                remaining -= size;
                items.push(Item {
                    id: entry.id,
                    kind,
                    name,
                    size,
                    checksum: hex::encode(Sha256::digest(&data)),
                });
            }
            for entry in &pending {
                if storage.identity(entry.id)? != Some(*entry) {
                    return Err("写入期间背包副本已变化，请重试。".to_owned());
                }
            }
            storage.save(&items, &[])
        })();
        if let Err(e) = result {
            // A directory sync can fail after the commit is visible. Only
            // roll back what the index on disk still marks as unfinished.
            storage.read_index()?;
            return Err(e);
        }
        Ok(items)
    }

    pub fn remove(&self, id: u64) -> Result<Vec<Item>, String> {
        let _lock = self.serial.lock().unwrap();
        let storage = Storage::open(&self.root)?;
        let mut items = storage.read_index()?;
        let pos = items
            .iter()
            .position(|i| i.id == id)
            .ok_or("材料已移除。")?;
        let removed = items.remove(pos);
        storage.discard(&items, &[removed])?;
        Ok(items)
    }

    pub fn clear(&self) -> Result<(), String> {
        let _lock = self.serial.lock().unwrap();
        let storage = Storage::open(&self.root)?;
        let items = storage.read_index()?;
        storage.discard(&[], &items)
    }

    pub fn export(&self, path: &Path, reviewed: &[Item]) -> Result<(), String> {
        let _lock = self.serial.lock().unwrap();
        let storage = Storage::open(&self.root)?;
        let items = storage.read_index()?;
        if items.is_empty() {
            return Err("背包还是空的。".into());
        }
        if items != reviewed {
            return Err("材料发生了变化，请确认清单后重新导出。".into());
        }
        let folder = path.parent().ok_or("请选择保存位置。")?;
        let name = path.file_name().ok_or("请选择文件名。")?;
        let folder = directory(folder, false)?;
        if statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
            return Err("同名文件已存在，请换个文件名。".into());
        }
        publish(&folder, name, RenameFlags::NOREPLACE, |file| {
            let mut archive = ZipWriter::new(file);
            let opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o600);
            for item in &items {
                let data = storage.checked(item)?;
                archive
                    .start_file(&item.name, opts)
                    .map_err(|_| "无法创建压缩包条目。")?;
                archive.write_all(&data).map_err(io_error)?;
            }
            archive
                .finish()
                .map_err(|_| "压缩包未完成，请检查磁盘空间。")?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Read,
        os::unix::fs::{PermissionsExt, symlink},
    };
    use tempfile::tempdir;
    use zip::ZipArchive;

    #[test]
    fn restart_export_retains_byte_exact_copies_and_unique_names() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("backpack");
        let original = tmp.path().join("日志.txt");
        fs::write(&original, [0, 1, 2, 250]).unwrap();
        let text = "  调用 parseToken\n\t保持缩进  ";
        let pack = Backpack::new(&root);
        let items = pack
            .add(vec![
                Source::File(original.clone()),
                Source::Text(text.into()),
                Source::Voice("复现说明".into()),
            ])
            .unwrap();
        assert_eq!(items.len(), 3);
        fs::write(&original, "新版本").unwrap();
        let latest = pack
            .add(vec![
                Source::File(original.clone()),
                Source::Report("## 实际表现\n\n崩溃".into()),
            ])
            .unwrap();
        assert_eq!(latest.len(), 5);
        assert_eq!(latest[3].name, "日志 (2).txt");
        let restored = Backpack::new(&root);
        assert_eq!(restored.list().unwrap(), latest);
        assert_eq!(restored.preview(items[1].id).unwrap(), text.as_bytes());
        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for item in fs::read_dir(&root).unwrap() {
            assert_eq!(
                item.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(
            !fs::read_to_string(root.join("index.json"))
                .unwrap()
                .contains(tmp.path().to_str().unwrap())
        );
        fs::remove_file(&original).unwrap();
        let file = tmp.path().join("交接.zip");
        restored.export(&file, &latest).unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut zip = ZipArchive::new(File::open(&file).unwrap()).unwrap();
        assert_eq!(zip.len(), 5);
        for (name, expected) in [
            ("日志.txt", &[0, 1, 2, 250][..]),
            ("日志 (2).txt", "新版本".as_bytes()),
            ("剪贴板.txt", text.as_bytes()),
            ("语音说明.txt", "复现说明".as_bytes()),
            ("问题报告.md", "## 实际表现\n\n崩溃".as_bytes()),
        ] {
            let mut data = Vec::new();
            zip.by_name(name).unwrap().read_to_end(&mut data).unwrap();
            assert_eq!(data, expected);
        }
        restored.remove(items[0].id).unwrap();
        assert_eq!(restored.list().unwrap().len(), 4);
        assert!(restored.preview(items[0].id).is_err());
        restored.clear().unwrap();
        assert!(pack.list().unwrap().is_empty());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert!(file.exists());
    }

    #[test]
    fn rejects_symlinks_and_large_or_nonregular_inputs_as_an_atomic_group() {
        let dir = tempdir().unwrap();
        let pack = Backpack::new(dir.path().join("bag"));
        let regular = dir.path().join("a");
        fs::write(&regular, "ok").unwrap();
        let link = dir.path().join("alias");
        symlink(&regular, &link).unwrap();
        let linkdir = dir.path().join("via-link");
        symlink(dir.path(), &linkdir).unwrap();
        let huge = dir.path().join("huge");
        File::create(&huge).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let one = pack.add(vec![Source::Text("keep".into())]).unwrap();
        for bad in [
            link,
            linkdir.join("a"),
            huge,
            dir.path().to_owned(),
            dir.path().join("missing"),
        ] {
            assert!(
                pack.add(vec![Source::File(regular.clone()), Source::File(bad)])
                    .is_err()
            );
            assert_eq!(pack.list().unwrap(), one);
        }
        assert!(pack.add(vec![Source::Text("  ".into())]).is_err());
        assert!(
            pack.add(vec![Source::Text("a".repeat(MAX_TEXT + 1))])
                .is_err()
        );
        assert!(pack.add(vec![Source::Image(vec![1, 2])]).is_err());
        assert!(
            pack.add(
                (0..MAX_ITEMS)
                    .map(|i| Source::Text(i.to_string()))
                    .collect()
            )
            .is_err()
        );
        assert_eq!(pack.list().unwrap(), one);
        assert_eq!(fs::read_dir(dir.path().join("bag")).unwrap().count(), 2);
    }

    #[test]
    fn export_refuses_overwrites_stale_views_and_missing_or_corrupt_blobs() {
        let dir = tempdir().unwrap();
        let pack = Backpack::new(dir.path().join("bag"));
        let dest = dir.path().join("out.zip");
        let first = pack.add(vec![Source::Voice("notes".into())]).unwrap();
        fs::write(&dest, "old").unwrap();
        assert!(pack.export(&dest, &first).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        fs::remove_file(&dest).unwrap();
        let all = pack.add(vec![Source::Text("keep".into())]).unwrap();
        assert!(pack.export(&dest, &first).is_err());
        let blob = pack.root.join(blob(first[0].id));
        fs::write(&blob, "other").unwrap();
        assert!(pack.export(&dest, &all).is_err());
        assert!(pack.preview(first[0].id).is_err());
        fs::remove_file(&blob).unwrap();
        assert!(pack.export(&dest, &all).is_err());
        assert!(!dest.exists());
        assert_eq!(pack.remove(first[0].id).unwrap().len(), 1);
    }

    #[test]
    fn storage_and_export_never_follow_directory_aliases() {
        let dir = tempdir().unwrap();
        let actual = dir.path().join("real");
        fs::create_dir(&actual).unwrap();
        let shortcut = dir.path().join("shortcut");
        symlink(&actual, &shortcut).unwrap();
        let bag = Backpack::new(shortcut.join("nested/bag"));
        assert!(bag.add(vec![Source::Note("secret".into())]).is_err());
        assert!(!actual.join("nested").exists());

        let bag = Backpack::new(dir.path().join("private/nested/bag"));
        let view = bag.add(vec![Source::Note("secret".into())]).unwrap();
        assert!(bag.export(&shortcut.join("report.zip"), &view).is_err());
        assert!(!actual.join("report.zip").exists());
        assert_eq!(bag.list().unwrap(), view);
        bag.export(&actual.join("report.zip"), &view).unwrap();
        assert!(actual.join("report.zip").is_file());
    }

    #[test]
    fn publishing_stays_in_the_open_folder_and_rechecks_collisions_at_commit() {
        let dir = tempdir().unwrap();
        let folder = dir.path().join("out");
        let other = dir.path().join("other");
        let moved = dir.path().join("moved");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&other).unwrap();
        let handle = directory(&folder, false).unwrap();
        let name = OsStr::new("report.zip");
        let result = publish(&handle, name, RenameFlags::NOREPLACE, |file| {
            file.write_all(b"new").unwrap();
            fs::rename(&folder, &moved).unwrap();
            symlink(&other, &folder).unwrap();
            fs::write(moved.join(name), "keep").unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(moved.join(name)).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        assert!(
            publish(
                &handle,
                OsStr::new("failed.zip"),
                RenameFlags::NOREPLACE,
                |f| {
                    f.write_all(b"partial").unwrap();
                    Err("simulated disk failure".into())
                }
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
    }

    #[test]
    fn a_dangling_index_blocks_add_without_touching_its_target() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("bag");
        let pack = Backpack::new(&root);
        pack.list().unwrap();
        let outside = dir.path().join("missing");
        symlink(&outside, root.join("index.json")).unwrap();
        assert!(pack.add(vec![Source::Note("no".into())]).is_err());
        assert!(root.join("index.json").is_symlink());
        assert!(!outside.exists());
    }

    #[test]
    fn interrupted_batch_recovers_only_reserved_copies() {
        let dir = tempdir().unwrap();
        let root = &dir.path().join("bag");
        let pack = Backpack::new(root);
        let previous = pack.add(vec![Source::Note("kept".into())]).unwrap();
        let index = root.join(INDEX);
        let clean = fs::read(&index).unwrap();
        let unknown = root.join(blob(72));
        fs::write(&unknown, "unrelated").unwrap();
        let staged = root.join(blob(73));
        fs::write(&staged, "partial copy").unwrap();
        let replaced = root.join(blob(74));
        fs::write(&replaced, "partial copy").unwrap();
        let mut data: serde_json::Value = serde_json::from_slice(&clean).unwrap();
        data["pending"] = serde_json::json!([
            {"id":73,"ino":staged.metadata().unwrap().ino()},
            {"id":74,"ino":replaced.metadata().unwrap().ino()},
            {"id":75,"ino":123},
        ]);
        fs::write(&index, serde_json::to_vec(&data).unwrap()).unwrap();
        fs::rename(&replaced, root.join("moved")).unwrap();
        fs::write(&replaced, "new file").unwrap();

        let restored = Backpack::new(root);
        assert_eq!(restored.list().unwrap(), previous);
        assert!(!staged.exists());
        assert_eq!(fs::read(&unknown).unwrap(), b"unrelated");
        assert_eq!(fs::read(&replaced).unwrap(), b"new file");
        assert_eq!(fs::read(&index).unwrap(), clean);
        assert_eq!(restored.preview(previous[0].id).unwrap(), b"kept");
    }

    #[test]
    fn overlapping_recovery_intent_preserves_the_whole_directory() {
        let dir = tempdir().unwrap();
        let root = &dir.path().join("bag");
        let pack = Backpack::new(root);
        let item = pack
            .add(vec![Source::Note("saved".into())])
            .unwrap()
            .remove(0);
        let file = root.join(blob(item.id));
        let extra = root.join(blob(81));
        fs::write(&extra, "other").unwrap();
        let index = root.join(INDEX);
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
        data["pending"] = serde_json::json!([
            {"id":81,"ino":extra.metadata().unwrap().ino()},
            {"id":item.id,"ino":file.metadata().unwrap().ino()},
        ]);
        let invalid = serde_json::to_vec(&data).unwrap();
        fs::write(&index, &invalid).unwrap();
        assert!(pack.list().is_err());
        assert!(pack.add(vec![Source::Voice("late".into())]).is_err());
        assert_eq!(fs::read(index).unwrap(), invalid);
        assert_eq!(fs::read(file).unwrap(), b"saved");
        assert_eq!(fs::read(extra).unwrap(), b"other");
    }

    #[test]
    fn export_exposes_no_partial_archive_when_unnamed_files_are_supported() {
        let dir = tempdir().unwrap();
        let folder = directory(dir.path(), false).unwrap();
        let supported = openat(
            &folder,
            ".",
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .is_ok();
        publish(
            &folder,
            OsStr::new("ready.zip"),
            RenameFlags::NOREPLACE,
            |f| {
                f.write_all(b"payload").unwrap();
                if supported {
                    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(fs::read(dir.path().join("ready.zip")).unwrap(), b"payload");
    }

    #[test]
    fn interrupted_clear_finishes_removals_but_preserves_foreign_links() {
        let dir = tempdir().unwrap();
        let root = &dir.path().join("bag");
        let pack = Backpack::new(root);
        let entries = pack
            .add(vec![Source::Text("one".into()), Source::Text("two".into())])
            .unwrap();
        let target = dir.path().join("other");
        fs::write(&target, "keep me").unwrap();
        let link = root.join(blob(91));
        symlink(&target, &link).unwrap();
        let storage = Storage::open(root).unwrap();
        let mut pending: Vec<_> = entries
            .iter()
            .map(|i| storage.identity(i.id).unwrap().unwrap())
            .collect();
        pending.push(Pending {
            id: 91,
            ino: fs::symlink_metadata(&link).unwrap().ino(),
        });
        storage.save(&[], &pending).unwrap();
        fs::remove_file(root.join(blob(entries[0].id))).unwrap();
        drop(storage);

        assert!(Backpack::new(root).list().unwrap().is_empty());
        assert!(link.is_symlink());
        assert_eq!(fs::read(target).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    #[test]
    fn removal_cannot_claim_an_unrelated_file_under_an_old_name() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("bag");
        let pack = Backpack::new(&root);
        let items = pack
            .add(vec![Source::Note("one".into()), Source::Note("two".into())])
            .unwrap();
        for item in &items {
            let path = root.join(blob(item.id));
            fs::rename(&path, dir.path().join(blob(item.id))).unwrap();
            fs::write(path, b"new").unwrap();
        }
        pack.remove(items[0].id).unwrap();
        pack.clear().unwrap();
        assert!(pack.list().unwrap().is_empty());
        for item in &items {
            assert_eq!(fs::read(root.join(blob(item.id))).unwrap(), b"new");
        }
    }

    #[test]
    fn recovery_never_races_an_active_writer() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("private");
        let owner = Storage::open(&root).unwrap();
        let other = Backpack::new(&root);
        assert!(other.list().is_err());
        assert!(other.add(vec![Source::Voice("second".into())]).is_err());
        drop(owner);
        assert!(other.list().unwrap().is_empty());
    }

    #[test]
    fn index_and_storage_paths_are_not_trusted() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("bag");
        let pack = Backpack::new(&root);
        let entries = pack.add(vec![Source::Text("example".into())]).unwrap();
        let index = root.join("index.json");
        let data = fs::read_to_string(&index).unwrap();
        for name in [
            "../outside.txt",
            "/etc/passwd",
            "C:\\\\Temp.txt",
            "..",
            "name:stream",
            "bad\\ntext",
        ] {
            fs::write(&index, data.replace("剪贴板.txt", name)).unwrap();
            assert!(pack.list().is_err(), "{name}");
            assert!(pack.export(&dir.path().join("out.zip"), &entries).is_err());
        }
        fs::write(&index, &data).unwrap();
        let blob = pack.root.join(blob(entries[0].id));
        let other = dir.path().join("outside");
        fs::write(&other, "example").unwrap();
        fs::remove_file(&blob).unwrap();
        symlink(&other, &blob).unwrap();
        assert!(pack.export(&dir.path().join("out.zip"), &entries).is_err());
        pack.clear().unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "example");
        let linked = dir.path().join("linked");
        symlink(&root, &linked).unwrap();
        assert!(
            Backpack::new(linked)
                .add(vec![Source::Text("test".into())])
                .is_err()
        );
    }
}
