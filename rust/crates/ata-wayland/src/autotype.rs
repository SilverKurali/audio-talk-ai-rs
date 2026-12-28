use std::fs::OpenOptions;
use std::io::Write;
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Stdio;
use std::time::Duration;

use ata_core::OutputDispatcher;
use async_trait::async_trait;
use tokio::process::Command;
use tracing::debug;

use crate::clipboard::{clipboard_read, clipboard_write};
use crate::env::{find_in_path, is_gnome, is_kde_plasma};

const UINPUT_DEV: &str = "/dev/uinput";
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const SYN_REPORT: u16 = 0x00;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_INSERT: u16 = 110;
const BUS_VIRTUAL: u16 = 0x06;
const UINPUT_MAX_NAME_SIZE: usize = 80;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteStrategy {
    Wtype,
    Uinput,
}

pub fn select_paste_strategy(is_kde: bool, has_wtype: bool) -> PasteStrategy {
    if !is_kde && has_wtype {
        PasteStrategy::Wtype
    } else {
        PasteStrategy::Uinput
    }
}

/// Selects the optimal Wayland paste backend taking into account compositors
/// (KDE Plasma KWin and Fedora Workstation GNOME Mutter) that do not expose
/// `zwp_virtual_keyboard_v1` required by `wtype`.
pub fn select_paste_strategy_for_desktop(
    is_kde: bool,
    is_gnome: bool,
    has_wtype: bool,
) -> PasteStrategy {
    if !is_kde && !is_gnome && has_wtype {
        PasteStrategy::Wtype
    } else {
        PasteStrategy::Uinput
    }
}

#[derive(Debug, Default, Clone)]
pub struct WaylandOutputDispatcher;

#[async_trait]
impl OutputDispatcher for WaylandOutputDispatcher {
    async fn copy_clipboard(&self, text: &str) -> Result<(), String> {
        clipboard_write(text, false).await
    }

    async fn paste_autotype(&self, text: &str) -> Result<(), String> {
        let orig = match clipboard_read().await {
            Ok(val) if !val.is_empty() && val != text => Some(val),
            Ok(_) => None,
            Err(err) => {
                debug!("could not read prior Wayland clipboard for restore: {err}");
                None
            }
        };

        let kde = is_kde_plasma();
        let gnome = is_gnome();
        // Set both CLIPBOARD and PRIMARY on non-KDE compositors (including GNOME),
        // since terminals and GTK apps may read PRIMARY on Shift+Insert.
        clipboard_write(text, !kde).await?;

        tokio::time::sleep(Duration::from_millis(50)).await;

        let has_wtype = find_in_path("wtype").is_some();
        let strategy = select_paste_strategy_for_desktop(kde, gnome, has_wtype);

        let paste_res = match strategy {
            PasteStrategy::Wtype => match run_wtype_shift_insert().await {
                Ok(()) => Ok(()),
                Err(wtype_err) => {
                    debug!("wtype failed ({wtype_err}), falling back to /dev/uinput");
                    run_uinput_shift_insert().await
                }
            },
            PasteStrategy::Uinput => run_uinput_shift_insert().await,
        };

        if let Err(err) = paste_res {
            if let Some(prev) = orig
                && let Err(rerr) = clipboard_write(&prev, false).await
            {
                debug!("failed to restore clipboard after paste failure: {rerr}");
            }
            return Err(format!("simulate paste: {err}"));
        }

        if let Some(prev) = orig {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Err(rerr) = clipboard_write(&prev, false).await {
                debug!("failed to restore Wayland clipboard: {rerr}");
            }
        }

        debug!(text_len = text.len(), ?strategy, "wayland autotype done");
        Ok(())
    }
}

async fn run_wtype_shift_insert() -> Result<(), String> {
    let status = Command::new("wtype")
        .args(["-M", "shift", "-k", "Insert", "-m", "shift"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(|e| format!("run wtype: {e}"))?;
    if !status.success() {
        return Err(format!("wtype exited with status {status}"));
    }
    Ok(())
}

async fn run_uinput_shift_insert() -> Result<(), String> {
    tokio::task::spawn_blocking(simulate_paste_uinput_blocking)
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

fn simulate_paste_uinput_blocking() -> Result<(), String> {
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
        let label = b"audio-talk-ai virtual keyboard";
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
    emit_key_and_syn(&mut file, KEY_LEFTSHIFT, 1)?;
    std::thread::sleep(Duration::from_millis(15));
    emit_key_and_syn(&mut file, KEY_INSERT, 1)?;
    std::thread::sleep(Duration::from_millis(15));
    emit_key_and_syn(&mut file, KEY_INSERT, 0)?;
    std::thread::sleep(Duration::from_millis(15));
    emit_key_and_syn(&mut file, KEY_LEFTSHIFT, 0)?;
    std::thread::sleep(Duration::from_millis(15));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_plasma_bypasses_wtype_for_uinput() {
        assert_eq!(select_paste_strategy(true, true), PasteStrategy::Uinput);
        assert_eq!(select_paste_strategy(false, true), PasteStrategy::Wtype);
        assert_eq!(select_paste_strategy(false, false), PasteStrategy::Uinput);
        assert_eq!(
            select_paste_strategy_for_desktop(false, true, true),
            PasteStrategy::Uinput
        );
        assert_eq!(
            select_paste_strategy_for_desktop(false, false, true),
            PasteStrategy::Wtype
        );
    }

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
}
