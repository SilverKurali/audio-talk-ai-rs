use std::fs::OpenOptions;
use std::future::Future;
use std::io::Write;
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ata_core::OutputDispatcher;
use koe_copylite_core::{ClipboardStore, ClipboardSuppressor, DEFAULT_SUPPRESSION_COOLDOWN};
use tracing::debug;

use crate::clipboard::{clipboard_read, clipboard_write, copy_dictation};

const UINPUT_DEV: &str = "/dev/uinput";
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const SYN_REPORT: u16 = 0x00;
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_V: u16 = 47;
const KEY_INSERT: u16 = 110;
const BUS_VIRTUAL: u16 = 0x06;
const UINPUT_MAX_NAME_SIZE: usize = 80;
const VOICE_TEXT_SUPPRESSION_TTL: Duration = Duration::from_secs(3);
const RESTORED_CLIPBOARD_SUPPRESSION_TTL: Duration = Duration::from_secs(2);
const SHIFT_INSERT_KEY_EVENTS: &[(u16, i32)] = &[
    (KEY_LEFTSHIFT, 1),
    (KEY_INSERT, 1),
    (KEY_INSERT, 0),
    (KEY_LEFTSHIFT, 0),
];

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; UINPUT_MAX_NAME_SIZE],
    ff_effects_max: u32,
}

// Standard Linux asm-generic _IO / _IOW ioctl encodings for 'U' (0x55).
const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    (((dir as libc::c_ulong) << 30)
        | (((size as libc::c_ulong) & 0x3fff) << 16)
        | ((ty as libc::c_ulong) << 8)
        | (nr as libc::c_ulong)) as libc::c_ulong
}

const UI_DEV_CREATE: libc::c_ulong = ioc(0, b'U', 1, 0);
const UI_DEV_DESTROY: libc::c_ulong = ioc(0, b'U', 2, 0);
const UI_DEV_SETUP: libc::c_ulong = ioc(1, b'U', 3, mem::size_of::<UinputSetup>());
const UI_SET_EVBIT: libc::c_ulong = ioc(1, b'U', 100, mem::size_of::<libc::c_int>());
const UI_SET_KEYBIT: libc::c_ulong = ioc(1, b'U', 101, mem::size_of::<libc::c_int>());

#[derive(Default, Clone)]
pub struct WaylandOutputDispatcher {
    store: Option<Arc<ClipboardStore>>,
    clipboard_suppressor: Option<Arc<ClipboardSuppressor>>,
    copy_lock: Arc<tokio::sync::Mutex<()>>,
}

impl WaylandOutputDispatcher {
    pub fn with_clipboard_suppressor(suppressor: Arc<ClipboardSuppressor>) -> Self {
        Self {
            clipboard_suppressor: Some(suppressor),
            ..Self::default()
        }
    }

    pub fn with_history(mut self, store: Arc<ClipboardStore>) -> Self {
        self.store = Some(store);
        self
    }

    async fn paste_autotype_with<RFut, WFut, PFut>(
        &self,
        text: &str,
        read: impl FnOnce() -> RFut,
        mut write: impl FnMut(String) -> WFut,
        simulate_paste: impl FnOnce() -> PFut,
        pre_paste_delay: Duration,
        restore_delay: Duration,
    ) -> Result<(), String>
    where
        RFut: Future<Output = Result<String, String>>,
        WFut: Future<Output = Result<(), String>>,
        PFut: Future<Output = Result<(), String>>,
    {
        // Hold suppression across read, dictated write, paste, and delayed restore so
        // clipboard history never records voice dictation or the restored prior entry.
        // Dropping the guard starts the 750 ms post-restore cooldown; SHA-256 content-hash
        // suppression covers dictated text (3 s) and restored prior clipboard (2 s).
        let _suppress_guard = self
            .clipboard_suppressor
            .as_ref()
            .map(|s| s.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN));

