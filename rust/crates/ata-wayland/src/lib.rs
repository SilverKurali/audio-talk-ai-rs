pub mod autotype;
pub mod clipboard;
pub mod doctor;
pub mod env;
pub mod hotkey;
pub mod overlay;
pub mod recorder;

pub use autotype::{
    PasteStrategy, WaylandOutputDispatcher, select_paste_strategy,
    select_paste_strategy_for_desktop,
};
pub use clipboard::{clipboard_read, clipboard_write};
pub use doctor::{Check, DoctorReport, Severity, run_doctor};
pub use env::{desktop_info, is_gnome, is_kde_plasma, is_wayland_session};
pub use hotkey::{
    EvdevHotkeyBackend, EvdevHotkeyHandle, EvdevProcessor, evdev_code_to_keycode,
};
pub use overlay::{
    OverlayError, OverlayVisual, render_capsule_argb8888, spawn_overlay_task, visual_for_status,
};
pub use recorder::{
    RecorderCommandSpec, WaylandRecorderFactory, apply_gain_s16le, parse_alsa_devices,
    parse_pactl_sources, parse_wpctl_sources, select_recorder_command,
};
