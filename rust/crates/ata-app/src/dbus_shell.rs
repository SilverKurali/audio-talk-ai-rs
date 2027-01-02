use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use ata_core::{Config, VoiceState, VoiceStatus};
use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use zbus::object_server::SignalEmitter;

use crate::viewmodel::truncate_capsule_text;

pub const SHELL_BUS_NAME: &str = "org.silverkurali.Koe.Shell";
pub const SHELL_OBJECT_PATH: &str = "/org/silverkurali/Koe/Shell";
pub const CAPSULE_PARTIAL_MAX_CHARS: usize = 36;

pub type SnapshotTuple = (
    String,
    String,
    String,
    String,
    bool,
    bool,
    bool,
    bool,
    String,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSnapshot {
    pub state: String,
    pub detail: String,
    pub partial_text: String,
    pub hotkey: String,
    pub voice_enabled: bool,
    pub auto_submit: bool,
    pub autostart: bool,
    pub capsule_enabled: bool,
    pub capsule_position: String,
}

impl Default for ShellSnapshot {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            detail: String::new(),
            partial_text: String::new(),
            hotkey: "F9".to_string(),
            voice_enabled: true,
            auto_submit: true,
            autostart: false,
            capsule_enabled: true,
            capsule_position: "bottom-center".to_string(),
        }
    }
}

impl ShellSnapshot {
    pub(crate) fn from_live(
        doctor_healthy: bool,
        status: &VoiceStatus,
        partial: &str,
        cfg: &Config,
        app: &ata_core::AppState,
    ) -> Self {
        if app.desk.private_preview() {
            let mut snapshot = Self::from_parts(doctor_healthy, status, "", cfg);
            if doctor_healthy && status.state == VoiceState::Recording {
                snapshot.detail = "填表中 · 只写入当前项".into();
            }
            return snapshot;
        }
        if !doctor_healthy
            || !matches!(
                status.state,
                VoiceState::Recording | VoiceState::Stopping | VoiceState::StoppingDelayed
            )
        {
            return Self::from_parts(doctor_healthy, status, partial, cfg);
        }
        let corrected = app.resay(partial);
        let mut snapshot = Self::from_parts(true, status, &corrected.text, cfg);
        if status.state == VoiceState::Recording
            && let Some(term) = corrected.hint()
            && !snapshot.detail.starts_with("已倒带 · ")
        {
            snapshot.detail = format!("已纠正 · {term}");
        }
        snapshot
    }

    pub fn from_parts(
        doctor_healthy: bool,
        status: &VoiceStatus,
        partial_text: &str,
        cfg: &Config,
    ) -> Self {
        let (state, detail, partial_text) = if !doctor_healthy {
            (
                "doctor_error".to_string(),
                "需要处理环境诊断".to_string(),
                String::new(),
            )
        } else {
            let state = match status.state {
                VoiceState::Idle => "idle",
                VoiceState::Connecting => "connecting",
                VoiceState::Recording => "recording",
                VoiceState::StoppingDelayed => "stopping_delayed",
                VoiceState::Stopping => "stopping",
                VoiceState::Error => "error",
            };
            let (text, correction) =
                ata_core::rewind::correct_times_with(partial_text, &cfg.voice.commands.active());
            let detail = match (status.state, correction) {
                (VoiceState::Recording, Some(change)) => {
                    format!("已倒带 · {}", truncate_capsule_text(change, 12))
                }
                _ => status.detail.clone(),
            };
            (
                state.to_string(),
                detail,
                truncate_capsule_text(&text, CAPSULE_PARTIAL_MAX_CHARS),
            )
        };

        let capsule_position = if cfg.app.capsule_position == "top-center" {
            "top-center".to_string()
        } else {
            "bottom-center".to_string()
        };

        Self {
            state,
            detail,
            partial_text,
            hotkey: cfg.voice.push_to_talk.clone(),
            voice_enabled: cfg.voice.enabled,
            auto_submit: cfg.voice.auto_submit,
            autostart: cfg.app.autostart,
            capsule_enabled: cfg.app.capsule_enabled,
            capsule_position,
        }
    }

