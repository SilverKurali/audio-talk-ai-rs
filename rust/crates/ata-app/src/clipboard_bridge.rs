use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use koe_copylite_core::{
    BRIDGE_BUS_NAME, BRIDGE_INTERFACE, BRIDGE_OBJECT_PATH, ClipboardStore, ClipboardSuppressor,
    DEFAULT_SUPPRESSION_COOLDOWN, POPUP_HEIGHT, POPUP_WIDTH, PlacementInput, Rect,
    SENSITIVE_MIME_HINT, compute_popup_position,
};
#[cfg(test)]
use koe_copylite_core::PopupCoords;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use zbus::fdo::DBusProxy;
use zbus::names::BusName;
use zbus::proxy::CacheProperties;

pub const KOE_CLIPBOARD_BRIDGE_BUS_NAME: &str = BRIDGE_BUS_NAME;
pub const KOE_CLIPBOARD_BRIDGE_OBJECT_PATH: &str = BRIDGE_OBJECT_PATH;
pub const KOE_CLIPBOARD_BRIDGE_INTERFACE: &str = BRIDGE_INTERFACE;
pub const KOE_CLIPBOARD_POPUP_TITLE: &str = "KOE-CopyLite";

const IMAGE_MIME_PRIORITY: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/bmp"];
const TEXT_MIME_PRIORITY: &[&str] = &["text/plain;charset=utf-8", "text/plain"];
const BRIDGE_CALL_TIMEOUT: Duration = Duration::from_millis(1500);
const RECONNECT_BACKOFF: Duration = Duration::from_secs(2);
const PASTE_FOCUS_DELAY: Duration = Duration::from_millis(70);

#[cfg(test)]
pub const BRIDGE_INTROSPECT_XML: &str = r#"
<node>
  <interface name="org.silverkurali.Koe.ClipboardBridge">
    <method name="GetClipboardFormats">
      <arg type="as" direction="out" name="mime_types"/>
    </method>
    <method name="ReadClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="out" name="bytes"/>
    </method>
    <method name="SetClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="in" name="bytes"/>
    </method>
    <method name="SetConfig">
      <arg type="b" direction="in" name="enabled"/>
      <arg type="b" direction="in" name="takeover_super_v"/>
      <arg type="b" direction="in" name="restore_on_disable"/>
    </method>
    <method name="RestoreSystemSuperV">
    </method>
    <method name="GetSuperVStatus">
      <arg type="b" direction="out" name="grabbed"/>
      <arg type="b" direction="out" name="taken_over_from_message_tray"/>
    </method>
    <method name="PositionPopup">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
    </method>
    <method name="ActivatePreviousWindow">
      <arg type="b" direction="out" name="activated"/>
      <arg type="b" direction="out" name="is_terminal"/>
    </method>
    <method name="PasteToPrevious">
      <arg type="b" direction="in" name="is_terminal"/>
      <arg type="b" direction="out" name="scheduled"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="as" name="mime_types"/>
    </signal>
    <signal name="ToggleRequested">
      <arg type="i" name="focused_x"/>
      <arg type="i" name="focused_y"/>
      <arg type="i" name="focused_w"/>
      <arg type="i" name="focused_h"/>
      <arg type="b" name="has_focused"/>
      <arg type="i" name="ptr_x"/>
      <arg type="i" name="ptr_y"/>
      <arg type="i" name="wa_x"/>
      <arg type="i" name="wa_y"/>
      <arg type="i" name="wa_w"/>
      <arg type="i" name="wa_h"/>
    </signal>
  </interface>
</node>"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    Image,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToggleSnapshot {
    pub focused_x: i32,
    pub focused_y: i32,
    pub focused_w: i32,
    pub focused_h: i32,
    pub has_focused: bool,
    pub ptr_x: i32,
    pub ptr_y: i32,
    pub wa_x: i32,
    pub wa_y: i32,
    pub wa_w: i32,
    pub wa_h: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardBridgeEvent {
    TogglePopup { target_x: i32, target_y: i32 },
    ItemsUpdated,
    SuperVStatus { grabbed: bool, taken_over: bool },
}

