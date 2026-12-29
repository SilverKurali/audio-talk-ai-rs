use ksni::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::dbus_shell::{ShellCommand, ShellSnapshot};
use crate::tray_icon::{CompositeTrayState, render_tray_icon_argb32};

pub fn should_run_fallback_tray(ext_attached: bool) -> bool {
    !ext_attached
}

pub fn tray_state_from_snapshot(snapshot: &ShellSnapshot) -> CompositeTrayState {
    match snapshot.state.as_str() {
        "doctor_error" | "error" => CompositeTrayState::Error,
        "recording" => CompositeTrayState::Recording,
        "connecting" | "stopping_delayed" | "stopping" => CompositeTrayState::Busy,
        _ => {
            if snapshot.voice_enabled {
                CompositeTrayState::IdleEnabled
            } else {
                CompositeTrayState::IdleDisabled
            }
        }
    }
}

pub fn tray_status_label(snapshot: &ShellSnapshot) -> String {
    match snapshot.state.as_str() {
        "doctor_error" => "状态：需要处理环境诊断".to_string(),
        "error" => "状态：识别出错".to_string(),
        "recording" => "状态：录音中".to_string(),
        "connecting" => "状态：正在连接…".to_string(),
        "stopping_delayed" | "stopping" => "状态：正在识别…".to_string(),
        _ => {
            if !snapshot.voice_enabled {
                "状态：已暂停".to_string()
            } else if snapshot.hotkey.trim().is_empty() {
                "状态：待机".to_string()
            } else {
                format!("状态：待机 ({})", snapshot.hotkey.trim())
            }
        }
    }
}

pub struct KoeTray {
    pub snapshot: ShellSnapshot,
    cmd_tx: mpsc::UnboundedSender<ShellCommand>,
}

impl KoeTray {
    pub fn new(snapshot: ShellSnapshot, cmd_tx: mpsc::UnboundedSender<ShellCommand>) -> Self {
        Self { snapshot, cmd_tx }
    }
}

impl ksni::Tray for KoeTray {
    fn id(&self) -> String {
        "org.silverkurali.Koe".to_string()
    }

    fn title(&self) -> String {
        "Koe".to_string()
    }

    fn status(&self) -> ksni::Status {
        match tray_state_from_snapshot(&self.snapshot) {
            CompositeTrayState::Error => ksni::Status::NeedsAttention,
            _ => ksni::Status::Active,
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![render_tray_icon_argb32(
            tray_state_from_snapshot(&self.snapshot),
            32,
        )]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Koe".to_string(),
            description: tray_status_label(&self.snapshot),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.cmd_tx.send(ShellCommand::ToggleWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let status_label = tray_status_label(&self.snapshot);
        let voice_enabled = self.snapshot.voice_enabled;
        let auto_submit = self.snapshot.auto_submit;
        let autostart = self.snapshot.autostart;

        vec![
            ksni::MenuItem::Standard(StandardItem {
                label: "打开 / 隐藏 Koe".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(ShellCommand::ToggleWindow);
                }),
                ..Default::default()
            }),
            ksni::MenuItem::Standard(StandardItem {
                label: status_label,
                enabled: false,
                ..Default::default()
            }),
            ksni::MenuItem::Separator,
            ksni::MenuItem::Checkmark(CheckmarkItem {
                label: "启用语音输入".to_string(),
                checked: voice_enabled,
                activate: Box::new(|tray: &mut Self| {
                    let next = !tray.snapshot.voice_enabled;
                    let _ = tray.cmd_tx.send(ShellCommand::SetVoiceEnabled(next));
                }),
                ..Default::default()
            }),
            ksni::MenuItem::Checkmark(CheckmarkItem {
                label: "自动上屏".to_string(),
                checked: auto_submit,
                activate: Box::new(|tray: &mut Self| {
                    let next = !tray.snapshot.auto_submit;
                    let _ = tray.cmd_tx.send(ShellCommand::SetAutoSubmit(next));
                }),
                ..Default::default()
            }),
            ksni::MenuItem::Checkmark(CheckmarkItem {
                label: "开机静默启动".to_string(),
                checked: autostart,
                activate: Box::new(|tray: &mut Self| {
                    let next = !tray.snapshot.autostart;
                    let _ = tray.cmd_tx.send(ShellCommand::SetAutostart(next));
                }),
                ..Default::default()
            }),
            ksni::MenuItem::Separator,
            ksni::MenuItem::Standard(StandardItem {
                label: "环境诊断".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(ShellCommand::ShowDiagnostics);
                }),
                ..Default::default()
            }),
            ksni::MenuItem::Standard(StandardItem {
                label: "退出 Koe".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.cmd_tx.send(ShellCommand::Quit);
                }),
                ..Default::default()
            }),
        ]
    }
}