    pub fn to_dbus_tuple(&self) -> SnapshotTuple {
        (
            self.state.clone(),
            self.detail.clone(),
            self.partial_text.clone(),
            self.hotkey.clone(),
            self.voice_enabled,
            self.auto_submit,
            self.autostart,
            self.capsule_enabled,
            self.capsule_position.clone(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellCommand {
    ToggleWindow,
    ShowDiagnostics,
    OpenClipboardPage,
    SetVoiceEnabled(bool),
    SetAutoSubmit(bool),
    SetAutostart(bool),
    Quit,
}

#[derive(Default)]
struct ExtensionOwners {
    senders: HashSet<String>,
    anonymous: bool,
}

impl ExtensionOwners {
    fn is_attached(&self) -> bool {
        self.anonymous || !self.senders.is_empty()
    }
}

struct ShellDbusInterface {
    snapshot: Arc<Mutex<ShellSnapshot>>,
    cmd_tx: mpsc::UnboundedSender<ShellCommand>,
    ext_attached_tx: watch::Sender<bool>,
    owners: Arc<Mutex<ExtensionOwners>>,
}

impl ShellDbusInterface {
    fn new(
        snapshot: Arc<Mutex<ShellSnapshot>>,
        cmd_tx: mpsc::UnboundedSender<ShellCommand>,
        ext_attached_tx: watch::Sender<bool>,
        owners: Arc<Mutex<ExtensionOwners>>,
    ) -> Self {
        Self {
            snapshot,
            cmd_tx,
            ext_attached_tx,
            owners,
        }
    }

    fn current_snapshot(&self) -> ShellSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn record_extension_registration(&self, active: bool, sender: Option<String>) {
        let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        if active {
            if let Some(name) = sender {
                owners.senders.insert(name);
            } else {
                owners.anonymous = true;
            }
            self.ext_attached_tx.send_replace(true);
        } else {
            owners.senders.clear();
            owners.anonymous = false;
            self.ext_attached_tx.send_replace(false);
        }
    }

    fn handle_owner_vanished(
        owners: &Arc<Mutex<ExtensionOwners>>,
        ext_attached_tx: &watch::Sender<bool>,
        bus_name: &str,
    ) {
        let mut guard = owners.lock().unwrap_or_else(|e| e.into_inner());
        if guard.senders.remove(bus_name) && !guard.is_attached() {
            debug!(%bus_name, "GNOME Shell extension owner vanished; resuming fallback tray");
            ext_attached_tx.send_replace(false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
mod dbus_iface {
    use super::*;

    #[zbus::interface(name = "org.silverkurali.Koe.Shell")]
    impl ShellDbusInterface {
        #[zbus(out_args(
            "state",
            "detail",
            "partial_text",
            "hotkey",
            "voice_enabled",
            "auto_submit",
            "autostart",
            "capsule_enabled",
            "capsule_position"
        ))]
        #[allow(clippy::type_complexity)]
        fn get_snapshot(
            &self,
        ) -> (
            String,
            String,
            String,
            String,
            bool,
            bool,
            bool,
            bool,
            String,
        ) {
            self.current_snapshot().to_dbus_tuple()
        }

        pub(super) fn toggle_window(&self) {
            let _ = self.cmd_tx.send(ShellCommand::ToggleWindow);
        }

        pub(super) fn show_diagnostics(&self) {
            let _ = self.cmd_tx.send(ShellCommand::ShowDiagnostics);
        }

        pub(super) fn open_clipboard_page(&self) {
            let _ = self.cmd_tx.send(ShellCommand::OpenClipboardPage);
        }

        pub(super) fn set_voice_enabled(&self, enabled: bool) {
            let _ = self.cmd_tx.send(ShellCommand::SetVoiceEnabled(enabled));
        }

        pub(super) fn set_auto_submit(&self, enabled: bool) {
            let _ = self.cmd_tx.send(ShellCommand::SetAutoSubmit(enabled));
        }

        pub(super) fn set_autostart(&self, enabled: bool) {
            let _ = self.cmd_tx.send(ShellCommand::SetAutostart(enabled));
        }

        pub(super) fn quit(&self) {
            let _ = self.cmd_tx.send(ShellCommand::Quit);
        }

        fn register_extension(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            active: bool,
        ) {
            let sender = header.sender().map(|s| s.to_string());
            debug!(active, ?sender, "GNOME Shell extension RegisterExtension");
            self.record_extension_registration(active, sender);
        }

        #[zbus(signal)]
        pub(super) async fn snapshot_changed(
            emitter: &SignalEmitter<'_>,
            state: &str,
            detail: &str,
            partial_text: &str,
            hotkey: &str,
            voice_enabled: bool,
            auto_submit: bool,
            autostart: bool,
            capsule_enabled: bool,
            capsule_position: &str,
        ) -> zbus::Result<()>;

        #[zbus(property)]
        fn state(&self) -> String {
            self.current_snapshot().state
        }

        #[zbus(property)]
        fn detail(&self) -> String {
            self.current_snapshot().detail
        }

        #[zbus(property)]
        fn partial_text(&self) -> String {
            self.current_snapshot().partial_text
        }

        #[zbus(property)]
        fn hotkey(&self) -> String {
            self.current_snapshot().hotkey
        }

        #[zbus(property)]
        fn voice_enabled(&self) -> bool {
            self.current_snapshot().voice_enabled
        }

        #[zbus(property)]
        fn auto_submit(&self) -> bool {
            self.current_snapshot().auto_submit
        }

        #[zbus(property)]
        fn autostart(&self) -> bool {
            self.current_snapshot().autostart
        }

        #[zbus(property)]
        fn capsule_enabled(&self) -> bool {
            self.current_snapshot().capsule_enabled
        }

        #[zbus(property)]
        fn capsule_position(&self) -> String {
            self.current_snapshot().capsule_position
        }
    }
}

pub fn spawn_shell_dbus_service(
    mut snapshot_rx: watch::Receiver<ShellSnapshot>,
    cmd_tx: mpsc::UnboundedSender<ShellCommand>,
    ext_attached_tx: watch::Sender<bool>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let initial = snapshot_rx.borrow_and_update().clone();
        let shared_snapshot = Arc::new(Mutex::new(initial));
        let owners = Arc::new(Mutex::new(ExtensionOwners::default()));

        let iface = ShellDbusInterface::new(
            shared_snapshot.clone(),
            cmd_tx,
            ext_attached_tx.clone(),
            owners.clone(),
        );

        let conn = match zbus::connection::Builder::session() {
            Ok(builder) => match builder.serve_at(SHELL_OBJECT_PATH, iface) {
                Ok(b) => match b.build().await {
                    Ok(c) => c,
                    Err(err) => {
                        warn!(error = %err, "failed to start Session D-Bus shell bridge");
                        ext_attached_tx.send_replace(false);
                        return;
                    }
                },
                Err(err) => {
                    warn!(error = %err, "failed to register D-Bus shell object");
                    ext_attached_tx.send_replace(false);
                    return;
                }
            },
            Err(err) => {
                warn!(error = %err, "Session D-Bus unavailable; shell bridge disabled");
                ext_attached_tx.send_replace(false);
                return;
            }
        };

        // Subscribe to NameOwnerChanged BEFORE advertising SHELL_BUS_NAME so an extension
        // registering and disconnecting immediately after startup is never missed.
        let mut owner_changes = match zbus::fdo::DBusProxy::new(&conn).await {
            Ok(proxy) => match proxy.receive_name_owner_changed().await {
                Ok(stream) => Some(stream),
                Err(err) => {
                    warn!(error = %err, "failed to subscribe to D-Bus NameOwnerChanged");
                    None
                }
            },
            Err(err) => {
                warn!(error = %err, "failed to create org.freedesktop.DBus proxy");
                None
            }
        };

        if let Err(err) = conn.request_name(SHELL_BUS_NAME).await {
            warn!(error = %err, "failed to request D-Bus shell bus name");
            ext_attached_tx.send_replace(false);
            return;
        }

        info!(bus = SHELL_BUS_NAME, path = SHELL_OBJECT_PATH, "Session D-Bus shell bridge started");

        let iface_ref = match conn
            .object_server()
            .interface::<_, ShellDbusInterface>(SHELL_OBJECT_PATH)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                warn!(error = %err, "failed to obtain D-Bus shell interface reference");
                ext_attached_tx.send_replace(false);
                return;
            }
        };

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                changed = snapshot_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let snap = snapshot_rx.borrow_and_update().clone();
                    {
                        let mut guard = shared_snapshot.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = snap.clone();
                    }
                    if let Err(err) = ShellDbusInterface::snapshot_changed(
                        iface_ref.signal_emitter(),
                        &snap.state,
                        &snap.detail,
                        &snap.partial_text,
                        &snap.hotkey,
                        snap.voice_enabled,
                        snap.auto_submit,
                        snap.autostart,
                        snap.capsule_enabled,
                        &snap.capsule_position,
                    )
                    .await
                    {
                        debug!(error = %err, "failed to emit SnapshotChanged signal");
                    }
                }
                maybe_sig = async {
                    match owner_changes.as_mut() {
                        Some(stream) => stream.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let Some(sig) = maybe_sig else {
                        owner_changes = None;
                        continue;
                    };
                    if let Ok(args) = sig.args() {
                        let vanished = args
                            .new_owner()
                            .as_ref()
                            .is_none_or(|owner| owner.as_str().is_empty());
                        if vanished {
                            ShellDbusInterface::handle_owner_vanished(
                                &owners,
                                &ext_attached_tx,
                                args.name().as_str(),
                            );
                        }
                    }
                }
            }
        }

        ext_attached_tx.send_replace(false);
    })
}

