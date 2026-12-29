use std::fs::{self, File, OpenOptions};
use std::io;
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ata_core::{Combo, HotkeyEvent, HotkeyRegistrar, KeyCode, KeyStateTracker};
use async_trait::async_trait;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const EV_KEY: u16 = 0x01;
const EV_KEY_MAX: usize = 0x2ff;
const KEY_BUFF_LEN: usize = EV_KEY_MAX.div_ceil(8);
const PROBE_KEY_BACKSPACE: usize = 14;
const DEDUP_WINDOW: Duration = Duration::from_millis(2);

pub fn evdev_code_to_keycode(code: u16) -> Option<KeyCode> {
    match code {
        // Letters
        16 => Some(KeyCode::Q),
        17 => Some(KeyCode::W),
        18 => Some(KeyCode::E),
        19 => Some(KeyCode::R),
        20 => Some(KeyCode::T),
        21 => Some(KeyCode::Y),
        22 => Some(KeyCode::U),
        23 => Some(KeyCode::I),
        24 => Some(KeyCode::O),
        25 => Some(KeyCode::P),
        30 => Some(KeyCode::A),
        31 => Some(KeyCode::S),
        32 => Some(KeyCode::D),
        33 => Some(KeyCode::F),
        34 => Some(KeyCode::G),
        35 => Some(KeyCode::H),
        36 => Some(KeyCode::J),
        37 => Some(KeyCode::K),
        38 => Some(KeyCode::L),
        44 => Some(KeyCode::Z),
        45 => Some(KeyCode::X),
        46 => Some(KeyCode::C),
        47 => Some(KeyCode::V),
        48 => Some(KeyCode::B),
        49 => Some(KeyCode::N),
        50 => Some(KeyCode::M),
        // Digits
        2 => Some(KeyCode::Digit1),
        3 => Some(KeyCode::Digit2),
        4 => Some(KeyCode::Digit3),
        5 => Some(KeyCode::Digit4),
        6 => Some(KeyCode::Digit5),
        7 => Some(KeyCode::Digit6),
        8 => Some(KeyCode::Digit7),
        9 => Some(KeyCode::Digit8),
        10 => Some(KeyCode::Digit9),
        11 => Some(KeyCode::Digit0),
        // Numpad
        55 => Some(KeyCode::NumMultiply),
        69 => Some(KeyCode::NumLock),
        71 => Some(KeyCode::Num7),
        72 => Some(KeyCode::Num8),
        73 => Some(KeyCode::Num9),
        74 => Some(KeyCode::NumSubtract),
        75 => Some(KeyCode::Num4),
        76 => Some(KeyCode::Num5),
        77 => Some(KeyCode::Num6),
        78 => Some(KeyCode::NumAdd),
        79 => Some(KeyCode::Num1),
        80 => Some(KeyCode::Num2),
        81 => Some(KeyCode::Num3),
        82 => Some(KeyCode::Num0),
        83 => Some(KeyCode::NumDecimal),
        96 => Some(KeyCode::NumEnter),
        98 => Some(KeyCode::NumDivide),
        // Modifiers (left/right merged)
        29 | 97 => Some(KeyCode::Ctrl),
        56 | 100 => Some(KeyCode::Alt),
        42 | 54 => Some(KeyCode::Shift),
        125 | 126 => Some(KeyCode::Super),
        // Function keys
        59 => Some(KeyCode::F1),
        60 => Some(KeyCode::F2),
        61 => Some(KeyCode::F3),
        62 => Some(KeyCode::F4),
        63 => Some(KeyCode::F5),
        64 => Some(KeyCode::F6),
        65 => Some(KeyCode::F7),
        66 => Some(KeyCode::F8),
        67 => Some(KeyCode::F9),
        68 => Some(KeyCode::F10),
        87 => Some(KeyCode::F11),
        88 => Some(KeyCode::F12),
        183 => Some(KeyCode::F13),
        184 => Some(KeyCode::F14),
        185 => Some(KeyCode::F15),
        186 => Some(KeyCode::F16),
        187 => Some(KeyCode::F17),
        188 => Some(KeyCode::F18),
        189 => Some(KeyCode::F19),
        190 => Some(KeyCode::F20),
        191 => Some(KeyCode::F21),
        192 => Some(KeyCode::F22),
        193 => Some(KeyCode::F23),
        194 => Some(KeyCode::F24),
        // Navigation & special
        1 => Some(KeyCode::Escape),
        14 => Some(KeyCode::Backspace),
        15 => Some(KeyCode::Tab),
        28 => Some(KeyCode::Enter),
        57 => Some(KeyCode::Space),
        58 => Some(KeyCode::CapsLock),
        70 => Some(KeyCode::ScrollLock),
        99 => Some(KeyCode::PrintScreen),
        102 => Some(KeyCode::Home),
        103 => Some(KeyCode::ArrowUp),
        104 => Some(KeyCode::PageUp),
        105 => Some(KeyCode::ArrowLeft),
        106 => Some(KeyCode::ArrowRight),
        107 => Some(KeyCode::End),
        108 => Some(KeyCode::ArrowDown),
        109 => Some(KeyCode::PageDown),
        110 => Some(KeyCode::Insert),
        111 => Some(KeyCode::Delete),
        119 => Some(KeyCode::Pause),
        // Punctuation
        12 => Some(KeyCode::Minus),
        13 => Some(KeyCode::Equal),
        26 => Some(KeyCode::LeftBracket),
        27 => Some(KeyCode::RightBracket),
        39 => Some(KeyCode::Semicolon),
        40 => Some(KeyCode::Quote),
        41 => Some(KeyCode::Backtick),
        43 => Some(KeyCode::Backslash),
        51 => Some(KeyCode::Comma),
        52 => Some(KeyCode::Period),
        53 => Some(KeyCode::Slash),
        _ => None,
    }
}

