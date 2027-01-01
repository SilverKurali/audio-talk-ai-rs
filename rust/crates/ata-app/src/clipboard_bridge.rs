use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use koe_copylite_core::{
    BRIDGE_BUS_NAME, BRIDGE_INTERFACE, BRIDGE_OBJECT_PATH, ClipboardStore, ClipboardSuppressor,
    DEFAULT_SUPPRESSION_COOLDOWN, POPUP_HEIGHT, POPUP_WIDTH, PlacementInput, Rect,
    SENSITIVE_MIME_HINT, compute_popup_position,
};
#[cfg(test)]
use koe_copylite_core::PopupCoords;
use tokio::sync::mpsc;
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
    },
    CopyItem {
        id: i64,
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

async fn run_bridge_loop(
    store: Arc<ClipboardStore>,
    suppressor: ClipboardSuppressor,
    mut state: BridgeRuntimeState,
    mut cmd_rx: mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    event_tx: mpsc::UnboundedSender<ClipboardBridgeEvent>,
    shutdown: CancellationToken,
) {
    loop {
        if shutdown.is_cancelled() {
            return;
        }

        let conn = match zbus::Connection::session().await {
            Ok(conn) => conn,
            Err(err) => {
                warn!(error = %err, "failed to connect to session D-Bus for clipboard bridge; retrying");
                if wait_or_handle_offline(&mut cmd_rx, &mut state, &event_tx, &shutdown, RECONNECT_BACKOFF).await {
                    return;
                }
                continue;
            }
        };

        let dbus = match DBusProxy::new(&conn).await {
            Ok(proxy) => proxy,
            Err(err) => {
                warn!(error = %err, "failed to build DBusProxy for clipboard bridge; retrying");
                if wait_or_handle_offline(&mut cmd_rx, &mut state, &event_tx, &shutdown, RECONNECT_BACKOFF).await {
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
                if wait_or_handle_offline(&mut cmd_rx, &mut state, &event_tx, &shutdown, RECONNECT_BACKOFF).await {
                    return;
                }
                continue;
            }
        };

        let mut proxy: Option<zbus::Proxy<'_>> = None;
        let mut clipboard_stream = None;
        let mut toggle_stream = None;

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
                _ = shutdown.cancelled() => return,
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
                            )
                            .await;
                        }
                        None => return,
                    }
                }
                owner = owner_changes.next() => {
                    let Some(signal) = owner else {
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
                            if let Some(active_proxy) = proxy.as_ref() {
                                handle_clipboard_changed(
                                    active_proxy,
                                    &msg,
                                    state.enabled,
                                    &store,
                                    &suppressor,
                                    &event_tx,
                                )
                                .await;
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
                            handle_toggle_requested(
                                proxy.as_ref(),
                                &msg,
                                state.enabled,
                                &event_tx,
                            )
                            .await;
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

async fn attach_and_sync_proxy<'a>(
    conn: &zbus::Connection,
    state: &BridgeRuntimeState,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
    proxy_slot: &mut Option<zbus::Proxy<'a>>,
    clipboard_stream: &mut Option<zbus::proxy::SignalStream<'a>>,
    toggle_stream: &mut Option<zbus::proxy::SignalStream<'a>>,
) -> bool {
    let built = zbus::proxy::Builder::<'_, zbus::Proxy<'a>>::new(conn)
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

async fn wait_or_handle_offline(
    cmd_rx: &mut mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    state: &mut BridgeRuntimeState,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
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
                    Some(ClipboardBridgeCmd::PositionPopup { .. })
                    | Some(ClipboardBridgeCmd::CopyItem { .. })
                    | Some(ClipboardBridgeCmd::ActivateItem { .. })
                    | Some(ClipboardBridgeCmd::DismissToPrevious) => {
                        debug!("clipboard bridge unavailable while session D-Bus reconnects");
                    }
                }
            }
        }
    }
}