#[cfg(test)]
mod tests {
    use ata_core::VoiceState;
    use zbus::object_server::Interface;

    use super::*;

    #[test]
    fn command_rewind_caption_uses_the_configured_phrase() {
        let mut cfg = Config::default();
        cfg.voice.commands.rewind = "重新定时".into();
        let rec = VoiceStatus {
            state: VoiceState::Recording,
            recording: true,
            ..VoiceStatus::default()
        };
        let snap = ShellSnapshot::from_parts(true, &rec, "三点开会，重新，定时，四点。", &cfg);
        assert_eq!(snap.detail, "已倒带 · 四点");
        assert_eq!(snap.partial_text, "四点开会。");
        let whole = "一二三四五六七八九十。重新定时，上一句改成先编译项目再运行所有回归测试然后核对打包结果。";
        let updated = ShellSnapshot::from_parts(true, &rec, whole, &cfg);
        assert_eq!(updated.partial_text, "先编译项目再运行所有回归测试然后核对打包结果。");
        assert!(updated.detail.starts_with("已倒带 · "));
        assert!(updated.detail.chars().count() <= 18);
        let old = "三点开会，倒带，四点。";
        assert_eq!(
            ShellSnapshot::from_parts(true, &rec, old, &cfg).partial_text,
            old
        );
    }

