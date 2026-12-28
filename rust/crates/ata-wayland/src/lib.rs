pub mod clipboard;
pub mod env;
pub mod recorder;

pub use clipboard::{clipboard_read, clipboard_write};
pub use env::{desktop_info, is_gnome, is_kde_plasma, is_wayland_session};
pub use recorder::{
    RecorderCommandSpec, WaylandRecorderFactory, apply_gain_s16le, parse_alsa_devices,
    parse_pactl_sources, parse_wpctl_sources, select_recorder_command,
};