#[derive(Debug)]
pub enum ClipboardBridgeCmd {
    SyncConfig {
        enabled: bool,
        takeover_super_v: bool,
        restore_on_disable: bool,
    },
    RestoreSystemSuperV,
    QuerySuperVStatus,
    PositionPopup {
        x: i32,
        y: i32,
        reply: oneshot::Sender<Result<(), String>>,
    },
    CopyItem {
        id: i64,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ActivateItem {
        id: i64,
        auto_paste: bool,
    },
    DismissToPrevious,
}

struct BridgeRuntimeState {
    enabled: bool,
    takeover_super_v: bool,
}

pub fn should_capture_clipboard(enabled: bool, suppressed: bool) -> bool {
    enabled && !suppressed
}

pub fn should_commit_capture(expected_gen: u64, current_gen: u64, suppressed: bool) -> bool {
    expected_gen == current_gen && !suppressed
}

pub fn has_sensitive_hint(mimes: &[String]) -> bool {
    mimes
        .iter()
        .any(|m| m.eq_ignore_ascii_case(SENSITIVE_MIME_HINT))
}

/// Returns `true` when capture must be skipped: fails closed on hint-read errors
/// and blocks explicit `secret` password-manager hints.
pub fn should_skip_for_sensitive_hint(hint_read: Result<&[u8], &str>) -> bool {
    match hint_read {
        Err(_) => true,
        Ok(bytes) => ClipboardStore::should_ignore_mimes(&[(SENSITIVE_MIME_HINT, bytes)]),
    }
}

pub fn select_payload_mime(mimes: &[String]) -> Option<(String, PayloadKind)> {
    for target in IMAGE_MIME_PRIORITY {
        if let Some(found) = mimes.iter().find(|m| m.eq_ignore_ascii_case(target)) {
            return Some((found.clone(), PayloadKind::Image));
        }
    }
    for target in TEXT_MIME_PRIORITY {
        if let Some(found) = mimes.iter().find(|m| m.eq_ignore_ascii_case(target)) {
            return Some((found.clone(), PayloadKind::Text));
        }
    }
    None
}

pub fn placement_from_toggle(snapshot: ToggleSnapshot) -> PlacementInput {
    let focused_window = snapshot.has_focused.then_some(Rect {
        x: snapshot.focused_x,
        y: snapshot.focused_y,
        width: snapshot.focused_w,
        height: snapshot.focused_h,
    });
    PlacementInput {
        focused_window,
        pointer: (snapshot.ptr_x, snapshot.ptr_y),
        work_area: Rect {
            x: snapshot.wa_x,
            y: snapshot.wa_y,
            width: snapshot.wa_w,
            height: snapshot.wa_h,
        },
        popup_size: (POPUP_WIDTH, POPUP_HEIGHT),
    }
}

#[cfg(test)]
pub fn popup_coords_from_toggle(snapshot: ToggleSnapshot) -> PopupCoords {
    compute_popup_position(placement_from_toggle(snapshot))
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_clipboard_bridge_task(
    store: Arc<ClipboardStore>,
    suppressor: ClipboardSuppressor,
    initial_enabled: bool,
    initial_takeover_super_v: bool,
    cmd_rx: mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    event_tx: mpsc::UnboundedSender<ClipboardBridgeEvent>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    let suppressor = Arc::new(suppressor);
    tokio::spawn(async move {
        run_bridge_loop(
            store,
            suppressor,
            BridgeRuntimeState {
                enabled: initial_enabled,
                takeover_super_v: initial_takeover_super_v,
            },
            cmd_rx,
            event_tx,
            shutdown,
        )
        .await;
    })
}

fn invalidate_captures(
    capture_gen: &AtomicU64,
    active_capture_cancel: &mut Option<CancellationToken>,
) -> u64 {
    if let Some(cancel) = active_capture_cancel.take() {
        cancel.cancel();
    }
    capture_gen.fetch_add(1, Ordering::AcqRel) + 1
}

async fn run_bridge_loop(
    store: Arc<ClipboardStore>,
    suppressor: Arc<ClipboardSuppressor>,
    mut state: BridgeRuntimeState,
    mut cmd_rx: mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    event_tx: mpsc::UnboundedSender<ClipboardBridgeEvent>,
    shutdown: CancellationToken,
) {
    let capture_gen = Arc::new(AtomicU64::new(0));
    let mut active_capture_cancel: Option<CancellationToken> = None;

    loop {
        if shutdown.is_cancelled() {
            invalidate_captures(&capture_gen, &mut active_capture_cancel);
            return;
        }

        let conn = match zbus::Connection::session().await {
            Ok(conn) => conn,
            Err(err) => {
                warn!(error = %err, "failed to connect to session D-Bus for clipboard bridge; retrying");
                if wait_or_handle_offline(
                    &mut cmd_rx,
                    &mut state,
                    &store,
                    &suppressor,
                    &event_tx,
                    &capture_gen,
                    &mut active_capture_cancel,
                    &shutdown,
                    RECONNECT_BACKOFF,
                )
                .await
                {
                    return;
                }
                continue;
            }
        };

        let dbus = match DBusProxy::new(&conn).await {
            Ok(proxy) => proxy,
            Err(err) => {
                warn!(error = %err, "failed to build DBusProxy for clipboard bridge; retrying");
                if wait_or_handle_offline(
                    &mut cmd_rx,
                    &mut state,
                    &store,
                    &suppressor,
                    &event_tx,
                    &capture_gen,
                    &mut active_capture_cancel,
                    &shutdown,
                    RECONNECT_BACKOFF,
                )
                .await
                {
                    return;
                }
                continue;
            }
        };

        // Subscribe to NameOwnerChanged BEFORE checking initial ownership to avoid missing
        // an extension startup/restart racing with initial attach.
        let mut owner_changes = match dbus.receive_name_owner_changed().await {
            Ok(stream) => stream,
            Err(err) => {
                warn!(error = %err, "failed to subscribe to NameOwnerChanged for clipboard bridge; retrying");
                if wait_or_handle_offline(
                    &mut cmd_rx,
                    &mut state,
                    &store,
                    &suppressor,
                    &event_tx,
                    &capture_gen,
                    &mut active_capture_cancel,
                    &shutdown,
                    RECONNECT_BACKOFF,
                )
                .await
                {
                    return;
                }
                continue;
            }
        };

        let mut proxy: Option<zbus::Proxy<'static>> = None;
        let mut clipboard_stream: Option<zbus::proxy::SignalStream<'static>> = None;
        let mut toggle_stream: Option<zbus::proxy::SignalStream<'static>> = None;

        let initially_owned = match BusName::try_from(KOE_CLIPBOARD_BRIDGE_BUS_NAME) {
            Ok(name) => dbus.name_has_owner(name).await.unwrap_or(false),
            Err(_) => false,
        };

        if initially_owned
            && attach_and_sync_proxy(
                &conn,
                &state,
                &event_tx,
                &mut proxy,
                &mut clipboard_stream,
                &mut toggle_stream,
            )
            .await
        {
            info!(bus = KOE_CLIPBOARD_BRIDGE_BUS_NAME, "connected to Koe GNOME Shell clipboard bridge");
        } else {
            debug!(bus = KOE_CLIPBOARD_BRIDGE_BUS_NAME, "waiting for Koe GNOME Shell clipboard bridge");
        }

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    invalidate_captures(&capture_gen, &mut active_capture_cancel);
                    return;
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(cmd) => {
                            handle_command(
                                cmd,
                                &mut state,
                                proxy.as_ref(),
                                &store,
                                &suppressor,
                                &event_tx,
                                &capture_gen,
                                &mut active_capture_cancel,
                            )
                            .await;
                        }
                        None => {
                            invalidate_captures(&capture_gen, &mut active_capture_cancel);
                            return;
                        }
                    }
                }
                owner = owner_changes.next() => {
                    let Some(signal) = owner else {
                        invalidate_captures(&capture_gen, &mut active_capture_cancel);
                        break;
                    };
                    let Ok(args) = signal.args() else {
                        continue;
                    };
                    if args.name().as_str() != KOE_CLIPBOARD_BRIDGE_BUS_NAME {
                        continue;
                    }
                    let vanished = args
                        .new_owner()
                        .as_ref()
                        .is_none_or(|owner| owner.as_str().is_empty());
                    if !vanished {
                        info!(bus = KOE_CLIPBOARD_BRIDGE_BUS_NAME, "clipboard bridge owner appeared; attaching");
                        invalidate_captures(&capture_gen, &mut active_capture_cancel);
                        attach_and_sync_proxy(
                            &conn,
                            &state,
                            &event_tx,
                            &mut proxy,
                            &mut clipboard_stream,
                            &mut toggle_stream,
                        )
                        .await;
                    } else {
                        info!(bus = KOE_CLIPBOARD_BRIDGE_BUS_NAME, "clipboard bridge owner vanished");
                        invalidate_captures(&capture_gen, &mut active_capture_cancel);
                        proxy = None;
                        clipboard_stream = None;
                        toggle_stream = None;
                        let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
                            grabbed: false,
                            taken_over: false,
                        });
                    }
                }
                clip = next_optional_signal(&mut clipboard_stream) => {
                    match clip {
                        Some(msg) => {
                            let expected_gen = invalidate_captures(&capture_gen, &mut active_capture_cancel);
                            if let Some(active_proxy) = proxy.as_ref()
                                && should_capture_clipboard(state.enabled, suppressor.is_suppressed())
                            {
                                spawn_clipboard_capture(
                                    active_proxy,
                                    &msg,
                                    &store,
                                    &suppressor,
                                    &event_tx,
                                    &capture_gen,
                                    expected_gen,
                                    &mut active_capture_cancel,
                                    &shutdown,
                                );
                            }
                        }
                        None => {
                            clipboard_stream = None;
                        }
                    }
                }
                tog = next_optional_signal(&mut toggle_stream) => {
                    match tog {
                        Some(msg) => {
                            handle_toggle_requested(&msg, state.enabled, &event_tx);
                        }
                        None => {
                            toggle_stream = None;
                        }
                    }
                }
            }
        }
    }
}