/// Pure stateful processor combining 2ms cross-device deduplication with `KeyStateTracker`.
#[derive(Debug, Default)]
pub struct EvdevProcessor {
    tracker: KeyStateTracker,
    last_key_code: Option<u16>,
    last_value: i32,
    last_event_at: Option<Instant>,
}

impl EvdevProcessor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn watch(&mut self, combo: Combo) {
        self.tracker.watch(combo);
    }

    pub fn unwatch(&mut self, combo: Combo) {
        self.tracker.unwatch(combo);
    }

    pub fn process_raw_key(&mut self, code: u16, value: i32, now: Instant) -> Vec<HotkeyEvent> {
        let Some(key) = evdev_code_to_keycode(code) else {
            return Vec::new();
        };

        // Ignore kernel typematic repeat events (value == 2).
        if value != 0 && value != 1 {
            return Vec::new();
        }

        // Suppress duplicate identical (code, value) events within 2ms from mirrored input devices.
        if self.last_key_code == Some(code)
            && self.last_value == value
            && self
                .last_event_at
                .is_some_and(|prev| now.saturating_duration_since(prev) < DEDUP_WINDOW)
        {
            return Vec::new();
        }

        self.last_key_code = Some(code);
        self.last_value = value;
        self.last_event_at = Some(now);

        match value {
            1 => self.tracker.key_down(key, now),
            0 => self.tracker.key_up(key, now),
            _ => Vec::new(),
        }
    }
}

enum HotkeyCommand {
    Register(Combo),
    Unregister(Combo),
}

#[derive(Clone)]
pub struct EvdevHotkeyHandle {
    cmd_tx: mpsc::UnboundedSender<HotkeyCommand>,
}

#[async_trait]
impl HotkeyRegistrar for EvdevHotkeyHandle {
    async fn register(&self, combo: Combo) -> Result<(), String> {
        self.cmd_tx
            .send(HotkeyCommand::Register(combo))
            .map_err(|_| "evdev hotkey backend stopped".to_string())
    }

    async fn unregister(&self, combo: Combo) -> Result<(), String> {
        self.cmd_tx
            .send(HotkeyCommand::Unregister(combo))
            .map_err(|_| "evdev hotkey backend stopped".to_string())
    }
}

#[derive(Debug, Default)]
pub struct EvdevHotkeyBackend;

impl EvdevHotkeyBackend {
    pub fn new() -> Self {
        Self
    }

    pub fn start(
        self,
        shutdown: CancellationToken,
    ) -> (
        EvdevHotkeyHandle,
        mpsc::Receiver<HotkeyEvent>,
        JoinHandle<Result<(), String>>,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel(256);

        let handle = EvdevHotkeyHandle { cmd_tx };
        let task = tokio::spawn(run_evdev_loop(cmd_rx, event_tx, shutdown));
        (handle, event_rx, task)
    }
}