        let orig = match read().await {
            Ok(val) if !val.is_empty() && val != text => Some(val),
            Ok(_) => None,
            Err(err) => {
                debug!("could not read prior Wayland clipboard for restore: {err}");
                None
            }
        };

        if let Some(s) = self.clipboard_suppressor.as_ref() {
            s.suppress_text(text, VOICE_TEXT_SUPPRESSION_TTL);
        }

        // Write both CLIPBOARD and PRIMARY on GNOME Wayland so GTK apps, browsers,
        // and terminals reliably paste the recognized text on Shift+Insert.
        write(text.to_string()).await?;

        tokio::time::sleep(pre_paste_delay).await;

        if let Err(err) = simulate_paste().await {
            if let Some(prev) = orig {
                if let Some(s) = self.clipboard_suppressor.as_ref() {
                    s.suppress_text(&prev, RESTORED_CLIPBOARD_SUPPRESSION_TTL);
                }
                if let Err(rerr) = write(prev).await {
                    debug!("failed to restore clipboard after paste failure: {rerr}");
                }
            }
            return Err(format!("simulate paste: {err}"));
        }

        if let Some(prev) = orig {
            tokio::time::sleep(restore_delay).await;
            if let Some(s) = self.clipboard_suppressor.as_ref() {
                s.suppress_text(&prev, RESTORED_CLIPBOARD_SUPPRESSION_TTL);
            }
            if let Err(rerr) = write(prev).await {
                debug!("failed to restore Wayland clipboard: {rerr}");
            }
        }

        debug!(text_len = text.len(), "wayland uinput autotype done");
        Ok(())
    }

    async fn copy_clipboard_with<WFut>(
        &self,
        text: &str,
        write: impl FnOnce(String) -> WFut,
    ) -> Result<(), String>
    where
        WFut: Future<Output = Result<(), String>>,
    {
        let _suppress_guard = self.clipboard_suppressor.as_ref().map(|s| {
            s.suppress_text(text, VOICE_TEXT_SUPPRESSION_TTL);
            s.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN)
        });
        write(text.to_string()).await
    }
}

#[async_trait]
impl OutputDispatcher for WaylandOutputDispatcher {
    async fn project_hint(&self) -> (String, String) {
        crate::voice_preview::current_project()
            .await
            .unwrap_or_default()
    }

    async fn submit_preview(
        &self,
        draft: &ata_core::voice_clip::Draft,
        options: ata_core::voice_clip::PreviewOptions,
    ) -> Result<bool, String> {
        crate::voice_preview::submit(self.store.clone(), draft, options).await
    }

    async fn copy_clipboard(&self, text: &str) -> Result<(), String> {
        // Make consecutive copies observe each other's updated clipboard serial.
        let _guard = self.copy_lock.lock().await;
        self.copy_clipboard_with(text, |s| async move { copy_dictation(&s).await })
            .await
    }

    async fn paste_autotype(&self, text: &str) -> Result<(), String> {
        self.paste_autotype_with(
            text,
            clipboard_read,
            |s| async move { clipboard_write(&s).await },
            run_uinput_shift_insert,
            Duration::from_millis(50),
            Duration::from_millis(300),
        )
        .await
    }
}

pub fn paste_shortcut_key_events(is_terminal: bool) -> Vec<(u16, i32)> {
    if is_terminal {
        vec![
            (KEY_LEFTCTRL, 1),
            (KEY_LEFTSHIFT, 1),
            (KEY_V, 1),
            (KEY_V, 0),
            (KEY_LEFTSHIFT, 0),
            (KEY_LEFTCTRL, 0),
        ]
    } else {
        vec![
            (KEY_LEFTCTRL, 1),
            (KEY_V, 1),
            (KEY_V, 0),
            (KEY_LEFTCTRL, 0),
        ]
    }
}