async fn handle_command(
    cmd: ClipboardBridgeCmd,
    state: &mut BridgeRuntimeState,
    proxy: Option<&zbus::Proxy<'_>>,
    store: &Arc<ClipboardStore>,
    suppressor: &ClipboardSuppressor,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
) {
    match cmd {
        ClipboardBridgeCmd::SyncConfig {
            enabled,
            takeover_super_v,
            restore_on_disable,
        } => {
            state.enabled = enabled;
            state.takeover_super_v = takeover_super_v;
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
        ClipboardBridgeCmd::PositionPopup { x, y } => {
            if let Some(proxy) = proxy
                && let Err(err) =
                    call_with_timeout::<_, ()>(proxy, "PositionPopup", &(x, y)).await
            {
                debug!(error = %err, x, y, "clipboard bridge PositionPopup failed");
            }
        }
        ClipboardBridgeCmd::CopyItem { id } => {
            let Some(proxy) = proxy else {
                warn!(id, "clipboard bridge unavailable; cannot copy item");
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
            }
        }
        ClipboardBridgeCmd::ActivateItem { id, auto_paste } => {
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

async fn load_raw_payload(
    store: &Arc<ClipboardStore>,
    id: i64,
) -> Option<koe_copylite_core::RawClipboardPayload> {
    let store = Arc::clone(store);
    match tokio::task::spawn_blocking(move || store.get_raw_payload(id)).await {
        Ok(Ok(Some(payload))) => Some(payload),
        Ok(Ok(None)) => {
            debug!(id, "clipboard item no longer exists");
            None
        }
        Ok(Err(err)) => {
            warn!(id, error = %err, "failed to read clipboard item payload");
            None
        }
        Err(err) => {
            warn!(id, error = %err, "clipboard payload read task panicked");
            None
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

async fn handle_clipboard_changed(
    proxy: &zbus::Proxy<'_>,
    msg: &zbus::Message,
    enabled: bool,
    store: &Arc<ClipboardStore>,
    suppressor: &ClipboardSuppressor,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
) {
    if !should_capture_clipboard(enabled, suppressor.is_suppressed()) {
        return;
    }

    let Ok((mimes,)) = msg.body().deserialize::<(Vec<String>,)>() else {
        debug!("ignoring malformed ClipboardChanged signal");
        return;
    };

    if has_sensitive_hint(&mimes) {
        let hint_res =
            call_with_timeout::<_, Vec<u8>>(proxy, "ReadClipboard", &(SENSITIVE_MIME_HINT,)).await;
        if should_skip_for_sensitive_hint(hint_res.as_deref().map_err(String::as_str)) {
            debug!("skipping clipboard capture due to sensitive password-manager hint or read failure");
            return;
        }
    }

    if !should_capture_clipboard(enabled, suppressor.is_suppressed()) {
        return;
    }

    let Some((mime, kind)) = select_payload_mime(&mimes) else {
        return;
    };

    let bytes: Vec<u8> = match call_with_timeout(proxy, "ReadClipboard", &(mime.as_str(),)).await {
        Ok(bytes) => bytes,
        Err(err) => {
            debug!(mime, error = %err, "clipboard bridge ReadClipboard failed");
            return;
        }
    };

    if !should_capture_clipboard(enabled, suppressor.is_suppressed()) {
        return;
    }

    let store_clone = Arc::clone(store);
    let inserted = tokio::task::spawn_blocking(move || match kind {
        PayloadKind::Image => store_clone.insert_image(&bytes).map_err(|e| e.to_string()),
        PayloadKind::Text => match std::str::from_utf8(&bytes) {
            Ok(text) => store_clone.insert_text(text).map_err(|e| e.to_string()),
            Err(err) => {
                debug!(error = %err, "ignoring non-UTF-8 text clipboard payload");
                Ok(None)
            }
        },
    })
    .await;

    match inserted {
        Ok(Ok(Some(_))) => {
            let _ = event_tx.send(ClipboardBridgeEvent::ItemsUpdated);
        }
        Ok(Ok(None)) => {}
        Ok(Err(err)) => {
            warn!(mime, error = %err, "failed to persist clipboard item");
        }
        Err(err) => {
            warn!(mime, error = %err, "clipboard store insert task panicked");
        }
    }
}

async fn handle_toggle_requested(
    proxy: Option<&zbus::Proxy<'_>>,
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

    if let Some(active) = proxy
        && let Err(err) =
            call_with_timeout::<_, ()>(active, "PositionPopup", &(coords.x, coords.y)).await
    {
        debug!(error = %err, x = coords.x, y = coords.y, "PositionPopup failed on ToggleRequested");
    }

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

    #[test]
    fn capture_guard_skips_when_disabled_or_suppressed() {
        assert!(should_capture_clipboard(true, false));
        assert!(!should_capture_clipboard(false, false));
        assert!(!should_capture_clipboard(true, true));
        assert!(!should_capture_clipboard(false, true));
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
}
