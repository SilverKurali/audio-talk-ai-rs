use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use serde::{Deserialize, Serialize};

const FRAME_INPUT: u8 = b'i';
const FRAME_RESIZE: u8 = b'w';
pub(crate) const FRAME_DETACH_ALL: u8 = b'D';
const MAX_FRAME_LEN: usize = 1 << 20;
const MAX_HISTORY_BYTES: usize = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub pwd: String,
    #[serde(default)]
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub sock: PathBuf,
    pub meta: SessionMeta,
}

impl SessionInfo {
    pub fn display_line(&self) -> String {
        let name = if self.meta.name.is_empty() {
            self.sock
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("session")
                .to_string()
        } else {
            self.meta.name.clone()
        };
        let pwd = if self.meta.pwd.is_empty() {
            "-"
        } else {
            self.meta.pwd.as_str()
        };
        let cmd = if self.meta.command.is_empty() {
            name
        } else {
            self.meta.command.join(" ")
        };
        format!("{}\t{:<56}\t{}", self.sock.display(), pwd, cmd)
    }
}

pub fn session_dir() -> io::Result<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg).join("koe"));
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME environment variable unset"))?;
    Ok(PathBuf::from(home).join(".local").join("state").join("koe"))
}

pub fn meta_path(sock: &Path) -> PathBuf {
    let mut s = sock.as_os_str().to_string_lossy().into_owned();
    if let Some(stem) = s.strip_suffix(".sock") {
        s = format!("{stem}.json");
    } else {
        s.push_str(".json");
    }
    PathBuf::from(s)
}

pub fn pid_path(sock: &Path) -> PathBuf {
    let mut s = sock.as_os_str().to_os_string();
    s.push(".pid");
    PathBuf::from(s)
}

pub fn write_meta(sock: &Path, meta: &mut SessionMeta) -> io::Result<()> {
    if meta.pwd.is_empty() {
        meta.pwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
    }
    if meta.started_at.is_empty() {
        meta.started_at = Utc::now().to_rfc3339();
    }
    let encoded = serde_json::to_vec_pretty(meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let path = meta_path(sock);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    f.write_all(&encoded)?;
    f.flush()?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

pub fn read_meta(sock: &Path) -> SessionMeta {
    let fallback_name = sock
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string();
    let Ok(bytes) = fs::read(meta_path(sock)) else {
        return SessionMeta {
            name: fallback_name,
            ..Default::default()
        };
    };
    serde_json::from_slice::<SessionMeta>(&bytes).unwrap_or_else(|_| SessionMeta {
        name: fallback_name,
        ..Default::default()
    })
}

pub fn is_socket(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.file_type().is_socket())
        .unwrap_or(false)
}

pub fn session_reachable(sock: &Path) -> bool {
    UnixStream::connect(sock).is_ok()
}

pub fn remove_session_files(sock: &Path) {
    let _ = fs::remove_file(sock);
    let _ = fs::remove_file(meta_path(sock));
    let _ = fs::remove_file(pid_path(sock));
}

pub fn list_sessions_in(dir: &Path) -> io::Result<Vec<SessionInfo>> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };

    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.ends_with(".sock") {
            continue;
        }
        let path = entry.path();
        if !is_socket(&path) {
            continue;
        }
        if !session_reachable(&path) {
            remove_session_files(&path);
            continue;
        }
        sessions.push(SessionInfo {
            meta: read_meta(&path),
            sock: path,
        });
    }
    sessions.sort_by(|a, b| a.sock.cmp(&b.sock));
    Ok(sessions)
}

pub fn all_sessions() -> io::Result<Vec<SessionInfo>> {
    list_sessions_in(&session_dir()?)
}

pub fn unique_socket_path(dir: &Path, base: &str) -> PathBuf {
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base_clean = cleaned.trim_matches('-');
    let prefix = if base_clean.is_empty() {
        "session"
    } else {
        base_clean
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for i in 0u32.. {
        let name = if i == 0 {
            format!("{prefix}-{nanos}-{pid}.sock")
        } else {
            format!("{prefix}-{nanos}-{pid}-{i}.sock")
        };
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
    }
    unreachable!()
}

pub fn detach_session(sock: &Path) -> io::Result<()> {
    match UnixStream::connect(sock) {
        Ok(mut stream) => write_frame(&mut stream, FRAME_DETACH_ALL, &[]),
        Err(err) => {
            remove_session_files(sock);
            Err(err)
        }
    }
}

pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
    unsafe { libc::kill(pid, 0) == 0 }
}

