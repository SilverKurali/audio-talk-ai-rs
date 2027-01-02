mod appearance;
pub mod autostart;
pub mod clipboard_bridge;
mod companions;
mod desk_widgets;
pub mod dbus_shell;
pub mod page_about;
pub mod page_accuracy;
pub mod page_asr;
pub mod page_audio;
mod page_backpack;
pub mod page_clipboard;
mod page_commands;
pub mod page_doctor;
pub mod page_history;
mod page_projects;
mod page_report;
pub mod page_system;
pub mod page_voice;
mod voice_home;
pub mod scroll_top_fab;
pub mod search_index;
pub mod tray;
pub mod tray_icon;
pub mod updater;
pub mod viewmodel;
pub mod window;

use std::path::PathBuf;
use std::sync::Arc;

use ata_core::{AppState, AudioRecorderFactory, HistoryStore};
use ata_wayland::DoctorReport;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

pub use autostart::{
    autostart_file_path, is_autostart_enabled, is_autostart_enabled_at, sync_autostart,
    sync_autostart_at,
};
pub use clipboard_bridge::{
    ClipboardBridgeCmd, ClipboardBridgeEvent, KOE_CLIPBOARD_BRIDGE_BUS_NAME,
    KOE_CLIPBOARD_BRIDGE_INTERFACE, KOE_CLIPBOARD_BRIDGE_OBJECT_PATH,
    KOE_CLIPBOARD_POPUP_TITLE, PayloadKind, ToggleSnapshot, has_sensitive_hint,
    placement_from_toggle, select_payload_mime, should_capture_clipboard, should_commit_capture,
    should_skip_for_sensitive_hint, spawn_clipboard_bridge_task,
};
pub use dbus_shell::{
    CAPSULE_PARTIAL_MAX_CHARS, SHELL_BUS_NAME, SHELL_OBJECT_PATH, ShellCommand, ShellSnapshot,
    SnapshotTuple, spawn_shell_dbus_service,
};
pub use koe_copylite_core::{ClipboardStore, ClipboardSuppressor};
pub use page_clipboard::format_portal_shortcut_status;
pub use search_index::{SEARCH_ENTRIES, SearchEntry, filter_search_entries};
pub use tray::{
    KoeTray, should_run_fallback_tray, spawn_fallback_tray_task, tray_state_from_snapshot,
    tray_status_label,
};
pub use tray_icon::{CompositeTrayState, render_tray_icon_argb32};
pub use viewmodel::{
    ASR_PROVIDER_ORDER, AsrEngineForm, DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS, DoctorSummary,
    GdkCaptureOutcome, MAX_CUSTOM_COMMAND_TIMEOUT_MS, MAX_HOTWORDS,
    MIN_CUSTOM_COMMAND_TIMEOUT_MS, VIBE_CODING_HOTWORDS, VIBE_CODING_REPLACEMENTS,
    VoiceDoubaoForm, active_engine_display_subtitle, apply_about_update_patch,
    apply_accuracy_patch, apply_asr_provider_patch, apply_audio_patch, apply_context_prompt_patch,
    apply_doubao_patch, apply_hotwords_patch, apply_replacements_patch,
    apply_system_appearance_patch, apply_voice_and_doubao_form, apply_voice_control_patch,
    can_offer_enable_extension, capture_gdk_hotkey, doubao_resource_preset_index, filter_history,
    format_history_export_json, format_history_export_txt, format_hotwords_multiline,
    format_replacements_text, gdk_key_to_combo, merge_hotwords_text, merge_replacements_text,
    parse_hotwords_text, parse_replacements_text, provider_category_label, provider_combo_label,
    provider_default_strip_diarization, provider_default_url_and_model, summarize_doctor_report,
    truncate_capsule_text,
};
pub use window::{
    page_index_and_title, page_name_and_title_for_index, run_gtk_app,
    sidebar_group_boundary_before,
};

#[derive(Debug, Clone)]
pub enum BackendCommand {
    RecheckDoctor,
    CancelRecording,
    RetryRecording,
    Quit,
}

pub struct AppLaunchHooks {
    pub state: Arc<AppState>,
    pub history: Arc<HistoryStore>,
    pub clipboard_store: Arc<ClipboardStore>,
    pub clipboard_suppressor: Arc<ClipboardSuppressor>,
    pub recorder_factory: Arc<dyn AudioRecorderFactory>,
    pub doctor_rx: watch::Receiver<DoctorReport>,
    pub history_changed_rx: watch::Receiver<u64>,
    pub config_path: PathBuf,
    pub key_path: Option<PathBuf>,
    pub backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
    pub shutdown: CancellationToken,
    pub tokio_handle: tokio::runtime::Handle,
}