async fn reconcile_tray_handle(
    handle: &mut Option<ksni::Handle<KoeTray>>,
    dbus_unavailable: &mut bool,
    ext_attached: bool,
    snapshot: &ShellSnapshot,
    cmd_tx: &mpsc::UnboundedSender<ShellCommand>,
) {
    if should_run_fallback_tray(ext_attached) {
        if let Some(existing) = handle.as_ref()
            && !existing.is_closed()
        {
            return;
        }
        *handle = None;
        if *dbus_unavailable {
            return;
        }
        let tray = KoeTray::new(snapshot.clone(), cmd_tx.clone());
        match tray.assume_sni_available(true).spawn().await {
            Ok(h) => {
                info!("ksni fallback StatusNotifierItem tray started");
                *handle = Some(h);
            }
            Err(ksni::Error::Dbus(err)) => {
                warn!(error = %err, "Session D-Bus unavailable; ksni fallback tray disabled");
                *dbus_unavailable = true;
            }
            Err(err) => {
                warn!(error = %err, "failed to start ksni fallback tray");
            }
        }
    } else if let Some(existing) = handle.take() {
        debug!("native GNOME Shell extension active; shutting down ksni fallback tray");
        existing.shutdown().await;
    }
}

pub fn spawn_fallback_tray_task(
    mut snapshot_rx: watch::Receiver<ShellSnapshot>,
    mut ext_attached_rx: watch::Receiver<bool>,
    cmd_tx: mpsc::UnboundedSender<ShellCommand>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut handle: Option<ksni::Handle<KoeTray>> = None;
        let mut dbus_unavailable = false;

        let mut latest_snapshot = snapshot_rx.borrow_and_update().clone();
        let mut attached = *ext_attached_rx.borrow_and_update();

        // Give an enabled native GNOME Shell extension a short grace window to call
        // RegisterExtension(true) on startup so ksni does not briefly flash a duplicate icon.
        if should_run_fallback_tray(attached) {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
                res = ext_attached_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    attached = *ext_attached_rx.borrow_and_update();
                }
            }
            latest_snapshot = snapshot_rx.borrow_and_update().clone();
        }

        reconcile_tray_handle(
            &mut handle,
            &mut dbus_unavailable,
            attached,
            &latest_snapshot,
            &cmd_tx,
        )
        .await;

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                changed = ext_attached_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    attached = *ext_attached_rx.borrow_and_update();
                    reconcile_tray_handle(
                        &mut handle,
                        &mut dbus_unavailable,
                        attached,
                        &latest_snapshot,
                        &cmd_tx,
                    )
                    .await;
                }
                changed = snapshot_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    latest_snapshot = snapshot_rx.borrow_and_update().clone();
                    if let Some(existing) = handle.as_ref() {
                        let snap = latest_snapshot.clone();
                        let updated = existing.update(move |tray| {
                            tray.snapshot = snap;
                        }).await;
                        if updated.is_none() {
                            handle = None;
                        }
                    }
                    if handle.is_none() && should_run_fallback_tray(attached) && !dbus_unavailable {
                        reconcile_tray_handle(
                            &mut handle,
                            &mut dbus_unavailable,
                            attached,
                            &latest_snapshot,
                            &cmd_tx,
                        )
                        .await;
                    }
                }
            }
        }

        if let Some(existing) = handle.take() {
            existing.shutdown().await;
        }
    })
}

#[cfg(test)]
mod tests {
    use ksni::{MenuItem, Tray};

    use super::*;

    #[test]
    fn fallback_tray_suppresses_when_gnome_extension_attaches_and_restores_on_detach() {
        // Review Focus #3: native extension attached => fallback tray suppressed; detached => active.
        assert!(should_run_fallback_tray(false));
        assert!(!should_run_fallback_tray(true));
        assert!(should_run_fallback_tray(false));

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        let idle_snap = ShellSnapshot {
            state: "idle".to_string(),
            hotkey: "F9".to_string(),
            voice_enabled: true,
            auto_submit: false,
            autostart: true,
            ..ShellSnapshot::default()
        };
        assert_eq!(
            tray_state_from_snapshot(&idle_snap),
            CompositeTrayState::IdleEnabled
        );
        assert_eq!(tray_status_label(&idle_snap), "状态：待机 (F9)");

        let mut tray = KoeTray::new(idle_snap, cmd_tx.clone());
        tray.activate(0, 0);
        assert_eq!(cmd_rx.try_recv().unwrap(), ShellCommand::ToggleWindow);

        let items = tray.menu();
        let status_label = items.iter().find_map(|item| match item {
            MenuItem::Standard(s) if !s.enabled => Some(s.label.clone()),
            _ => None,
        });
        assert_eq!(status_label.as_deref(), Some("状态：待机 (F9)"));

        let checkmarks: Vec<(String, bool)> = items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Checkmark(c) => Some((c.label.clone(), c.checked)),
                _ => None,
            })
            .collect();
        assert_eq!(
            checkmarks,
            vec![
                ("启用语音输入".to_string(), true),
                ("自动上屏".to_string(), false),
                ("开机静默启动".to_string(), true),
            ]
        );

        // Doctor error must take precedence over idle and reflect in both state & status label.
        let doctor_err_snap = ShellSnapshot {
            state: "doctor_error".to_string(),
            voice_enabled: true,
            ..ShellSnapshot::default()
        };
        assert_eq!(
            tray_state_from_snapshot(&doctor_err_snap),
            CompositeTrayState::Error
        );
        assert_eq!(
            tray_status_label(&doctor_err_snap),
            "状态：需要处理环境诊断"
        );

        let rec_snap = ShellSnapshot {
            state: "recording".to_string(),
            ..ShellSnapshot::default()
        };
        assert_eq!(
            tray_state_from_snapshot(&rec_snap),
            CompositeTrayState::Recording
        );
        assert_eq!(tray_status_label(&rec_snap), "状态：录音中");
    }
}