fn find_keyboard_devices() -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir("/dev/input").map_err(|e| format!("read /dev/input: {e}"))?;
    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("event") {
            continue;
        }
        let path = entry.path();
        if is_keyboard_device(&path) {
            devices.push(path);
        }
    }
    devices.sort();
    Ok(devices)
}

/// Probes whether `path` can be opened passively (`O_RDONLY | O_NONBLOCK | O_CLOEXEC`)
/// and reports keyboard capability (`EVIOCGBIT(EV_KEY)` containing `KEY_BACKSPACE`).
/// Used by doctor checks so non-keyboard `uaccess` event nodes (e.g. gamepads) do not
/// trigger false-positive input-access passes.
pub fn probe_readable_keyboard(path: &Path) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    else {
        return false;
    };
    let mut bits = [0u8; KEY_BUFF_LEN];
    // EVIOCGBIT(EV_KEY, KEY_BUFF_LEN) = _IOC(_IOC_READ=2, 'E', 0x20 + EV_KEY, KEY_BUFF_LEN)
    let req: libc::c_ulong =
        (2u64 << 30 | ((KEY_BUFF_LEN as u64) << 16) | ((b'E' as u64) << 8) | (0x20 + EV_KEY as u64))
            as libc::c_ulong;
    // SAFETY: `bits` is properly sized (`KEY_BUFF_LEN`) for the EVIOCGBIT ioctl request.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), req, bits.as_mut_ptr()) };
    if rc < 0 {
        return false;
    }
    (bits[PROBE_KEY_BACKSPACE / 8] & (1 << (PROBE_KEY_BACKSPACE % 8))) != 0
}

fn is_keyboard_device(path: &Path) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    else {
        // Optimistic on permission error so open errors surface with concrete device paths.
        return true;
    };
    let mut bits = [0u8; KEY_BUFF_LEN];
    // EVIOCGBIT(EV_KEY, KEY_BUFF_LEN) = _IOC(_IOC_READ=2, 'E', 0x20 + EV_KEY, KEY_BUFF_LEN)
    let req: libc::c_ulong =
        (2u64 << 30 | ((KEY_BUFF_LEN as u64) << 16) | ((b'E' as u64) << 8) | (0x20 + EV_KEY as u64))
            as libc::c_ulong;
    // SAFETY: `bits` is properly sized (`KEY_BUFF_LEN`) for the EVIOCGBIT ioctl request.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), req, bits.as_mut_ptr()) };
    if rc < 0 {
        return true;
    }
    (bits[PROBE_KEY_BACKSPACE / 8] & (1 << (PROBE_KEY_BACKSPACE % 8))) != 0
}

async fn run_evdev_loop(
    cmd_rx: mpsc::UnboundedReceiver<HotkeyCommand>,
    event_tx: mpsc::Sender<HotkeyEvent>,
    shutdown: CancellationToken,
) -> Result<(), String> {
    let devices = find_keyboard_devices()?;
    if devices.is_empty() {
        return Err("no input event devices found under /dev/input/".to_string());
    }

    let (raw_tx, raw_rx) = mpsc::unbounded_channel::<(u16, i32, Instant)>();
    let mut reader_tasks = Vec::new();

    for path in &devices {
        // Passive read only: NEVER call EVIOCGRAB (would leave modifiers stuck in Wayland compositors).
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(f) => f,
            Err(err) => {
                warn!(device = %path.display(), "cannot open evdev device: {err}");
                continue;
            }
        };
        // SAFETY: `file` is an owned non-blocking OS file descriptor whose lifetime is exclusively managed by `AsyncFd`.
        let async_fd = match unsafe { AsyncFd::register_with_interest(file, Interest::READABLE) } {
            Ok(afd) => afd,
            Err(err) => {
                warn!(device = %path.display(), "AsyncFd wrap failed: {err}");
                continue;
            }
        };
        debug!(device = %path.display(), "opened evdev keyboard device");
        let tx = raw_tx.clone();
        let stop = shutdown.clone();
        let dev_path = path.clone();
        reader_tasks.push(tokio::spawn(async move {
            read_evdev_device(async_fd, dev_path, tx, stop).await;
        }));
    }
    drop(raw_tx);

    if reader_tasks.is_empty() {
        return Err(
            "could not open any keyboard devices under /dev/input/event*; run `sudo usermod -aG input $USER` and re-login"
                .to_string(),
        );
    }

    info!(count = reader_tasks.len(), "evdev hotkey backend started");
    run_evdev_event_loop(cmd_rx, raw_rx, event_tx, shutdown.clone()).await;

    for task in reader_tasks {
        task.abort();
    }
    if !shutdown.is_cancelled() {
        return Err("all keyboard evdev devices disconnected".to_string());
    }
    Ok(())
}