pub fn terminate_pid(pid: i32) {
    if pid > 0 {
        // SAFETY: sending SIGTERM to a recorded session server PID.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

pub const DEFAULT_INTERCEPT_B_DETACH: bool = false;

struct ServerShared {
    next_client_id: u64,
    clients: Vec<(u64, UnixStream)>,
    history: Vec<u8>,
}

impl ServerShared {
    fn new() -> Self {
        Self {
            next_client_id: 1,
            clients: Vec::new(),
            history: Vec::new(),
        }
    }

    fn add_client(&mut self, stream: UnixStream) -> u64 {
        let id = self.next_client_id;
        self.next_client_id = self.next_client_id.saturating_add(1);
        self.clients.push((id, stream));
        id
    }

    fn remove_client(&mut self, id: u64) {
        self.clients.retain(|(cid, _)| *cid != id);
    }

    fn append_history(&mut self, data: &[u8]) {
        self.history.extend_from_slice(data);
        if self.history.len() > MAX_HISTORY_BYTES {
            let drain = self.history.len() - MAX_HISTORY_BYTES;
            self.history.drain(..drain);
        }
    }

    fn close_all(&mut self) {
        for (_, client) in self.clients.drain(..) {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn open_pty_cloexec() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master_raw: libc::c_int = -1;
    let mut slave_raw: libc::c_int = -1;
    // SAFETY: valid out-pointers for `openpty`; null termios/winsize uses system defaults.
    let rc = unsafe {
        libc::openpty(
            &mut master_raw,
            &mut slave_raw,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openpty` succeeded and returned newly allocated unique file descriptors.
    let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
    // SAFETY: `openpty` succeeded and returned newly allocated unique file descriptors.
    let slave_fd = unsafe { OwnedFd::from_raw_fd(slave_raw) };

    for fd in [master_fd.as_raw_fd(), slave_fd.as_raw_fd()] {
        // SAFETY: `fd` is an open file descriptor owned by this process; setting `FD_CLOEXEC`
        // prevents leaking `master_fd` and the raw `slave_fd` across `exec`.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }

    Ok((master_fd, slave_fd))
}

#[allow(dead_code)]
pub fn run_server(sock: &Path, cmd_args: &[String]) -> io::Result<()> {
    run_server_with_shutdown(sock, cmd_args, Arc::new(AtomicBool::new(false)))
}

pub fn run_server_with_shutdown(
    sock: &Path,
    cmd_args: &[String],
    shutdown: Arc<AtomicBool>,
) -> io::Result<()> {
    let shared = Arc::new(Mutex::new(ServerShared::new()));
    run_server_inner(sock, cmd_args, shutdown, shared)
}

fn run_server_inner(
    sock: &Path,
    cmd_args: &[String],
    shutdown: Arc<AtomicBool>,
    shared: Arc<Mutex<ServerShared>>,
) -> io::Result<()> {
    if cmd_args.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session: no command specified",
        ));
    }
    if let Some(parent) = sock.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let _ = fs::remove_file(sock);

    let listener = UnixListener::bind(sock)?;
    listener.set_nonblocking(true)?;

    let (master_fd, slave_fd) = open_pty_cloexec()?;
    let stdin_fd = slave_fd.try_clone()?;
    let stdout_fd = slave_fd.try_clone()?;

    let mut cmd = Command::new(&cmd_args[0]);
    cmd.args(&cmd_args[1..])
        .env("KOE_SOCK", sock)
        .stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::from(slave_fd));

    // SAFETY: `setsid` and `ioctl(0, TIOCSCTTY, 0)` are async-signal-safe in the forked child.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn()?;
    let master_file = File::from(master_fd);
    let master_writer = Arc::new(Mutex::new(master_file.try_clone()?));
    let running = Arc::new(AtomicBool::new(true));

    // Thread reading PTY master output and broadcasting to all connected clients.
    {
        let mut reader = master_file;
        let shared_b = Arc::clone(&shared);
        let running_b = Arc::clone(&running);
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        let mut guard = shared_b.lock().unwrap_or_else(|e| e.into_inner());
                        guard.append_history(chunk);
                        guard
                            .clients
                            .retain_mut(|(_, c)| c.write_all(chunk).is_ok());
                    }
                }
            }
            running_b.store(false, Ordering::SeqCst);
            let mut guard = shared_b.lock().unwrap_or_else(|e| e.into_inner());
            guard.close_all();
        });
    }

    // Accept loop (non-blocking with short sleep so child exit or shutdown terminates promptly).
    let mut child_exited = false;
    while running.load(Ordering::SeqCst) && !shutdown.load(Ordering::SeqCst) {
        if let Ok(Some(_)) = child.try_wait() {
            child_exited = true;
            running.store(false, Ordering::SeqCst);
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let client_id = if let Ok(writer_clone) = stream.try_clone() {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if !guard.history.is_empty() {
                        let _ = stream.write_all(&guard.history);
                    }
                    Some(guard.add_client(writer_clone))
                } else {
                    None
                };

                let master_w = Arc::clone(&master_writer);
                let shared_c = Arc::clone(&shared);
                thread::spawn(move || {
                    while let Ok((typ, payload)) = read_frame(&mut stream) {
                        match typ {
                            FRAME_INPUT => {
                                if let Ok(mut mf) = master_w.lock() {
                                    let _ = mf.write_all(&payload);
                                }
                            }
                            FRAME_RESIZE => {
                                if payload.len() == 8 {
                                    let rows = u32::from_be_bytes([
                                        payload[0], payload[1], payload[2], payload[3],
                                    ]);
                                    let cols = u32::from_be_bytes([
                                        payload[4], payload[5], payload[6], payload[7],
                                    ]);
                                    if let Ok(mf) = master_w.lock() {
                                        let ws = libc::winsize {
                                            ws_row: rows as u16,
                                            ws_col: cols as u16,
                                            ws_xpixel: 0,
                                            ws_ypixel: 0,
                                        };
                                        // SAFETY: `mf.as_raw_fd()` is an open PTY master fd and `ws` is valid.
                                        unsafe {
                                            libc::ioctl(mf.as_raw_fd(), libc::TIOCSWINSZ, &ws);
                                        }
                                    }
                                }
                            }
                            FRAME_DETACH_ALL => {
                                let mut guard =
                                    shared_c.lock().unwrap_or_else(|e| e.into_inner());
                                guard.close_all();
                                break;
                            }
                            _ => {}
                        }
                    }
                    if let Some(id) = client_id {
                        let mut guard = shared_c.lock().unwrap_or_else(|e| e.into_inner());
                        guard.remove_client(id);
                    }
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }

    if !child_exited {
        if shutdown.load(Ordering::SeqCst) {
            terminate_pid(child.id() as i32);
        }
        let mut reaped = false;
        for _ in 0..40 {
            if let Ok(Some(_)) = child.try_wait() {
                reaped = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        if !reaped {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    guard.close_all();
    Ok(())
}

struct RawTermGuard;

impl RawTermGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawTermGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[?1049l\x1b[?25h\x1b[0m");
        let _ = out.flush();
    }
}

pub fn attach(sock: &Path, intercept_b_detach: bool) -> io::Result<()> {
    let mut conn = None;
    let mut last_err = None;
    for _ in 0..10 {
        match UnixStream::connect(sock) {
            Ok(s) => {
                conn = Some(s);
                break;
            }
            Err(err) => {
                last_err = Some(err);
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    let stream = match conn {
        Some(s) => s,
        None => {
            remove_session_files(sock);
            return Err(last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "failed to connect to session")
            }));
        }
    };

    // SAFETY: `isatty(0)` only inspects stdin fd 0.
    if unsafe { libc::isatty(0) } != 1 {
        return Err(io::Error::other("stdin is not a terminal"));
    }

    let _raw_guard = RawTermGuard::enter()?;
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    let done = Arc::new(AtomicBool::new(false));
    let detached = Arc::new(AtomicBool::new(false));

    send_window_size(&writer);

    // Watch terminal resize without global mutable signal state.
    {
        let writer_r = Arc::clone(&writer);
        let done_r = Arc::clone(&done);
        thread::spawn(move || {
            let mut last_size = crossterm::terminal::size().ok();
            while !done_r.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(150));
                let cur = crossterm::terminal::size().ok();
                if cur != last_size {
                    last_size = cur;
                    send_window_size(&writer_r);
                }
            }
        });
    }

    // Forward socket -> stdout.
    let reader_handle = {
        let mut reader = stream;
        let done_o = Arc::clone(&done);
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut stdout = io::stdout();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stdout.write_all(&buf[..n]).is_err() || stdout.flush().is_err() {
                            break;
                        }
                    }
                }
            }
            done_o.store(true, Ordering::SeqCst);
        })
    };

    // Forward stdin -> socket (detect detach key).
    {
        let writer_i = Arc::clone(&writer);
        let done_i = Arc::clone(&done);
        let detached_i = Arc::clone(&detached);
        let allow_b = intercept_b_detach;
        thread::spawn(move || {
            let mut stdin = io::stdin();
            let mut buf = [0u8; 4096];
            while !done_i.load(Ordering::SeqCst) {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        if is_detach_input(chunk, allow_b) {
                            detached_i.store(true, Ordering::SeqCst);
                            done_i.store(true, Ordering::SeqCst);
                            if let Ok(w) = writer_i.lock() {
                                let _ = w.shutdown(std::net::Shutdown::Both);
                            }
                            break;
                        }
                        if is_mouse_wheel_input(chunk) {
                            continue;
                        }
                        let ok = writer_i
                            .lock()
                            .ok()
                            .is_some_and(|mut w| write_frame(&mut *w, FRAME_INPUT, chunk).is_ok());
                        if !ok {
                            break;
                        }
                    }
                }
            }
        });
    }

    let _ = reader_handle.join();
    done.store(true, Ordering::SeqCst);
    drop(_raw_guard);

    if detached.load(Ordering::SeqCst) {
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[H\x1b[2J");
        let _ = out.flush();
    }
    Ok(())
}

pub fn pick_and_attach() -> io::Result<()> {
    let sessions = all_sessions()?;
    if sessions.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no active sessions found",
        ));
    }
    if sessions.len() == 1 {
        return attach(&sessions[0].sock, DEFAULT_INTERCEPT_B_DETACH);
    }

    // Multiple sessions: try fzf if installed, otherwise attach to first.
    let fzf_res = Command::new("fzf")
        .args([
            "--prompt=koe> ",
            "--height=40%",
            "--reverse",
            "--delimiter=\t",
            "--with-nth=2..",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();

    let Ok(mut child) = fzf_res else {
        return attach(&sessions[0].sock, DEFAULT_INTERCEPT_B_DETACH);
    };
    if let Some(mut stdin) = child.stdin.take() {
        for s in &sessions {
            let _ = writeln!(stdin, "{}", s.display_line());
        }
    }
    let output = child.wait_with_output()?;
    if output.status.code() == Some(130) {
        return Ok(());
    }
    if !output.status.success() {
        return Err(io::Error::other("fzf selection failed"));
    }
    let selected = String::from_utf8_lossy(&output.stdout);
    let sock_str = selected.trim().split('\t').next().unwrap_or("");
    if sock_str.is_empty() {
        return Ok(());
    }
    attach(Path::new(sock_str), DEFAULT_INTERCEPT_B_DETACH)
}

fn send_window_size(writer: &Arc<Mutex<UnixStream>>) {
    let Ok((cols, rows)) = crossterm::terminal::size() else {
        return;
    };
    let mut payload = [0u8; 8];
    payload[0..4].copy_from_slice(&(rows as u32).to_be_bytes());
    payload[4..8].copy_from_slice(&(cols as u32).to_be_bytes());
    if let Ok(mut w) = writer.lock() {
        let _ = write_frame(&mut *w, FRAME_RESIZE, &payload);
    }
}

pub(crate) fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 5];
    r.read_exact(&mut header)?;
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok((header[0], payload))
}

fn write_frame(w: &mut impl Write, typ: u8, payload: &[u8]) -> io::Result<()> {
    let mut header = [0u8; 5];
    header[0] = typ;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    w.write_all(&header)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

fn detach_key_byte_from(raw: Option<&str>) -> u8 {
    let key = raw.filter(|s| !s.is_empty()).unwrap_or("^]");
    let bytes = key.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'^' {
        if bytes[1] == b'?' {
            0x7f
        } else {
            bytes[1] & 0x1f
        }
    } else {
        bytes[0]
    }
}

fn detach_key_byte() -> u8 {
    let env_val = std::env::var("D_DETACH").ok();
    detach_key_byte_from(env_val.as_deref())
}

fn is_detach_input_with_key(chunk: &[u8], key: u8, allow_b: bool) -> bool {
    if chunk.len() == 1 && chunk[0] == key {
        return true;
    }
    if allow_b && chunk == b"b" {
        return true;
    }
    // Kitty CSI-u Ctrl+] (\x1b[93;5u)
    chunk == b"\x1b[93;5u"
}

fn is_detach_input(chunk: &[u8], allow_b: bool) -> bool {
    is_detach_input_with_key(chunk, detach_key_byte(), allow_b)
}

fn is_mouse_wheel_input(chunk: &[u8]) -> bool {
    chunk.len() >= 9
        && chunk[0] == 0x1b
        && chunk[1] == b'['
        && chunk[2] == b'<'
        && matches!(chunk.last(), Some(b'M' | b'm'))
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn session_meta_roundtrip_and_stale_socket_cleanup() {
        assert_eq!(
            session_dir()
                .unwrap()
                .file_name()
                .and_then(|s| s.to_str()),
            Some("koe")
        );

        let dir = tempdir().unwrap();

        // Active listening socket + metadata
        let live_sock = dir.path().join("live-session.sock");
        let _listener = UnixListener::bind(&live_sock).unwrap();
        let mut live_meta = SessionMeta {
            name: "live-session".to_string(),
            command: vec!["koe".into(), "--tui-direct".into()],
            ..Default::default()
        };
        write_meta(&live_sock, &mut live_meta).unwrap();

        let read_back = read_meta(&live_sock);
        assert_eq!(read_back.name, "live-session");
        assert_eq!(read_back.command, vec!["koe", "--tui-direct"]);
        assert!(!read_back.pwd.is_empty());
        assert!(!read_back.started_at.is_empty());

        // Stale socket (listener dropped, socket file left behind on disk) + metadata
        let stale_sock = dir.path().join("stale-session.sock");
        {
            let _stale_listener = UnixListener::bind(&stale_sock).unwrap();
        }
        let mut stale_meta = SessionMeta {
            name: "stale-session".to_string(),
            command: vec!["koe".into()],
            ..Default::default()
        };
        write_meta(&stale_sock, &mut stale_meta).unwrap();
        assert!(stale_sock.exists());
        assert!(meta_path(&stale_sock).exists());

        let active = list_sessions_in(dir.path()).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].sock, live_sock);
        assert_eq!(active[0].meta.name, "live-session");

        // Stale socket and metadata were cleaned up
        assert!(!stale_sock.exists());
        assert!(!meta_path(&stale_sock).exists());
    }

    #[test]
    fn open_pty_cloexec_sets_cloexec_on_both_fds() {
        let (master, slave) = open_pty_cloexec().unwrap();
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            // SAFETY: querying F_GETFD on a valid open fd owned by this test.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert_ne!(flags, -1);
            assert_ne!(
                flags & libc::FD_CLOEXEC,
                0,
                "expected FD_CLOEXEC set on pty fd {fd}"
            );
        }
    }

    #[test]
    fn run_server_does_not_leak_pty_master_fd_into_child() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("cloexec-test.sock");
        let dump_file = dir.path().join("child_fds.txt");
        let args = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("ls -l /proc/self/fd > '{}'", dump_file.display()),
        ];

        run_server(&sock, &args).unwrap();

        let dump = fs::read_to_string(&dump_file).expect("child should have written fd list");
        assert!(
            !dump.contains("/dev/ptmx"),
            "PTY master fd (/dev/ptmx) leaked into child process:\n{dump}"
        );
        // Only stdio fds (0, 2) should reference /dev/pts/*; no extra raw slave_fd should leak.
        for line in dump.lines() {
            if line.contains("/dev/pts/") {
                assert!(
                    line.contains(" 0 -> ") || line.contains(" 1 -> ") || line.contains(" 2 -> "),
                    "extra PTY slave fd leaked into child:\n{dump}"
                );
            }
        }
    }

    #[test]
    fn run_server_shutdown_terminates_child_and_removes_disconnected_clients() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("lifecycle-test.sock");
        let pid_file = dir.path().join("child.pid");
        let shutdown = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(ServerShared::new()));

        let args = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("echo $$ > '{}'; exec sleep 30", pid_file.display()),
        ];

        let sock_t = sock.clone();
        let shutdown_t = Arc::clone(&shutdown);
        let shared_t = Arc::clone(&shared);
        let server_handle =
            thread::spawn(move || run_server_inner(&sock_t, &args, shutdown_t, shared_t));

        // Wait for socket and child pid file to be ready.
        for _ in 0..100 {
            if is_socket(&sock) && pid_file.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(is_socket(&sock), "server socket did not appear");
        let child_pid: i32 = fs::read_to_string(&pid_file)
            .expect("child pid file missing")
            .trim()
            .parse()
            .unwrap();
        assert!(process_alive(child_pid));

        // Simulate multiple reachability probes connecting and disconnecting while PTY output is silent.
        for _ in 0..4 {
            let probe = UnixStream::connect(&sock).unwrap();
            drop(probe);
        }

        // Disconnected clients must be accepted and then removed promptly without waiting for a PTY write.
        let mut drained = false;
        for _ in 0..50 {
            let guard = shared.lock().unwrap();
            if guard.next_client_id >= 5 && guard.clients.is_empty() {
                drained = true;
                break;
            }
            drop(guard);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            drained,
            "disconnected probe clients were not accepted and removed from ServerShared::clients"
        );

        // Connect a live client and verify detach_session closes it without stopping the server/child.
        let mut live = UnixStream::connect(&sock).unwrap();
        live.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        for _ in 0..50 {
            if !shared.lock().unwrap().clients.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(shared.lock().unwrap().clients.len(), 1);
        detach_session(&sock).unwrap();
        let mut buf = [0u8; 16];
        let n = live.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "expected client EOF after FRAME_DETACH_ALL");
        assert!(
            process_alive(child_pid),
            "detach_session must keep PTY child alive"
        );

        // Shutting down server terminates child and exits cleanly.
        shutdown.store(true, Ordering::SeqCst);
        server_handle.join().unwrap().unwrap();
        assert!(
            !process_alive(child_pid),
            "child process should be terminated on server shutdown"
        );
    }

    #[test]
    fn server_shared_monotonic_ids_and_targeted_removal() {
        let mut shared = ServerShared::new();
        let (s1, _p1) = UnixStream::pair().unwrap();
        let (s2, _p2) = UnixStream::pair().unwrap();
        let id1 = shared.add_client(s1);
        let id2 = shared.add_client(s2);
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(shared.clients.len(), 2);

        shared.remove_client(id1);
        assert_eq!(shared.clients.len(), 1);
        assert_eq!(shared.clients[0].0, id2);
    }

    #[test]
    fn detach_input_does_not_steal_raw_b_by_default_but_keeps_ctrl_bracket_d_detach_and_csi_u() {
        const { assert!(!DEFAULT_INTERCEPT_B_DETACH) };
        let default_key = detach_key_byte_from(None);
        assert_eq!(default_key, 0x1d); // Ctrl+]

        // Raw 'b' must NOT detach when allow_b is false (default for --d / --di).
        assert!(!is_detach_input_with_key(
            b"b",
            default_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));
        assert!(!is_detach_input_with_key(
            b"bar",
            default_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));

        // Ctrl+] and Kitty CSI-u Ctrl+] still detach.
        assert!(is_detach_input_with_key(
            &[0x1d],
            default_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));
        assert!(is_detach_input_with_key(
            b"\x1b[93;5u",
            default_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));

        // Custom D_DETACH (e.g. ^a -> 0x01) still detaches.
        let custom_key = detach_key_byte_from(Some("^a"));
        assert_eq!(custom_key, 0x01);
        assert!(is_detach_input_with_key(
            &[0x01],
            custom_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));
        assert!(!is_detach_input_with_key(
            b"b",
            custom_key,
            DEFAULT_INTERCEPT_B_DETACH
        ));
    }
}