async fn attach_and_sync_proxy(
    conn: &zbus::Connection,
    state: &BridgeRuntimeState,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
    proxy_slot: &mut Option<zbus::Proxy<'static>>,
    clipboard_stream: &mut Option<zbus::proxy::SignalStream<'static>>,
    toggle_stream: &mut Option<zbus::proxy::SignalStream<'static>>,
) -> bool {
    let built = zbus::proxy::Builder::<'static, zbus::Proxy<'static>>::new(conn)
        .destination(KOE_CLIPBOARD_BRIDGE_BUS_NAME)
        .and_then(|b| b.path(KOE_CLIPBOARD_BRIDGE_OBJECT_PATH))
        .and_then(|b| b.interface(KOE_CLIPBOARD_BRIDGE_INTERFACE));
    let Ok(builder) = built else {
        return false;
    };
    let Ok(proxy) = builder
        .cache_properties(CacheProperties::No)
        .build()
        .await
    else {
        return false;
    };

    let Ok(clip_sig) = proxy.receive_signal("ClipboardChanged").await else {
        return false;
    };
    let Ok(toggle_sig) = proxy.receive_signal("ToggleRequested").await else {
        return false;
    };

    // Push persisted config immediately upon attach (never restore system binding on attach).
    if let Err(err) = call_with_timeout::<_, ()>(
        &proxy,
        "SetConfig",
        &(state.enabled, state.takeover_super_v, false),
    )
    .await
    {
        debug!(error = %err, "initial SetConfig on clipboard bridge failed");
    }

    emit_super_v_status(Some(&proxy), event_tx).await;

    *proxy_slot = Some(proxy);
    *clipboard_stream = Some(clip_sig);
    *toggle_stream = Some(toggle_sig);
    true
}