async fn run_evdev_event_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<HotkeyCommand>,
    mut raw_rx: mpsc::UnboundedReceiver<(u16, i32, Instant)>,
    event_tx: mpsc::Sender<HotkeyEvent>,
    shutdown: CancellationToken,
) {
    let mut processor = EvdevProcessor::new();
    let mut cmd_open = true;

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                break;
            }
            maybe_cmd = cmd_rx.recv(), if cmd_open => {
                match maybe_cmd {
                    Some(HotkeyCommand::Register(combo)) => {
                        debug!(%combo, "evdev watch combo");
                        processor.watch(combo);
                    }
                    Some(HotkeyCommand::Unregister(combo)) => {
                        debug!(%combo, "evdev unwatch combo");
                        processor.unwatch(combo);
                    }
                    None => {
                        cmd_open = false;
                    }
                }
            }
            maybe_raw = raw_rx.recv() => {
                match maybe_raw {
                    Some((code, value, now)) => {
                        for ev in processor.process_raw_key(code, value, now) {
                            let _ = event_tx.try_send(ev);
                        }
                    }
                    None => break,
                }
            }
        }
    }
}

async fn read_evdev_device(
    async_fd: AsyncFd<File>,
    dev_path: PathBuf,
    tx: mpsc::UnboundedSender<(u16, i32, Instant)>,
    shutdown: CancellationToken,
) {
    let ev_size = mem::size_of::<libc::input_event>();
    let mut buf = vec![0u8; ev_size * 16];

    loop {
        let mut guard = tokio::select! {
            _ = shutdown.cancelled() => return,
            res = async_fd.readable() => match res {
                Ok(g) => g,
                Err(err) => {
                    debug!(device = %dev_path.display(), "evdev readable error: {err}");
                    return;
                }
            }
        };

        let fd = async_fd.as_raw_fd();
        loop {
            // SAFETY: Reading bytes from an open O_NONBLOCK evdev fd into `buf`.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    guard.clear_ready();
                    break;
                }
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                debug!(device = %dev_path.display(), "evdev read closed: {err}");
                return;
            }
            if n == 0 {
                debug!(device = %dev_path.display(), "evdev device reached EOF");
                return;
            }
            let n = n as usize;
            if n < ev_size {
                guard.clear_ready();
                break;
            }
            let now = Instant::now();
            for chunk in buf[..n].chunks_exact(ev_size) {
                // SAFETY: `chunk` has exact size `size_of::<libc::input_event>()` and `read_unaligned` avoids alignment UB.
                let ev = unsafe {
                    std::ptr::read_unaligned(chunk.as_ptr().cast::<libc::input_event>())
                };
                if ev.type_ == EV_KEY {
                    let _ = tx.send((ev.code, ev.value, now));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    use ata_core::{HotkeyEventKind, parse_hotkey};

    use super::*;

    struct CountingWaker(AtomicUsize);

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn evdev_code_mapping_covers_modifiers_fkeys_escape_and_r() {
        assert_eq!(evdev_code_to_keycode(29), Some(KeyCode::Ctrl));
        assert_eq!(evdev_code_to_keycode(97), Some(KeyCode::Ctrl));
        assert_eq!(evdev_code_to_keycode(125), Some(KeyCode::Super));
        assert_eq!(evdev_code_to_keycode(126), Some(KeyCode::Super));
        assert_eq!(evdev_code_to_keycode(67), Some(KeyCode::F9));
        assert_eq!(evdev_code_to_keycode(1), Some(KeyCode::Escape));
        assert_eq!(evdev_code_to_keycode(19), Some(KeyCode::R));
        assert_eq!(evdev_code_to_keycode(65535), None);
    }

    #[test]
    fn evdev_dedup_suppresses_identical_event_within_2ms() {
        let mut proc = EvdevProcessor::new();
        let f9 = parse_hotkey("F9").unwrap();
        proc.watch(f9);

        let t0 = Instant::now();
        let evs1 = proc.process_raw_key(67, 1, t0);
        assert_eq!(evs1.len(), 1);
        assert_eq!(evs1[0].combo, f9);
        assert_eq!(evs1[0].kind, HotkeyEventKind::KeyDown);

        // Duplicate press 500µs later -> suppressed
        let evs_dup = proc.process_raw_key(67, 1, t0 + Duration::from_micros(500));
        assert!(evs_dup.is_empty());

        // Release 5ms later -> processed normally
        let evs_up = proc.process_raw_key(67, 0, t0 + Duration::from_millis(5));
        assert_eq!(evs_up.len(), 1);
        assert_eq!(evs_up[0].kind, HotkeyEventKind::KeyUp);

        // Next press 5ms later -> processed normally
        let evs2 = proc.process_raw_key(67, 1, t0 + Duration::from_millis(10));
        assert_eq!(evs2.len(), 1);
        assert_eq!(evs2[0].kind, HotkeyEventKind::KeyDown);
    }

    #[test]
    fn evdev_ignores_kernel_repeat_without_clobbering_dedup_state() {
        let mut proc = EvdevProcessor::new();
        let f9 = parse_hotkey("F9").unwrap();
        proc.watch(f9);

        let t0 = Instant::now();
        let evs_down = proc.process_raw_key(67, 1, t0);
        assert_eq!(evs_down.len(), 1);
        assert_eq!(evs_down[0].kind, HotkeyEventKind::KeyDown);
        assert_eq!(proc.last_key_code, Some(67));
        assert_eq!(proc.last_value, 1);
        assert_eq!(proc.last_event_at, Some(t0));

        // Kernel repeat (value == 2) on same key and another key must be ignored
        // and must leave the 2ms dedup state completely untouched.
        assert!(proc.process_raw_key(67, 2, t0 + Duration::from_micros(500)).is_empty());
        assert!(proc.process_raw_key(30, 2, t0 + Duration::from_micros(800)).is_empty());
        assert_eq!(proc.last_key_code, Some(67));
        assert_eq!(proc.last_value, 1);
        assert_eq!(proc.last_event_at, Some(t0));

        // Duplicate press within 2ms is still suppressed against t0.
        assert!(proc.process_raw_key(67, 1, t0 + Duration::from_millis(1)).is_empty());
        assert_eq!(proc.last_event_at, Some(t0));

        // Release works, and a subsequent repeat does not clobber release dedup state.
        let t_up = t0 + Duration::from_millis(5);
        let evs_up = proc.process_raw_key(67, 0, t_up);
        assert_eq!(evs_up.len(), 1);
        assert_eq!(evs_up[0].kind, HotkeyEventKind::KeyUp);
        assert!(proc.process_raw_key(67, 2, t_up + Duration::from_micros(500)).is_empty());
        assert_eq!(proc.last_key_code, Some(67));
        assert_eq!(proc.last_value, 0);
        assert_eq!(proc.last_event_at, Some(t_up));
    }

    #[tokio::test]
    async fn evdev_event_loop_does_not_busy_spin_after_handle_dropped() {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (raw_tx, raw_rx) = mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();

        let f9 = parse_hotkey("F9").unwrap();
        cmd_tx.send(HotkeyCommand::Register(f9)).unwrap();
        drop(cmd_tx);

        let fut = run_evdev_event_loop(cmd_rx, raw_rx, event_tx, shutdown.clone());
        let mut fut = std::pin::pin!(fut);

        let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let waker = Waker::from(counter.clone());
        let mut cx = Context::from_waker(&waker);

        // Must register F9, observe cmd_rx closed, and park Pending without self-waking.
        assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(
            counter.0.load(Ordering::SeqCst),
            0,
            "evdev event loop busy-spun after EvdevHotkeyHandle was dropped"
        );

        // Raw key events still produce hotkey events while parked.
        raw_tx.send((67, 1, Instant::now())).unwrap();
        assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        let ev = event_rx.try_recv().expect("expected F9 KeyDown event");
        assert_eq!(ev.combo, f9);
        assert_eq!(ev.kind, HotkeyEventKind::KeyDown);

        // Shutdown cleanly terminates the loop.
        shutdown.cancel();
        assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Ready(())));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn read_evdev_device_exits_on_eof() {
        let (read_end, mut write_end) = UnixStream::pair().unwrap();
        read_end.set_nonblocking(true).unwrap();
        let read_file = File::from(OwnedFd::from(read_end));

        // SAFETY: `read_file` is an owned non-blocking OS fd exclusively managed by `AsyncFd`.
        let async_fd =
            unsafe { AsyncFd::register_with_interest(read_file, Interest::READABLE) }.unwrap();
        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel();
        let shutdown = CancellationToken::new();

        let task = tokio::spawn(read_evdev_device(
            async_fd,
            PathBuf::from("test-evdev-eof"),
            raw_tx,
            shutdown.clone(),
        ));

        let ev = libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: EV_KEY,
            code: 67,
            value: 1,
        };
        // SAFETY: `libc::input_event` is a POD C ABI struct.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&ev as *const libc::input_event).cast::<u8>(),
                mem::size_of::<libc::input_event>(),
            )
        };
        write_end.write_all(bytes).unwrap();

        let (code, value, _) = tokio::time::timeout(Duration::from_millis(200), raw_rx.recv())
            .await
            .expect("timed out waiting for evdev key event")
            .expect("raw channel closed unexpectedly");
        assert_eq!((code, value), (67, 1));

        // Closing the writer sends EOF (read returns 0); reader task must exit promptly.
        drop(write_end);
        let res = tokio::time::timeout(Duration::from_millis(200), task).await;
        shutdown.cancel();
        assert!(
            res.is_ok(),
            "read_evdev_device failed to exit on n == 0 EOF"
        );
        res.unwrap().unwrap();
    }

    #[test]
    fn probe_readable_keyboard_rejects_non_evdev_file_and_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        let regular_file = dir.path().join("event99");
        std::fs::write(&regular_file, b"not-an-evdev-node").unwrap();

        assert!(
            !probe_readable_keyboard(&regular_file),
            "regular file failing EVIOCGBIT must not pass keyboard probe"
        );
        assert!(
            !probe_readable_keyboard(&dir.path().join("nonexistent-event")),
            "missing device node must not pass keyboard probe"
        );
    }

    #[test]
    fn evdev_processor_rebind_from_f9_to_alt_super_handles_both_orders_and_ignores_superset() {
        let mut proc = EvdevProcessor::new();
        let f9 = parse_hotkey("F9").unwrap();
        let alt_super = parse_hotkey("Alt+Super").unwrap();
        proc.watch(f9);

        let t0 = Instant::now();
        assert_eq!(proc.process_raw_key(67, 1, t0).len(), 1);
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(proc.process_raw_key(67, 0, t1).len(), 1);

        // Rebind F9 -> Alt+Super
        proc.unwatch(f9);
        proc.watch(alt_super);

        // F9 must no longer fire.
        let t2 = t1 + Duration::from_millis(10);
        assert!(proc.process_raw_key(67, 1, t2).is_empty());
        assert!(proc.process_raw_key(67, 0, t2 + Duration::from_millis(5)).is_empty());

        // Left Alt (56) + Left Super (125) fires KeyDown, releasing either fires KeyUp.
        let t3 = t2 + Duration::from_millis(20);
        assert!(proc.process_raw_key(56, 1, t3).is_empty());
        let evs = proc.process_raw_key(125, 1, t3 + Duration::from_millis(5));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, alt_super);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);
        let evs_up = proc.process_raw_key(56, 0, t3 + Duration::from_millis(15));
        assert_eq!(evs_up.len(), 1);
        assert_eq!(evs_up[0].kind, HotkeyEventKind::KeyUp);
        assert!(proc.process_raw_key(125, 0, t3 + Duration::from_millis(20)).is_empty());

        // Reverse order with Right Super (126) + Right Alt (100).
        let t4 = t3 + Duration::from_millis(40);
        assert!(proc.process_raw_key(126, 1, t4).is_empty());
        let evs = proc.process_raw_key(100, 1, t4 + Duration::from_millis(5));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].combo, alt_super);
        assert_eq!(evs[0].kind, HotkeyEventKind::KeyDown);
        let _ = proc.process_raw_key(126, 0, t4 + Duration::from_millis(15));
        let _ = proc.process_raw_key(100, 0, t4 + Duration::from_millis(20));

        // Superset Ctrl (29) + Alt (56) + Super (125) must NOT fire Alt+Super.
        let t5 = t4 + Duration::from_millis(40);
        assert!(proc.process_raw_key(29, 1, t5).is_empty());
        assert!(proc.process_raw_key(56, 1, t5 + Duration::from_millis(5)).is_empty());
        assert!(proc.process_raw_key(125, 1, t5 + Duration::from_millis(10)).is_empty());
    }
}