    #[test]
    fn draft_answers_do_not_broadcast_through_the_shell_snapshot() {
        let cfg = Config::default();
        let dir = tempfile::tempdir().unwrap();
        let app = ata_core::AppState::new(cfg.clone(), dir.path().join("stats.json"));
        let ticket = app.desk.capture();
        let status = VoiceStatus {
            state: VoiceState::Recording,
            ..Default::default()
        };
        let live = ShellSnapshot::from_live(true, &status, "错误日志内容", &cfg, &app);
        assert!(live.partial_text.is_empty());
        assert!(live.detail.contains("填表"));
        app.desk.pause(ticket);
        assert_eq!(
            ShellSnapshot::from_live(true, &status, "普通听写", &cfg, &app).partial_text,
            "普通听写"
        );
    }

    #[test]
    fn resay_preview_recomputes_revisions_and_keeps_errors_and_time_feedback() {
        let cfg = Config::default();
        let dir = tempfile::tempdir().unwrap();
        let app = ata_core::AppState::new(cfg.clone(), dir.path().join("stats.json"));
        let mut rec = VoiceStatus {
            state: VoiceState::Recording,
            detail: "录音中".into(),
            ..VoiceStatus::default()
        };
        let snapshot = |raw: &str, status: &VoiceStatus| {
            ShellSnapshot::from_live(true, status, raw, &cfg, &app)
        };
        let raw = "切换到微蓝，Wayland。";
        for _ in 0..4 {
            let snap = snapshot(raw, &rec);
            assert_eq!(snap.partial_text, "切换到 Wayland。");
            assert_eq!(snap.detail, "已纠正 · Wayland");
        }
        for revised in ["切换到微蓝。", "切换到微蓝，WaylandHelper。"] {
            let snap = snapshot(revised, &rec);
            assert_eq!(snap.partial_text, revised);
            assert_eq!(snap.detail, rec.detail);
        }
        let both = snapshot("切换到微蓝，Wayland。三点开会，倒带，四点", &rec);
        assert_eq!(both.detail, "已倒带 · 四点");
        assert_eq!(both.partial_text, "切换到 Wayland。四点开会");
        rec.state = VoiceState::Error;
        rec.detail = "连接断开".into();
        assert_eq!(snapshot(raw, &rec).detail, "连接断开");
    }