#[allow(clippy::too_many_arguments)]
async fn wait_or_handle_offline(
    cmd_rx: &mut mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    state: &mut BridgeRuntimeState,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
    capture_gen: &Arc<AtomicU64>,
    active_capture_cancel: &mut Option<CancellationToken>,
    shutdown: &CancellationToken,
    delay: Duration,
) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return true,
            _ = &mut sleep => return false,
            cmd = cmd_rx.recv() => {
                match cmd {
                    None => return true,
                    Some(ClipboardBridgeCmd::SyncConfig {
                        enabled,
                        takeover_super_v,
                        ..
                    }) => {
                        state.enabled = enabled;
                        state.takeover_super_v = takeover_super_v;
                    }
                    Some(ClipboardBridgeCmd::RestoreSystemSuperV) => {
                        state.takeover_super_v = false;
                        let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
                            grabbed: false,
                            taken_over: false,
                        });
                    }
                    Some(ClipboardBridgeCmd::QuerySuperVStatus) => {
                        let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
                            grabbed: false,
                            taken_over: false,
                        });
                    }
                    Some(ClipboardBridgeCmd::PositionPopup { reply, .. }) => {
                        let _ = reply.send(Err("clipboard bridge unavailable while session D-Bus reconnects".to_string()));
                    }
                    Some(ClipboardBridgeCmd::CopyItem { id, reply }) => {
                        handle_copy_item(
                            id,
                            reply,
                            None,
                            store,
                            suppressor,
                            capture_gen,
                            active_capture_cancel,
                        )
                        .await;
                    }
                    Some(ClipboardBridgeCmd::ActivateItem { .. })
                    | Some(ClipboardBridgeCmd::DismissToPrevious) => {
                        debug!("clipboard bridge unavailable while session D-Bus reconnects");
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    cmd: ClipboardBridgeCmd,
    state: &mut BridgeRuntimeState,
    proxy: Option<&zbus::Proxy<'static>>,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
    capture_gen: &Arc<AtomicU64>,
    active_capture_cancel: &mut Option<CancellationToken>,
) {
    match cmd {
        ClipboardBridgeCmd::SyncConfig {
            enabled,
            takeover_super_v,
            restore_on_disable,
        } => {
            state.enabled = enabled;
            state.takeover_super_v = takeover_super_v;
            if !enabled {
                invalidate_captures(capture_gen, active_capture_cancel);
            }
            if let Some(proxy) = proxy {
                if let Err(err) = call_with_timeout::<_, ()>(
                    proxy,
                    "SetConfig",
                    &(enabled, takeover_super_v, restore_on_disable),
                )
                .await
                {
                    warn!(error = %err, "clipboard bridge SetConfig failed");
                }
                emit_super_v_status(Some(proxy), event_tx).await;
            } else {
                let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
                    grabbed: false,
                    taken_over: false,
                });
            }
        }
        ClipboardBridgeCmd::RestoreSystemSuperV => {
            state.takeover_super_v = false;
            if let Some(proxy) = proxy {
                if let Err(err) =
                    call_with_timeout::<_, ()>(proxy, "RestoreSystemSuperV", &()).await
                {
                    warn!(error = %err, "clipboard bridge RestoreSystemSuperV failed");
                }
                emit_super_v_status(Some(proxy), event_tx).await;
            } else {
                let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
                    grabbed: false,
                    taken_over: false,
                });
            }
        }
        ClipboardBridgeCmd::QuerySuperVStatus => {
            emit_super_v_status(proxy, event_tx).await;
        }
        ClipboardBridgeCmd::PositionPopup { x, y, reply } => {
            let res = match proxy {
                Some(proxy) => call_with_timeout::<_, ()>(proxy, "PositionPopup", &(x, y))
                    .await
                    .inspect_err(|err| {
                        debug!(error = %err, x, y, "clipboard bridge PositionPopup failed");
                    }),
                None => Err("clipboard bridge unavailable".to_string()),
            };
            let _ = reply.send(res);
        }
        ClipboardBridgeCmd::CopyItem { id, reply } => {
            handle_copy_item(
                id,
                reply,
                proxy,
                store,
                suppressor,
                capture_gen,
                active_capture_cancel,
            )
            .await;
        }
        ClipboardBridgeCmd::ActivateItem { id, auto_paste } => {
            invalidate_captures(capture_gen, active_capture_cancel);
            let Some(proxy) = proxy else {
                warn!(id, "clipboard bridge unavailable; cannot activate item");
                return;
            };
            let Some(payload) = load_raw_payload(store, id).await else {
                return;
            };
            let _guard = suppressor.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN);
            if let Err(err) = call_with_timeout::<_, ()>(
                proxy,
                "SetClipboard",
                &(payload.mime_type, payload.bytes),
            )
            .await
            {
                warn!(id, error = %err, "clipboard bridge SetClipboard failed");
                return;
            }

            let (activated, is_terminal): (bool, bool) =
                match call_with_timeout(proxy, "ActivatePreviousWindow", &()).await {
                    Ok(res) => res,
                    Err(err) => {
                        warn!(id, error = %err, "clipboard bridge ActivatePreviousWindow failed");
                        return;
                    }
                };

            if !activated || !auto_paste {
                return;
            }

            tokio::time::sleep(PASTE_FOCUS_DELAY).await;
            if let Err(err) = ata_wayland::simulate_paste_shortcut_uinput(is_terminal).await {
                warn!(
                    id,
                    is_terminal,
                    error = %err,
                    "uinput paste shortcut failed; falling back to GNOME Shell PasteToPrevious"
                );
                if let Err(fb_err) =
                    call_with_timeout::<_, bool>(proxy, "PasteToPrevious", &(is_terminal,)).await
                {
                    warn!(id, error = %fb_err, "clipboard bridge PasteToPrevious fallback failed");
                }
            }
        }
        ClipboardBridgeCmd::DismissToPrevious => {
            if let Some(proxy) = proxy
                && let Err(err) =
                    call_with_timeout::<_, (bool, bool)>(proxy, "ActivatePreviousWindow", &()).await
            {
                debug!(error = %err, "clipboard bridge DismissToPrevious failed");
            }
        }
    }
}

async fn emit_super_v_status(
    proxy: Option<&zbus::Proxy<'_>>,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
) {
    let status = match proxy {
        Some(active) => match call_with_timeout::<_, (bool, bool)>(active, "GetSuperVStatus", &()).await {
            Ok((grabbed, taken_over)) => (grabbed, taken_over),
            Err(err) => {
                debug!(error = %err, "clipboard bridge GetSuperVStatus failed");
                return;
            }
        },
        None => (false, false),
    };
    let _ = event_tx.send(ClipboardBridgeEvent::SuperVStatus {
        grabbed: status.0,
        taken_over: status.1,
    });
}

fn is_text_mime(mime: &str) -> bool {
    mime.to_ascii_lowercase().starts_with("text/")
}