pub async fn simulate_paste_shortcut_uinput(is_terminal: bool) -> Result<(), String> {
    let events = paste_shortcut_key_events(is_terminal);
    tokio::task::spawn_blocking(move || emit_uinput_key_sequence_blocking(&events))
        .await
        .map_err(|e| format!("uinput task join error: {e}"))?
}

async fn run_uinput_shift_insert() -> Result<(), String> {
    tokio::task::spawn_blocking(|| emit_uinput_key_sequence_blocking(SHIFT_INSERT_KEY_EVENTS))
        .await
        .map_err(|e| format!("uinput task join error: {e}"))?
}

fn emit_uinput_event(file: &mut std::fs::File, ev_type: u16, code: u16, value: i32) -> Result<(), String> {
    let ev = libc::input_event {
        time: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        type_: ev_type,
        code,
        value,
    };
    // SAFETY: `libc::input_event` is a plain C ABI struct with no padding invariants violated by reading its bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (&ev as *const libc::input_event).cast::<u8>(),
            mem::size_of::<libc::input_event>(),
        )
    };
    file.write_all(bytes)
        .map_err(|e| format!("write uinput event ({ev_type},{code},{value}): {e}"))
}

fn emit_key_and_syn(file: &mut std::fs::File, code: u16, value: i32) -> Result<(), String> {
    emit_uinput_event(file, EV_KEY, code, value)?;
    emit_uinput_event(file, EV_SYN, SYN_REPORT, 0)
}

fn configure_uinput_capabilities(
    mut apply_ioctl: impl FnMut(libc::c_ulong, libc::c_int) -> Result<(), String>,
) -> Result<(), String> {
    apply_ioctl(UI_SET_EVBIT, libc::c_int::from(EV_SYN))?;
    apply_ioctl(UI_SET_EVBIT, libc::c_int::from(EV_KEY))?;
    // Register standard keyboard keys 1..=120 (includes 1..=31 plus KEY_LEFTSHIFT=42 and KEY_INSERT=110)
    // so systemd-udev input_id reliably classifies the virtual device as ID_INPUT_KEYBOARD=1 on Fedora GNOME.
    for code in 1u16..=120 {
        apply_ioctl(UI_SET_KEYBIT, libc::c_int::from(code))?;
    }
    Ok(())
}