    #[test]
    fn rewind_streaming_correction_tracks_asr_revisions_without_changing_errors() {
        let cfg = Config::default();
        let mut rec = VoiceStatus {
            state: VoiceState::Recording,
            detail: "录音中".into(),
            recording: true,
            ..VoiceStatus::default()
        };
        let raw = "明天下午三点开会，倒带，四点";
        let snap = ShellSnapshot::from_parts(true, &rec, raw, &cfg);
        assert_eq!(snap.partial_text, "明天下午四点开会");
        assert_eq!(snap.detail, "已倒带 · 四点");
        let revision = "明天下午三点开会，倒带，四点还有别的事";
        let snap = ShellSnapshot::from_parts(true, &rec, revision, &cfg);
        assert_eq!(snap.partial_text, revision);
        assert_eq!(snap.detail, rec.detail);
        rec.state = VoiceState::Error;
        rec.detail = "连接失败".into();
        assert_eq!(
            ShellSnapshot::from_parts(true, &rec, raw, &cfg).detail,
            rec.detail
        );
    }

    #[test]
    fn snapshot_maps_doctor_unhealthy_and_partial_text_truncation() {
        let mut cfg = Config::default();
        cfg.voice.push_to_talk = "Alt+F8".to_string();
        cfg.voice.enabled = true;
        cfg.voice.auto_submit = false;
        cfg.app.autostart = true;
        cfg.app.capsule_enabled = true;
        cfg.app.capsule_position = "top-center".to_string();

        let idle_status = VoiceStatus::default();
        let unhealthy = ShellSnapshot::from_parts(false, &idle_status, "不应该显示", &cfg);
        assert_eq!(unhealthy.state, "doctor_error");
        assert!(unhealthy.partial_text.is_empty());
        assert_eq!(unhealthy.hotkey, "Alt+F8");
        assert!(unhealthy.voice_enabled);
        assert!(!unhealthy.auto_submit);
        assert!(unhealthy.autostart);
        assert!(unhealthy.capsule_enabled);
        assert_eq!(unhealthy.capsule_position, "top-center");

        let long_cjk = "测试流式语音识别实时字幕预览功能这是一段非常长的中文文本用来验证字符边界安全截断效果一共超过五十个汉字";
        let rec_status = VoiceStatus {
            state: VoiceState::Recording,
            detail: "录音中".to_string(),
            recording: true,
            ..VoiceStatus::default()
        };
        let recording = ShellSnapshot::from_parts(true, &rec_status, long_cjk, &cfg);
        assert_eq!(recording.state, "recording");
        assert!(recording.partial_text.starts_with('…'));
        assert_eq!(
            recording.partial_text.chars().count(),
            CAPSULE_PARTIAL_MAX_CHARS
        );

        let tuple = recording.to_dbus_tuple();
        assert_eq!(tuple.0, "recording");
        assert_eq!(tuple.2, recording.partial_text);
        assert_eq!(tuple.3, "Alt+F8");
        assert!(tuple.4);
        assert!(!tuple.5);
        assert!(tuple.6);
        assert!(tuple.7);
        assert_eq!(tuple.8, "top-center");
    }

    #[test]
    fn dbus_interface_introspection_and_extension_owner_tracking_match_extension_js() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (ext_tx, ext_rx) = watch::channel(false);
        let snap = Arc::new(Mutex::new(ShellSnapshot::default()));
        let owners = Arc::new(Mutex::new(ExtensionOwners::default()));

        let iface = ShellDbusInterface::new(snap, cmd_tx, ext_tx.clone(), owners.clone());