async fn copy_payload_with<SetFut, FbFut>(
    has_proxy: bool,
    payload: koe_copylite_core::RawClipboardPayload,
    suppressor: &ClipboardSuppressor,
    set_remote: impl FnOnce(String, Vec<u8>) -> SetFut,
    fallback_write_text: impl FnOnce(String) -> FbFut,
) -> Result<(), String>
where
    SetFut: std::future::Future<Output = Result<(), String>>,
    FbFut: std::future::Future<Output = Result<(), String>>,
{
    let _guard = suppressor.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN);
    if has_proxy {
        return set_remote(payload.mime_type, payload.bytes).await;
    }
    if is_text_mime(&payload.mime_type) {
        let text = std::str::from_utf8(&payload.bytes)
            .map_err(|err| format!("剪贴板文本编码无效：{err}"))?;
        return fallback_write_text(text.to_string()).await;
    }
    Err("GNOME 扩展剪贴板桥接未连接，无法复制图片".to_string())
}

async fn handle_copy_item(
    id: i64,
    reply: oneshot::Sender<Result<(), String>>,
    proxy: Option<&zbus::Proxy<'static>>,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
    capture_gen: &Arc<AtomicU64>,
    active_capture_cancel: &mut Option<CancellationToken>,
) {
    invalidate_captures(capture_gen, active_capture_cancel);
    let payload = match load_raw_payload_result(store, id).await {
        Ok(payload) => payload,
        Err(err) => {
            let _ = reply.send(Err(err));
            return;
        }
    };
    let res = copy_payload_with(
        proxy.is_some(),
        payload,
        suppressor,
        |mime_type, bytes| async move {
            let active = proxy.expect("checked proxy.is_some()");
            call_with_timeout::<_, ()>(active, "SetClipboard", &(mime_type, bytes))
                .await
                .inspect_err(|err| {
                    warn!(id, error = %err, "clipboard bridge SetClipboard failed");
                })
        },
        |text| async move { ata_wayland::clipboard_write(&text).await },
    )
    .await;
    let _ = reply.send(res);
}

async fn load_raw_payload(
    store: &Arc<ClipboardStore>,
    id: i64,
) -> Option<koe_copylite_core::RawClipboardPayload> {
    load_raw_payload_result(store, id).await.ok()
}

async fn load_raw_payload_result(
    store: &Arc<ClipboardStore>,
    id: i64,
) -> Result<koe_copylite_core::RawClipboardPayload, String> {
    let store = Arc::clone(store);
    match tokio::task::spawn_blocking(move || store.get_raw_payload(id)).await {
        Ok(Ok(Some(payload))) => Ok(payload),
        Ok(Ok(None)) => {
            debug!(id, "clipboard item no longer exists");
            Err("剪贴板条目已不存在".to_string())
        }
        Ok(Err(err)) => {
            warn!(id, error = %err, "failed to read clipboard item payload");
            Err(format!("读取剪贴板条目失败：{err}"))
        }
        Err(err) => {
            warn!(id, error = %err, "clipboard payload read task panicked");
            Err(format!("读取剪贴板条目任务异常：{err}"))
        }
    }
}

async fn call_with_timeout<B, R>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
) -> Result<R, String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'de> serde::Deserialize<'de> + zbus::zvariant::Type,
{
    tokio::time::timeout(BRIDGE_CALL_TIMEOUT, proxy.call::<_, _, R>(method, body))
        .await
        .map_err(|_| format!("{method} timed out"))?
        .map_err(|err| err.to_string())
}

