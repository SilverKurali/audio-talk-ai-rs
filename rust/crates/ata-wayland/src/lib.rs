pub mod autotype;
pub mod clipboard;
pub mod doctor;
pub mod env;
pub mod hotkey;
pub mod recorder;
mod voice_preview;

pub use autotype::{WaylandOutputDispatcher, simulate_paste_shortcut_uinput};
pub use clipboard::{clipboard_read, clipboard_write};
pub use doctor::{
    Check, DoctorReport, Severity, check_asr_config, check_fedora_os_release,
    check_gnome_extension, check_gnome_extension_status, check_secret_encryption, check_uinput,
    run_doctor,
};
pub use env::{
    FedoraRelease, GNOME_EXTENSION_UUID, GnomeExtensionStatus, classify_gnome_extension,
    desktop_info, detect_koe_gnome_extension, enable_koe_gnome_extension, find_in_path, is_gnome,
    is_supported_fedora_44_45, is_wayland_session, parse_os_release, read_host_os_release,
};
pub use hotkey::{
    EvdevHotkeyBackend, EvdevHotkeyHandle, EvdevProcessor, evdev_code_to_keycode,
    probe_readable_keyboard,
};
pub use recorder::{
    RecorderCommandSpec, WaylandRecorderFactory, apply_gain_s16le, parse_alsa_devices,
    parse_pactl_sources, parse_wpctl_sources, select_recorder_command,
};