        // Verify D-Bus introspection XML matches extension.js contract byte-for-byte.
        let mut xml = String::new();
        iface.introspect_to_writer(&mut xml, 0);
        assert!(xml.contains(r#"interface name="org.silverkurali.Koe.Shell""#));
        for method in [
            "GetSnapshot",
            "ToggleWindow",
            "ShowDiagnostics",
            "OpenClipboardPage",
            "SetVoiceEnabled",
            "SetAutoSubmit",
            "SetAutostart",
            "Quit",
            "RegisterExtension",
        ] {
            assert!(
                xml.contains(&format!(r#"method name="{method}""#)),
                "missing D-Bus method {method} in XML:\n{xml}"
            );
        }
        assert!(
            xml.contains(r#"signal name="SnapshotChanged""#),
            "missing SnapshotChanged signal in XML:\n{xml}"
        );
        // Verify GetSnapshot returns 9 out args matching (ssssbbbbs) expected by extension.js.
        let get_snap_block = xml
            .split(r#"method name="GetSnapshot""#)
            .nth(1)
            .and_then(|s| s.split("</method>").next())
            .expect("GetSnapshot method block");
        let get_snap_types: String = get_snap_block
            .lines()
            .filter_map(|line| {
                let after = line.split(r#"type=""#).nth(1)?;
                after.split('"').next()
            })
            .collect();
        assert_eq!(get_snap_types, "ssssbbbbs", "GetSnapshot XML:\n{get_snap_block}");

        // Verify SnapshotChanged signal emits exact (ssssbbbbs) signature expected by extension.js.
        let sig_block = xml
            .split(r#"signal name="SnapshotChanged""#)
            .nth(1)
            .and_then(|s| s.split("</signal>").next())
            .expect("SnapshotChanged signal block");
        let sig_types: String = sig_block
            .lines()
            .filter_map(|line| {
                let after = line.split(r#"type=""#).nth(1)?;
                after.split('"').next()
            })
            .collect();
        assert_eq!(sig_types, "ssssbbbbs", "SnapshotChanged XML:\n{sig_block}");

        // Verify RegisterExtension takes a single boolean (b).
        let reg_block = xml
            .split(r#"method name="RegisterExtension""#)
            .nth(1)
            .and_then(|s| s.split("</method>").next())
            .expect("RegisterExtension method block");
        assert!(reg_block.contains(r#"type="b""#), "RegisterExtension XML:\n{reg_block}");

        // Verify OpenClipboardPage takes no arguments.
        let open_clip_block = xml
            .split(r#"method name="OpenClipboardPage""#)
            .nth(1)
            .and_then(|s| s.split("</method>").next())
            .expect("OpenClipboardPage method block");
        assert!(
            !open_clip_block.contains("<arg"),
            "OpenClipboardPage should take no args, got:\n{open_clip_block}"
        );

        // Verify commands dispatch cleanly.
        iface.toggle_window();
        iface.show_diagnostics();
        iface.open_clipboard_page();
        iface.set_voice_enabled(false);
        iface.set_auto_submit(true);
        iface.set_autostart(true);
        iface.quit();

        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::ToggleWindow);
        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::ShowDiagnostics);
        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::OpenClipboardPage);
        assert_eq!(
            cmd_rx.try_recv().unwrap(),
            ShellCommand::SetVoiceEnabled(false)
        );
        assert_eq!(
            cmd_rx.try_recv().unwrap(),
            ShellCommand::SetAutoSubmit(true)
        );
        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::SetAutostart(true));
        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::Quit);

        // Verify extension attachment & automatic owner-vanish recovery (Review Focus #3).
        assert!(!*ext_rx.borrow());
        iface.record_extension_registration(true, Some(":1.42".to_string()));
        assert!(*ext_rx.borrow());

        // Unrelated peer vanishing must not detach the active extension.
        ShellDbusInterface::handle_owner_vanished(&owners, &ext_tx, ":1.99");
        assert!(*ext_rx.borrow());

        // Extension's own unique bus name vanishing must restore fallback tray.
        ShellDbusInterface::handle_owner_vanished(&owners, &ext_tx, ":1.42");
        assert!(!*ext_rx.borrow());

        // Explicit RegisterExtension(false) also detaches immediately.
        iface.record_extension_registration(true, Some(":1.50".to_string()));
        assert!(*ext_rx.borrow());
        iface.record_extension_registration(false, Some(":1.50".to_string()));
        assert!(!*ext_rx.borrow());
    }
}