async fn call_with_timeout_cancellable<B, R>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
    cancel: &CancellationToken,
) -> Result<Option<R>, String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'de> serde::Deserialize<'de> + zbus::zvariant::Type,
{
    tokio::select! {
        _ = cancel.cancelled() => Ok(None),
        res = call_with_timeout(proxy, method, body) => res.map(Some),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_clipboard_capture(
    proxy: &zbus::Proxy<'static>,
    msg: &zbus::Message,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
    capture_gen: &Arc<AtomicU64>,
    expected_gen: u64,
    active_capture_cancel: &mut Option<CancellationToken>,
    shutdown: &CancellationToken,
) {
    let Ok((mimes,)) = msg.body().deserialize::<(Vec<String>,)>() else {
        debug!("ignoring malformed ClipboardChanged signal");
        return;
    };

    let Some((mime, kind)) = select_payload_mime(&mimes) else {
        return;
    };

    let cancel = shutdown.child_token();
    *active_capture_cancel = Some(cancel.clone());

    let proxy = proxy.clone();
    let store = Arc::clone(store);
    let suppressor = Arc::clone(suppressor);
    let event_tx = event_tx.clone();
    let capture_gen = Arc::clone(capture_gen);

    tokio::spawn(async move {
        if cancel.is_cancelled()
            || !should_commit_capture(
                expected_gen,
                capture_gen.load(Ordering::Acquire),
                suppressor.is_suppressed(),
            )
        {
            return;
        }

        if has_sensitive_hint(&mimes) {
            let hint_res = match call_with_timeout_cancellable::<_, Vec<u8>>(
                &proxy,
                "ReadClipboard",
                &(SENSITIVE_MIME_HINT,),
                &cancel,
            )
            .await
            {
                Ok(Some(bytes)) => Ok(bytes),
                Ok(None) => return,
                Err(err) => Err(err),
            };
            if should_skip_for_sensitive_hint(hint_res.as_deref().map_err(String::as_str)) {
                debug!("skipping clipboard capture due to sensitive password-manager hint or read failure");
                return;
            }
        }

        if cancel.is_cancelled()
            || !should_commit_capture(
                expected_gen,
                capture_gen.load(Ordering::Acquire),
                suppressor.is_suppressed(),
            )
        {
            return;
        }

        let bytes = match call_with_timeout_cancellable::<_, Vec<u8>>(
            &proxy,
            "ReadClipboard",
            &(mime.as_str(),),
            &cancel,
        )
        .await
        {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return,
            Err(err) => {
                debug!(mime, error = %err, "clipboard bridge ReadClipboard failed");
                return;
            }
        };

        if cancel.is_cancelled()
            || !should_commit_capture(
                expected_gen,
                capture_gen.load(Ordering::Acquire),
                suppressor.is_suppressed(),
            )
        {
            return;
        }

        let store_clone = Arc::clone(&store);
        let capture_gen_check = Arc::clone(&capture_gen);
        let suppressor_check = Arc::clone(&suppressor);
        let cancel_check = cancel.clone();
        let mime_for_err = mime.clone();
        let inserted = tokio::task::spawn_blocking(move || {
            if cancel_check.is_cancelled()
                || !should_commit_capture(
                    expected_gen,
                    capture_gen_check.load(Ordering::Acquire),
                    suppressor_check.is_suppressed(),
                )
            {
                return Ok(None);
            }
            match kind {
                PayloadKind::Image => store_clone.insert_image(&bytes).map_err(|e| e.to_string()),
                PayloadKind::Text => match std::str::from_utf8(&bytes) {
                    Ok(text) => store_clone.insert_text(text).map_err(|e| e.to_string()),
                    Err(err) => {
                        debug!(error = %err, "ignoring non-UTF-8 text clipboard payload");
                        Ok(None)
                    }
                },
            }
        })
        .await;

        match inserted {
            Ok(Ok(Some(_))) => {
                if !cancel.is_cancelled()
                    && should_commit_capture(
                        expected_gen,
                        capture_gen.load(Ordering::Acquire),
                        suppressor.is_suppressed(),
                    )
                {
                    let _ = event_tx.send(ClipboardBridgeEvent::ItemsUpdated);
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                warn!(mime = mime_for_err, error = %err, "failed to persist clipboard item");
            }
            Err(err) => {
                warn!(mime = mime_for_err, error = %err, "clipboard store insert task panicked");
            }
        }
    });
}

fn handle_toggle_requested(
    msg: &zbus::Message,
    enabled: bool,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
) {
    if !enabled {
        return;
    }

    type ToggleArgs = (i32, i32, i32, i32, bool, i32, i32, i32, i32, i32, i32);
    let Ok((
        focused_x,
        focused_y,
        focused_w,
        focused_h,
        has_focused,
        ptr_x,
        ptr_y,
        wa_x,
        wa_y,
        wa_w,
        wa_h,
    )) = msg.body().deserialize::<ToggleArgs>()
    else {
        debug!("ignoring malformed ToggleRequested signal");
        return;
    };

    let coords = compute_popup_position(placement_from_toggle(ToggleSnapshot {
        focused_x,
        focused_y,
        focused_w,
        focused_h,
        has_focused,
        ptr_x,
        ptr_y,
        wa_x,
        wa_y,
        wa_w,
        wa_h,
    }));

    let _ = event_tx.send(ClipboardBridgeEvent::TogglePopup {
        target_x: coords.x,
        target_y: coords.y,
    });
}

async fn next_optional_signal(
    stream: &mut Option<zbus::proxy::SignalStream<'_>>,
) -> Option<zbus::Message> {
    match stream {
        Some(active) => active.next().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use koe_copylite_core::SENSITIVE_MIME_HINT;

    use super::*;

    fn extension_bridge_source() -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packaging/gnome-extension/koe@silverkurali.org/clipboardBridge.js");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
    }

    #[test]
    fn constants_match_koe_extension_contract() {
        assert_eq!(
            KOE_CLIPBOARD_BRIDGE_BUS_NAME,
            "org.silverkurali.Koe.ClipboardBridge"
        );
        assert_eq!(
            KOE_CLIPBOARD_BRIDGE_OBJECT_PATH,
            "/org/silverkurali/Koe/ClipboardBridge"
        );
        assert_eq!(
            KOE_CLIPBOARD_BRIDGE_INTERFACE,
            "org.silverkurali.Koe.ClipboardBridge"
        );
        assert_eq!(KOE_CLIPBOARD_POPUP_TITLE, "KOE-CopyLite");
    }

    #[test]
    fn introspect_xml_matches_koe_clipboard_bridge_js_byte_for_byte() {
        let js = extension_bridge_source();
        assert!(BRIDGE_INTROSPECT_XML.contains(&format!(r#"name="{KOE_CLIPBOARD_BRIDGE_INTERFACE}""#)));

        for method in [
            "GetClipboardFormats",
            "ReadClipboard",
            "SetClipboard",
            "SetConfig",
            "RestoreSystemSuperV",
            "GetSuperVStatus",
            "PositionPopup",
            "ActivatePreviousWindow",
            "PasteToPrevious",
        ] {
            let needle = format!(r#"<method name="{method}">"#);
            assert!(
                BRIDGE_INTROSPECT_XML.contains(&needle),
                "Rust XML missing method {method}"
            );
            assert!(
                js.contains(&needle),
                "clipboardBridge.js XML missing method {method}"
            );
        }

        for signal in ["ClipboardChanged", "ToggleRequested"] {
            let needle = format!(r#"<signal name="{signal}">"#);
            assert!(
                BRIDGE_INTROSPECT_XML.contains(&needle),
                "Rust XML missing signal {signal}"
            );
            assert!(
                js.contains(&needle),
                "clipboardBridge.js XML missing signal {signal}"
            );
        }

        let rust_body = BRIDGE_INTROSPECT_XML
            .split_once("<method")
            .expect("rust xml methods")
            .1
            .split_once("</interface>")
            .expect("rust xml end")
            .0;
        let js_body = js
            .split_once("<method")
            .expect("js xml methods")
            .1
            .split_once("</interface>")
            .expect("js xml end")
            .0;
        assert_eq!(rust_body.trim(), js_body.trim());
    }

    fn extension_js_source() -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packaging/gnome-extension/koe@silverkurali.org/extension.js");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
    }

    fn normalize_ws(src: &str) -> String {
        src.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn extension_js_disables_bridge_on_enable_and_clears_grab_on_vanish() {
        let js = extension_js_source();

        let enable_section = js
            .split_once("enable() {")
            .expect("enable() method")
            .1
            .split_once("// Strictly synchronous disable()")
            .expect("disable() boundary")
            .0;
        let norm_enable = normalize_ws(enable_section);
        assert!(
            norm_enable.contains("this._clipboardBridge.enable({enabled: false, takeoverSuperV: false});"),
            "enable() must initialize clipboardBridge with capture & Super+V takeover disabled until Koe pushes SyncConfig; got: {norm_enable}"
        );
        assert!(
            !norm_enable.contains("takeoverSuperV: true"),
            "enable() must never unconditionally set takeoverSuperV: true"
        );

        let vanish_section = js
            .split_once("_onNameVanished() {")
            .expect("_onNameVanished() method")
            .1
            .split_once("_teardownProxy() {")
            .expect("_teardownProxy() boundary")
            .0;
        let norm_vanish = normalize_ws(vanish_section);
        assert!(
            norm_vanish.contains(
                "this._clipboardBridge?.setConfig({ enabled: false, takeoverSuperV: false, restoreOnDisable: false, });"
            ),
            "_onNameVanished() must release Super+V grab without mutating toggle-message-tray GSettings; got: {norm_vanish}"
        );
    }

    #[test]
    fn capture_guard_skips_when_disabled_or_suppressed() {
        assert!(should_capture_clipboard(true, false));
        assert!(!should_capture_clipboard(false, false));
        assert!(!should_capture_clipboard(true, true));
        assert!(!should_capture_clipboard(false, true));
    }

    #[test]
    fn newer_capture_generation_invalidates_in_flight_older_generation() {
        let capture_gen = Arc::new(AtomicU64::new(0));
        let suppressor = ClipboardSuppressor::new();

        let older_gen = capture_gen.fetch_add(1, Ordering::AcqRel) + 1;
        assert!(should_commit_capture(
            older_gen,
            capture_gen.load(Ordering::Acquire),
            suppressor.is_suppressed(),
        ));

        // A newer ClipboardChanged event bumps capture_gen, invalidating the older read.
        let newer_gen = capture_gen.fetch_add(1, Ordering::AcqRel) + 1;
        assert!(!should_commit_capture(
            older_gen,
            capture_gen.load(Ordering::Acquire),
            suppressor.is_suppressed(),
        ));
        assert!(should_commit_capture(
            newer_gen,
            capture_gen.load(Ordering::Acquire),
            suppressor.is_suppressed(),
        ));

        // Suppression also blocks committing even when generation matches.
        let _guard = suppressor.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN);
        assert!(!should_commit_capture(
            newer_gen,
            capture_gen.load(Ordering::Acquire),
            suppressor.is_suppressed(),
        ));
    }

    #[test]
    fn sensitive_hint_detection_is_case_insensitive_and_fail_closed() {
        let mimes = vec![
            "text/plain".to_string(),
            SENSITIVE_MIME_HINT.to_ascii_lowercase(),
        ];
        assert!(has_sensitive_hint(&mimes));
        assert!(!has_sensitive_hint(&["text/plain".to_string()]));

        // Read error must fail closed (skip capture).
        assert!(should_skip_for_sensitive_hint(Err("timeout")));
        // Explicit secret hint (including trailing NUL/whitespace and mixed case) must skip.
        assert!(should_skip_for_sensitive_hint(Ok(b"secret")));
        assert!(should_skip_for_sensitive_hint(Ok(b" SECRET\0\n")));
        // Non-secret hint value allows capture.
        assert!(!should_skip_for_sensitive_hint(Ok(b"public")));
        assert!(!should_skip_for_sensitive_hint(Ok(b"")));
    }

    #[test]
    fn mime_priority_prefers_png_then_other_images_then_utf8_text() {
        let mimes = vec![
            "text/plain".to_string(),
            "text/plain;charset=utf-8".to_string(),
            "image/bmp".to_string(),
            "image/jpeg".to_string(),
            "image/png".to_string(),
        ];
        assert_eq!(
            select_payload_mime(&mimes),
            Some(("image/png".to_string(), PayloadKind::Image))
        );

        let img_no_png = vec![
            "text/plain;charset=utf-8".to_string(),
            "image/webp".to_string(),
            "image/jpeg".to_string(),
        ];
        assert_eq!(
            select_payload_mime(&img_no_png),
            Some(("image/jpeg".to_string(), PayloadKind::Image))
        );

        let text_only = vec![
            "text/html".to_string(),
            "text/plain".to_string(),
            "text/plain;charset=utf-8".to_string(),
        ];
        assert_eq!(
            select_payload_mime(&text_only),
            Some(("text/plain;charset=utf-8".to_string(), PayloadKind::Text))
        );

        let fallback_text = vec!["text/plain".to_string()];
        assert_eq!(
            select_payload_mime(&fallback_text),
            Some(("text/plain".to_string(), PayloadKind::Text))
        );

        let unsupported = vec!["x-special/gnome-copied-files".to_string()];
        assert_eq!(select_payload_mime(&unsupported), None);
    }

    #[test]
    fn toggle_snapshot_converts_to_placement_input_and_coords() {
        let focused = ToggleSnapshot {
            focused_x: 100,
            focused_y: 80,
            focused_w: 800,
            focused_h: 600,
            has_focused: true,
            ptr_x: 420,
            ptr_y: 300,
            wa_x: 0,
            wa_y: 32,
            wa_w: 1920,
            wa_h: 1048,
        };
        let input = placement_from_toggle(focused);
        assert_eq!(
            input.focused_window,
            Some(Rect {
                x: 100,
                y: 80,
                width: 800,
                height: 600,
            })
        );
        assert_eq!(input.pointer, (420, 300));
        assert_eq!(input.work_area.y, 32);
        assert_eq!(input.popup_size, (POPUP_WIDTH, POPUP_HEIGHT));

        let coords = popup_coords_from_toggle(focused);
        assert!(coords.x >= 12 && coords.x + POPUP_WIDTH <= 1920 - 12);
        assert!(coords.y >= 44 && coords.y + POPUP_HEIGHT <= 32 + 1048 - 12);

        let unfocused = ToggleSnapshot {
            has_focused: false,
            ..focused
        };
        assert_eq!(placement_from_toggle(unfocused).focused_window, None);
    }

    #[test]
    fn handle_toggle_requested_emits_coords_without_proxy_when_enabled() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let msg = zbus::Message::signal(
            KOE_CLIPBOARD_BRIDGE_OBJECT_PATH,
            KOE_CLIPBOARD_BRIDGE_INTERFACE,
            "ToggleRequested",
        )
        .unwrap()
        .build(&(100i32, 80i32, 800i32, 600i32, true, 420i32, 300i32, 0i32, 32i32, 1920i32, 1048i32))
        .unwrap();

        handle_toggle_requested(&msg, false, &tx);
        assert!(rx.try_recv().is_err(), "disabled bridge must ignore ToggleRequested");

        handle_toggle_requested(&msg, true, &tx);
        let expected = popup_coords_from_toggle(ToggleSnapshot {
            focused_x: 100,
            focused_y: 80,
            focused_w: 800,
            focused_h: 600,
            has_focused: true,
            ptr_x: 420,
            ptr_y: 300,
            wa_x: 0,
            wa_y: 32,
            wa_w: 1920,
            wa_h: 1048,
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            ClipboardBridgeEvent::TogglePopup {
                target_x: expected.x,
                target_y: expected.y,
            }
        );
    }

    #[tokio::test]
    async fn copy_payload_with_handles_proxy_text_fallback_and_errors() {
        let suppressor = ClipboardSuppressor::new();
        let text_payload = || koe_copylite_core::RawClipboardPayload {
            mime_type: "text/plain;charset=utf-8".to_string(),
            bytes: b"copied text".to_vec(),
        };
        let img_payload = || koe_copylite_core::RawClipboardPayload {
            mime_type: "image/png".to_string(),
            bytes: vec![137, 80, 78, 71],
        };

        // Proxy present & succeeds -> Ok(()) without calling fallback.
        let mut fallback_called = false;
        let res = copy_payload_with(
            true,
            text_payload(),
            &suppressor,
            |mime, bytes| async move {
                assert_eq!(mime, "text/plain;charset=utf-8");
                assert_eq!(bytes, b"copied text");
                Ok(())
            },
            |_| async {
                fallback_called = true;
                Ok(())
            },
        )
        .await;
        assert_eq!(res, Ok(()));
        assert!(!fallback_called);
        assert!(suppressor.is_suppressed());

        // Proxy present & fails -> propagates Err without false Ok.
        let res = copy_payload_with(
            true,
            text_payload(),
            &suppressor,
            |_, _| async { Err("SetClipboard timed out".to_string()) },
            |_| async { Ok(()) },
        )
        .await;
        assert_eq!(res, Err("SetClipboard timed out".to_string()));

        // Proxy offline + UTF-8 text -> falls back cleanly while holding suppression.
        let suppressor_fb = ClipboardSuppressor::new();
        let mut observed_text = None;
        let mut suppressed_during_fb = false;
        let res = copy_payload_with(
            false,
            text_payload(),
            &suppressor_fb,
            |_, _| async { panic!("remote must not be called when offline") },
            |text| {
                observed_text = Some(text);
                suppressed_during_fb = suppressor_fb.is_suppressed();
                async { Ok(()) }
            },
        )
        .await;
        assert_eq!(res, Ok(()));
        assert_eq!(observed_text.as_deref(), Some("copied text"));
        assert!(suppressed_during_fb);

        // Proxy offline + fallback failure -> propagates Err.
        let res = copy_payload_with(
            false,
            text_payload(),
            &suppressor_fb,
            |_, _| async { Ok(()) },
            |_| async { Err("wl-copy missing".to_string()) },
        )
        .await;
        assert_eq!(res, Err("wl-copy missing".to_string()));

        // Proxy offline + image -> returns Err instead of false Ok.
        let res = copy_payload_with(
            false,
            img_payload(),
            &suppressor_fb,
            |_, _| async { Ok(()) },
            |_| async { Ok(()) },
        )
        .await;
        assert!(res.is_err());

        // Proxy offline + invalid UTF-8 text -> returns Err.
        let bad_utf8 = koe_copylite_core::RawClipboardPayload {
            mime_type: "text/plain".to_string(),
            bytes: vec![0xff, 0xfe],
        };
        let res = copy_payload_with(
            false,
            bad_utf8,
            &suppressor_fb,
            |_, _| async { Ok(()) },
            |_| async { Ok(()) },
        )
        .await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn handle_copy_item_replies_error_when_item_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ClipboardStore::open(&dir.path().join("clip"), 10).unwrap());
        let suppressor = Arc::new(ClipboardSuppressor::new());
        let capture_gen = Arc::new(AtomicU64::new(0));
        let mut cancel = None;
        let (reply_tx, reply_rx) = oneshot::channel();

        handle_copy_item(
            999,
            reply_tx,
            None,
            &store,
            &suppressor,
            &capture_gen,
            &mut cancel,
        )
        .await;

        let reply = reply_rx.await.unwrap();
        assert!(reply.is_err());
        assert_eq!(capture_gen.load(Ordering::Acquire), 1);
    }
}
