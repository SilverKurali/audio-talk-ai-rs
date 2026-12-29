pub mod autostart;
pub mod dbus_shell;
pub mod tray_icon;
pub mod viewmodel;

pub use autostart::{
    autostart_file_path, is_autostart_enabled, is_autostart_enabled_at, sync_autostart,
    sync_autostart_at,
};
pub use dbus_shell::{
    CAPSULE_PARTIAL_MAX_CHARS, SHELL_BUS_NAME, SHELL_OBJECT_PATH, ShellCommand, ShellSnapshot,
    SnapshotTuple, spawn_shell_dbus_service,
};
pub use tray_icon::{CompositeTrayState, render_tray_icon_argb32};
pub use viewmodel::{
    DoctorSummary, VoiceDoubaoForm, apply_voice_and_doubao_form, can_offer_enable_extension,
    filter_history, format_history_export_json, format_history_export_txt, gdk_key_to_combo,
    summarize_doctor_report, truncate_capsule_text,
};