fn emit_uinput_key_sequence_blocking(events: &[(u16, i32)]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(UINPUT_DEV)
        .map_err(|e| format!("open {UINPUT_DEV}: {e}"))?;
    let fd = file.as_raw_fd();

    configure_uinput_capabilities(|req, val| {
        // SAFETY: Valid uinput file descriptor and kernel-defined ioctl request/value.
        if unsafe { libc::ioctl(fd, req, val) } < 0 {
            return Err(format!(
                "uinput ioctl({req:#x}, {val}) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    })?;

    // SAFETY: Valid uinput file descriptor and kernel-defined ioctl requests.
    unsafe {
        let mut setup = UinputSetup {
            id: InputId {
                bustype: BUS_VIRTUAL,
                vendor: 0x1234,
                product: 0x5678,
                version: 1,
            },
            name: [0u8; UINPUT_MAX_NAME_SIZE],
            ff_effects_max: 0,
        };
        let label = b"koe virtual keyboard";
        setup.name[..label.len()].copy_from_slice(label);

        if libc::ioctl(fd, UI_DEV_SETUP, &setup) < 0 {
            return Err(format!(
                "UI_DEV_SETUP failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if libc::ioctl(fd, UI_DEV_CREATE) < 0 {
            return Err(format!(
                "UI_DEV_CREATE failed: {}",
                std::io::Error::last_os_error()
            ));
        }
    }

    struct DestroyGuard(i32);
    impl Drop for DestroyGuard {
        fn drop(&mut self) {
            // SAFETY: Destroying the virtual uinput device created on this fd.
            unsafe {
                let _ = libc::ioctl(self.0, UI_DEV_DESTROY);
            }
        }
    }
    let _guard = DestroyGuard(fd);

    std::thread::sleep(Duration::from_millis(80));
    for &(code, value) in events {
        emit_key_and_syn(&mut file, code, value)?;
        std::thread::sleep(Duration::from_millis(15));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uinput_setup_registers_ev_syn_ev_key_and_standard_keyboard_range() {
        let mut calls = Vec::new();
        configure_uinput_capabilities(|req, val| {
            calls.push((req, val));
            Ok(())
        })
        .unwrap();

        assert!(
            calls.contains(&(UI_SET_EVBIT, libc::c_int::from(EV_SYN))),
            "must register EV_SYN"
        );
        assert!(
            calls.contains(&(UI_SET_EVBIT, libc::c_int::from(EV_KEY))),
            "must register EV_KEY"
        );
        for code in 1u16..=120 {
            assert!(
                calls.contains(&(UI_SET_KEYBIT, libc::c_int::from(code))),
                "missing standard keyboard keybit {code} for ID_INPUT_KEYBOARD=1"
            );
        }
        assert!(calls.contains(&(UI_SET_KEYBIT, libc::c_int::from(KEY_LEFTSHIFT))));
        assert!(calls.contains(&(UI_SET_KEYBIT, libc::c_int::from(KEY_INSERT))));
    }

    #[test]
    fn paste_shortcut_key_events_emit_ctrl_v_or_ctrl_shift_v() {
        assert_eq!(
            paste_shortcut_key_events(false),
            vec![(29, 1), (47, 1), (47, 0), (29, 0)]
        );
        assert_eq!(
            paste_shortcut_key_events(true),
            vec![(29, 1), (42, 1), (47, 1), (47, 0), (42, 0), (29, 0)]
        );
    }

    #[tokio::test]
    async fn paste_autotype_suppresses_write_restore_and_750ms_cooldown() {
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        use koe_copylite_core::{ClipboardSuppressor, DEFAULT_SUPPRESSION_COOLDOWN};

        assert_eq!(DEFAULT_SUPPRESSION_COOLDOWN, Duration::from_millis(750));

        let base = Instant::now();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let elapsed_for_clock = Arc::clone(&elapsed);
        let clock = Arc::new(move || base + *elapsed_for_clock.lock().unwrap());
        let suppressor = Arc::new(ClipboardSuppressor::with_clock(clock));
        let dispatcher = WaylandOutputDispatcher::with_clipboard_suppressor(Arc::clone(&suppressor));

        assert!(!suppressor.is_suppressed());

        let events: Arc<Mutex<Vec<(String, bool, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
        let read_events = Arc::clone(&events);
        let read_sup = Arc::clone(&suppressor);
        let write_events = Arc::clone(&events);
        let write_sup = Arc::clone(&suppressor);
        let write_elapsed = Arc::clone(&elapsed);
        let paste_events = Arc::clone(&events);
        let paste_sup = Arc::clone(&suppressor);
        let paste_elapsed = Arc::clone(&elapsed);

        dispatcher
            .paste_autotype_with(
                "dictated text",
                || async move {
                    read_events.lock().unwrap().push((
                        "read".to_string(),
                        read_sup.is_suppressed(),
                        Instant::now(),
                    ));
                    Ok("previous clipboard".to_string())
                },
                |text| {
                    let write_events = Arc::clone(&write_events);
                    let write_sup = Arc::clone(&write_sup);
                    let write_elapsed = Arc::clone(&write_elapsed);
                    async move {
                        let delta = if text == "dictated text" {
                            Duration::from_millis(100)
                        } else {
                            Duration::from_millis(50)
                        };
                        *write_elapsed.lock().unwrap() += delta;
                        write_events.lock().unwrap().push((
                            format!("write:{text}"),
                            write_sup.is_suppressed(),
                            Instant::now(),
                        ));
                        Ok(())
                    }
                },
                || async move {
                    *paste_elapsed.lock().unwrap() += Duration::from_millis(300);
                    paste_events.lock().unwrap().push((
                        "paste".to_string(),
                        paste_sup.is_suppressed(),
                        Instant::now(),
                    ));
                    Ok(())
                },
                Duration::from_millis(10),
                Duration::from_millis(300),
            )
            .await
            .unwrap();

        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 4);
        assert_eq!(recorded[0].0, "read");
        assert!(recorded[0].1, "suppressor must be active before reading");
        assert_eq!(recorded[1].0, "write:dictated text");
        assert!(
            recorded[1].1,
            "suppressor must be active during dictated write at 100ms"
        );
        assert_eq!(recorded[2].0, "paste");
        assert!(
            recorded[2].1,
            "suppressor must remain active during paste at 400ms"
        );
        assert_eq!(recorded[3].0, "write:previous clipboard");
        assert!(
            recorded[3].1,
            "suppressor must remain active during clipboard restore at 450ms"
        );
        assert!(
            recorded[3].2.duration_since(recorded[2].2) >= Duration::from_millis(290),
            "restore should wait ~300ms after paste"
        );

        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(450));
        assert!(
            suppressor.is_suppressed(),
            "suppressor must remain active immediately after restore (450ms)"
        );
        *elapsed.lock().unwrap() += Duration::from_millis(749);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(1199));
        assert!(
            suppressor.is_suppressed(),
            "suppressor must remain active at 749ms after restore (1199ms)"
        );
        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(1200));
        assert!(
            !suppressor.is_suppressed(),
            "suppressor must expire at 750ms after restore (1200ms)"
        );
        assert!(
            !suppressor.is_text_suppressed("unrelated text"),
            "unrelated text must not stay suppressed after 750ms cooldown"
        );
        // Content-hash layer stays active past the 750ms guard:
        // prev was registered at t=400ms with 2s TTL (expires t=2400ms),
        // dictated text was registered at t=0ms with 3s TTL (expires t=3000ms).
        assert!(suppressor.is_text_suppressed("previous clipboard"));
        assert!(suppressor.is_text_suppressed("dictated text"));

        *elapsed.lock().unwrap() += Duration::from_millis(1199);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(2399));
        assert!(suppressor.is_text_suppressed("previous clipboard"));
        assert!(suppressor.is_text_suppressed("dictated text"));

        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(2400));
        assert!(!suppressor.is_text_suppressed("previous clipboard"));
        assert!(suppressor.is_text_suppressed("dictated text"));

        *elapsed.lock().unwrap() += Duration::from_millis(599);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(2999));
        assert!(suppressor.is_text_suppressed("dictated text"));

        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(3000));
        assert!(!suppressor.is_text_suppressed("dictated text"));
    }

    #[tokio::test]
    async fn paste_autotype_keeps_suppression_across_restore_on_paste_error() {
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        use koe_copylite_core::ClipboardSuppressor;

        let base = Instant::now();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let elapsed_for_clock = Arc::clone(&elapsed);
        let clock = Arc::new(move || base + *elapsed_for_clock.lock().unwrap());
        let suppressor = Arc::new(ClipboardSuppressor::with_clock(clock));
        let dispatcher = WaylandOutputDispatcher::with_clipboard_suppressor(Arc::clone(&suppressor));

        let restored_while_suppressed = Arc::new(Mutex::new(Vec::new()));
        let write_log = Arc::clone(&restored_while_suppressed);
        let write_sup = Arc::clone(&suppressor);
        let write_elapsed = Arc::clone(&elapsed);
        let paste_elapsed = Arc::clone(&elapsed);
        let paste_sup = Arc::clone(&suppressor);
        let paste_suppressed = Arc::new(Mutex::new(false));
        let paste_suppressed_ref = Arc::clone(&paste_suppressed);

        let err = dispatcher
            .paste_autotype_with(
                "dictated text",
                || async { Ok("previous clipboard".to_string()) },
                |text| {
                    let write_log = Arc::clone(&write_log);
                    let write_sup = Arc::clone(&write_sup);
                    let write_elapsed = Arc::clone(&write_elapsed);
                    async move {
                        let delta = if text == "dictated text" {
                            Duration::from_millis(200)
                        } else {
                            Duration::from_millis(50)
                        };
                        *write_elapsed.lock().unwrap() += delta;
                        write_log.lock().unwrap().push((text, write_sup.is_suppressed()));
                        Ok(())
                    }
                },
                || async move {
                    *paste_elapsed.lock().unwrap() += Duration::from_millis(200);
                    *paste_suppressed_ref.lock().unwrap() = paste_sup.is_suppressed();
                    Err("uinput unavailable".to_string())
                },
                Duration::from_millis(0),
                Duration::from_millis(300),
            )
            .await
            .unwrap_err();

        assert!(err.contains("simulate paste: uinput unavailable"));
        assert!(
            *paste_suppressed.lock().unwrap(),
            "suppressor must remain active during failing paste at 400ms"
        );
        assert_eq!(
            *restored_while_suppressed.lock().unwrap(),
            vec![
                ("dictated text".to_string(), true),
                ("previous clipboard".to_string(), true),
            ]
        );
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(450));
        assert!(suppressor.is_suppressed());
        *elapsed.lock().unwrap() += Duration::from_millis(749);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(1199));
        assert!(suppressor.is_suppressed());
        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(1200));
        assert!(!suppressor.is_suppressed());
        assert!(!suppressor.is_text_suppressed("unrelated text"));
        assert!(suppressor.is_text_suppressed("previous clipboard"));
        assert!(suppressor.is_text_suppressed("dictated text"));
    }

    #[tokio::test]
    async fn copy_clipboard_suppresses_dictated_text_with_cooldown_and_3s_hash() {
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        use koe_copylite_core::ClipboardSuppressor;

        let base = Instant::now();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let elapsed_for_clock = Arc::clone(&elapsed);
        let clock = Arc::new(move || base + *elapsed_for_clock.lock().unwrap());
        let suppressor = Arc::new(ClipboardSuppressor::with_clock(clock));
        let dispatcher = WaylandOutputDispatcher::with_clipboard_suppressor(Arc::clone(&suppressor));

        let observed = Arc::new(Mutex::new(None));
        let observed_ref = Arc::clone(&observed);
        let sup_ref = Arc::clone(&suppressor);
        let elapsed_ref = Arc::clone(&elapsed);

        dispatcher
            .copy_clipboard_with("voice copy output", |text| async move {
                *elapsed_ref.lock().unwrap() += Duration::from_millis(50);
                *observed_ref.lock().unwrap() = Some((text, sup_ref.is_suppressed()));
                Ok(())
            })
            .await
            .unwrap();

        assert_eq!(
            *observed.lock().unwrap(),
            Some(("voice copy output".to_string(), true))
        );
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(50));
        assert!(suppressor.is_suppressed());

        *elapsed.lock().unwrap() += Duration::from_millis(749);
        assert!(suppressor.is_suppressed());

        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(800));
        assert!(!suppressor.is_suppressed());
        assert!(!suppressor.is_text_suppressed("other text"));
        assert!(
            suppressor.is_text_suppressed("voice copy output"),
            "dictated copy output must remain suppressed past 750ms cooldown"
        );

        *elapsed.lock().unwrap() += Duration::from_millis(2199);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(2999));
        assert!(suppressor.is_text_suppressed("voice copy output"));

        *elapsed.lock().unwrap() += Duration::from_millis(1);
        assert_eq!(*elapsed.lock().unwrap(), Duration::from_millis(3000));
        assert!(!suppressor.is_text_suppressed("voice copy output"));
    }
}
