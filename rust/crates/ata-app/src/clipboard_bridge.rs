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
const READ_CLIPBOARD_TIMEOUT: Duration = Duration::from_millis(4000);
const NATIVE_POPUP_TOGGLE_TIMEOUT: Duration = Duration::from_millis(1200);
const RECONNECT_BACKOFF: Duration = Duration::from_secs(2);
const PASTE_FOCUS_DELAY: Duration = Duration::from_millis(70);

type PlacementSnapshotTuple = (i32, i32, i32, i32, bool, i32, i32, i32, i32, i32, i32);

#[cfg(test)]
pub const BRIDGE_INTROSPECT_XML: &str = r#"
<node>
  <interface name="org.silverkurali.Koe.ClipboardBridge">
    <method name="CurrentProject">
      <arg type="s" direction="out" name="project"/>
      <arg type="s" direction="out" name="module"/>
    </method>
    <method name="CopyDictation">
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="SelectVoiceCompanion">
      <arg type="s" direction="in" name="id"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <property name="VoiceCompanion" type="s" access="read"/>
    <method name="PreviewSelection">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="HoldDictation">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="PreviewDictation">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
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
    </method>
    <method name="GetPlacementSnapshot">
      <arg type="i" direction="out" name="focused_x"/>
      <arg type="i" direction="out" name="focused_y"/>
      <arg type="i" direction="out" name="focused_w"/>
      <arg type="i" direction="out" name="focused_h"/>
      <arg type="b" direction="out" name="has_focused"/>
      <arg type="i" direction="out" name="ptr_x"/>
      <arg type="i" direction="out" name="ptr_y"/>
      <arg type="i" direction="out" name="wa_x"/>
      <arg type="i" direction="out" name="wa_y"/>
      <arg type="i" direction="out" name="wa_w"/>
      <arg type="i" direction="out" name="wa_h"/>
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
    <method name="ShowNativePopup">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
      <arg type="s" direction="in" name="items_json"/>
    </method>
    <method name="HideNativePopup">
    </method>
    <method name="UpdateNativePopup">
      <arg type="s" direction="in" name="items_json"/>
    </method>
    <method name="IsNativePopupVisible">
      <arg type="b" direction="out" name="visible"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="as" name="mime_types"/>
    </signal>
    <signal name="PopupAction">
      <arg type="s" name="action"/>
      <arg type="x" name="item_id"/>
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

impl ToggleSnapshot {
    pub fn from_tuple(t: PlacementSnapshotTuple) -> Self {
        Self {
            focused_x: t.0,
            focused_y: t.1,
            focused_w: t.2,
            focused_h: t.3,
            has_focused: t.4,
            ptr_x: t.5,
            ptr_y: t.6,
            wa_x: t.7,
            wa_y: t.8,
            wa_w: t.9,
            wa_h: t.10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardBridgeEvent {
    ItemsUpdated,
    NativePopupAction { action: String, item_id: i64 },
}

#[derive(Debug)]
pub enum ClipboardBridgeCmd {
    SyncConfig {
        enabled: bool,
    },
    ToggleNativePopup {
        items_json: String,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    UpdateNativePopup {
        items_json: String,
    },
    HideNativePopup,
    PreparePopupToggle {
        reply: oneshot::Sender<Option<(i32, i32)>>,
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
}

pub fn should_capture_clipboard(enabled: bool, suppressed: bool) -> bool {
    enabled && !suppressed
}

pub fn should_commit_capture(expected_gen: u64, current_gen: u64, suppressed: bool) -> bool {
    expected_gen == current_gen && !suppressed
}

// Apply the same exclusions to clipboard history, backpack imports and drops.
// Keep the marker list aligned with protectedFormat in voiceClip.js.
pub(crate) fn protected_format(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    [
        "passwordmanagerhint",
        "sensitive",
        "secret",
        "x-keepassxc",
        "concealedtype",
    ]
    .iter()
    .any(|tag| mime.contains(tag))
}

pub fn has_sensitive_hint(mimes: &[String]) -> bool {
    mimes
        .iter()
        .any(|m| m.eq_ignore_ascii_case(SENSITIVE_MIME_HINT))
}

/// Even a successful Wayland transfer may contain zero bytes for a private
/// marker. Require an explicit public value before requesting any payload.
pub fn should_skip_for_sensitive_hint(hint_read: Result<&[u8], &str>) -> bool {
    let Ok(bytes) = hint_read else {
        return true;
    };
    let Some((word, suffix)) = bytes.trim_ascii_start().split_at_checked(b"public".len()) else {
        return true;
    };
    !word.eq_ignore_ascii_case(b"public")
        || !suffix.iter().all(|b| *b == 0 || b.is_ascii_whitespace())
}

pub fn select_payload_mime(mimes: &[String]) -> Option<(String, PayloadKind)> {
    // The KDE hint has a value. The caller reads it before fetching a payload
    // and requires an explicit public value. Other markers stand alone.
    if mimes
        .iter()
        .any(|mime| !mime.eq_ignore_ascii_case(SENSITIVE_MIME_HINT) && protected_format(mime))
    {
        return None;
    }
    // Nautilus also offers text/plain for file copies and moves. It would
    // expose names in the persistent text store and lose the operation type.
    if mimes.iter().any(|mime| {
        mime.eq_ignore_ascii_case("x-special/gnome-copied-files")
            || mime.eq_ignore_ascii_case("text/uri-list")
            || mime.eq_ignore_ascii_case("application/x-kde-cutselection")
    }) {
        return None;
    }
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

pub fn spawn_clipboard_bridge_task(
    store: Arc<ClipboardStore>,
    suppressor: ClipboardSuppressor,
    initial_enabled: bool,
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
        let mut popup_action_stream: Option<zbus::proxy::SignalStream<'static>> = None;

        let initially_owned = match BusName::try_from(KOE_CLIPBOARD_BRIDGE_BUS_NAME) {
            Ok(name) => dbus.name_has_owner(name).await.unwrap_or(false),
            Err(_) => false,
        };

        if initially_owned
            && attach_and_sync_proxy(
                &conn,
                &state,
                &mut proxy,
                &mut clipboard_stream,
                &mut popup_action_stream,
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
                                popup_action_stream.is_some(),
                                &store,
                                &suppressor,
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
                            &mut proxy,
                            &mut clipboard_stream,
                            &mut popup_action_stream,
                        )
                        .await;
                    } else {
                        info!(bus = KOE_CLIPBOARD_BRIDGE_BUS_NAME, "clipboard bridge owner vanished");
                        invalidate_captures(&capture_gen, &mut active_capture_cancel);
                        proxy = None;
                        clipboard_stream = None;
                        popup_action_stream = None;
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
                popup_act = next_optional_signal(&mut popup_action_stream) => {
                    match popup_act {
                        Some(msg) => {
                            handle_popup_action_signal(&msg, &event_tx);
                        }
                        None => {
                            warn!(
                                "PopupAction signal stream ended; disabling native popup until clipboard bridge reattaches"
                            );
                            popup_action_stream = None;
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
    proxy_slot: &mut Option<zbus::Proxy<'static>>,
    clipboard_stream: &mut Option<zbus::proxy::SignalStream<'static>>,
    popup_action_stream: &mut Option<zbus::proxy::SignalStream<'static>>,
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
    let action_sig = match proxy.receive_signal("PopupAction").await {
        Ok(sig) => Some(sig),
        Err(err) => {
            warn!(
                error = %err,
                "failed to subscribe to PopupAction signal; disabling native popup until reattach"
            );
            None
        }
    };

    if let Err(err) = call_with_timeout::<_, ()>(&proxy, "SetConfig", &(state.enabled,)).await {
        debug!(error = %err, "initial SetConfig on clipboard bridge failed");
    }

    *proxy_slot = Some(proxy);
    *clipboard_stream = Some(clip_sig);
    *popup_action_stream = action_sig;
    true
}

fn handle_popup_action_signal(
    msg: &zbus::Message,
    event_tx: &mpsc::UnboundedSender<ClipboardBridgeEvent>,
) {
    let Ok((action, item_id)) = msg.body().deserialize::<(String, i64)>() else {
        debug!("ignoring malformed PopupAction signal");
        return;
    };
    let _ = event_tx.send(ClipboardBridgeEvent::NativePopupAction { action, item_id });
}

#[allow(clippy::too_many_arguments)]
async fn wait_or_handle_offline(
    cmd_rx: &mut mpsc::UnboundedReceiver<ClipboardBridgeCmd>,
    state: &mut BridgeRuntimeState,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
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
                    Some(ClipboardBridgeCmd::SyncConfig { enabled }) => {
                        state.enabled = enabled;
                        if !enabled {
                            invalidate_captures(capture_gen, active_capture_cancel);
                        }
                    }
                    Some(ClipboardBridgeCmd::ToggleNativePopup { reply, .. }) => {
                        let _ = reply.send(Ok(false));
                    }
                    Some(ClipboardBridgeCmd::UpdateNativePopup { .. })
                    | Some(ClipboardBridgeCmd::HideNativePopup) => {}
                    Some(ClipboardBridgeCmd::PreparePopupToggle { reply }) => {
                        let _ = reply.send(None);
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

async fn prepare_popup_toggle_with<SnapFut, PosFut>(
    has_proxy: bool,
    fetch_snapshot: impl FnOnce() -> SnapFut,
    position_popup: impl FnOnce(i32, i32) -> PosFut,
) -> Option<(i32, i32)>
where
    SnapFut: std::future::Future<Output = Result<PlacementSnapshotTuple, String>>,
    PosFut: std::future::Future<Output = Result<(), String>>,
{
    if !has_proxy {
        return None;
    }
    let snapshot_tuple = match fetch_snapshot().await {
        Ok(tuple) => tuple,
        Err(err) => {
            debug!(error = %err, "clipboard bridge GetPlacementSnapshot failed");
            return None;
        }
    };
    let coords = compute_popup_position(placement_from_toggle(ToggleSnapshot::from_tuple(
        snapshot_tuple,
    )));
    if let Err(err) = position_popup(coords.x, coords.y).await {
        debug!(error = %err, x = coords.x, y = coords.y, "clipboard bridge PositionPopup failed");
        return None;
    }
    Some((coords.x, coords.y))
}

async fn toggle_native_popup_with<VisFut, HideFut, SnapFut, ShowFut>(
    has_proxy: bool,
    has_popup_action_stream: bool,
    items_json: String,
    is_visible: impl FnOnce() -> VisFut,
    hide_popup: impl FnOnce() -> HideFut,
    fetch_snapshot: impl FnOnce() -> SnapFut,
    show_popup: impl FnOnce(i32, i32, String) -> ShowFut,
) -> Result<bool, String>
where
    VisFut: std::future::Future<Output = Result<bool, String>>,
    HideFut: std::future::Future<Output = Result<(), String>>,
    SnapFut: std::future::Future<Output = Result<PlacementSnapshotTuple, String>>,
    ShowFut: std::future::Future<Output = Result<(), String>>,
{
    if !has_proxy || !has_popup_action_stream {
        return Ok(false);
    }
    tokio::time::timeout(NATIVE_POPUP_TOGGLE_TIMEOUT, async move {
        if is_visible().await? {
            hide_popup().await?;
            return Ok(true);
        }
        let snapshot_tuple = fetch_snapshot().await?;
        let coords = compute_popup_position(placement_from_toggle(ToggleSnapshot::from_tuple(
            snapshot_tuple,
        )));
        show_popup(coords.x, coords.y, items_json).await?;
        Ok(true)
    })
    .await
    .map_err(|_| "ToggleNativePopup timed out".to_string())?
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    cmd: ClipboardBridgeCmd,
    state: &mut BridgeRuntimeState,
    proxy: Option<&zbus::Proxy<'static>>,
    has_popup_action_stream: bool,
    store: &Arc<ClipboardStore>,
    suppressor: &Arc<ClipboardSuppressor>,
    capture_gen: &Arc<AtomicU64>,
    active_capture_cancel: &mut Option<CancellationToken>,
) {
    match cmd {
        ClipboardBridgeCmd::SyncConfig { enabled } => {
            state.enabled = enabled;
            if !enabled {
                invalidate_captures(capture_gen, active_capture_cancel);
            }
            if let Some(proxy) = proxy
                && let Err(err) = call_with_timeout::<_, ()>(proxy, "SetConfig", &(enabled,)).await
            {
                warn!(error = %err, "clipboard bridge SetConfig failed");
            }
        }
        ClipboardBridgeCmd::ToggleNativePopup { items_json, reply } => {
            let res = toggle_native_popup_with(
                proxy.is_some(),
                has_popup_action_stream,
                items_json,
                || async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, bool>(active, "IsNativePopupVisible", &()).await
                },
                || async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, ()>(active, "HideNativePopup", &()).await
                },
                || async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, PlacementSnapshotTuple>(
                        active,
                        "GetPlacementSnapshot",
                        &(),
                    )
                    .await
                },
                |x, y, json| async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, ()>(active, "ShowNativePopup", &(x, y, json)).await
                },
            )
            .await;
            if let Err(ref err) = res {
                debug!(error = %err, "clipboard bridge ToggleNativePopup failed");
            }
            let _ = reply.send(res);
        }
        ClipboardBridgeCmd::UpdateNativePopup { items_json } => {
            if let Some(proxy) = proxy
                && let Err(err) =
                    call_with_timeout::<_, ()>(proxy, "UpdateNativePopup", &(items_json,)).await
            {
                debug!(error = %err, "clipboard bridge UpdateNativePopup failed");
            }
        }
        ClipboardBridgeCmd::HideNativePopup => {
            if let Some(proxy) = proxy
                && let Err(err) =
                    call_with_timeout::<_, ()>(proxy, "HideNativePopup", &()).await
            {
                debug!(error = %err, "clipboard bridge HideNativePopup failed");
            }
        }
        ClipboardBridgeCmd::PreparePopupToggle { reply } => {
            let coords = prepare_popup_toggle_with(
                proxy.is_some(),
                || async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, PlacementSnapshotTuple>(
                        active,
                        "GetPlacementSnapshot",
                        &(),
                    )
                    .await
                },
                |x, y| async move {
                    let active = proxy.expect("checked proxy.is_some()");
                    call_with_timeout::<_, ()>(active, "PositionPopup", &(x, y)).await
                },
            )
            .await;
            let _ = reply.send(coords);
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

            trigger_auto_paste_with(
                || async move {
                    call_with_timeout::<_, bool>(proxy, "PasteToPrevious", &(is_terminal,)).await
                },
                || async move {
                    tokio::time::sleep(PASTE_FOCUS_DELAY).await;
                    ata_wayland::simulate_paste_shortcut_uinput(is_terminal).await
                },
                id,
                is_terminal,
            )
            .await;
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

async fn trigger_auto_paste_with<NativeFut, UinputFut>(
    native_paste: impl FnOnce() -> NativeFut,
    uinput_fallback: impl FnOnce() -> UinputFut,
    id: i64,
    is_terminal: bool,
) -> bool
where
    NativeFut: std::future::Future<Output = Result<bool, String>>,
    UinputFut: std::future::Future<Output = Result<(), String>>,
{
    match native_paste().await {
        Ok(true) => true,
        Ok(false) => {
            debug!(
                id,
                is_terminal,
                "GNOME Shell PasteToPrevious returned false; falling back to uinput paste"
            );
            if let Err(err) = uinput_fallback().await {
                warn!(id, is_terminal, error = %err, "uinput paste fallback failed");
                return false;
            }
            true
        }
        Err(err) => {
            warn!(
                id,
                is_terminal,
                error = %err,
                "GNOME Shell PasteToPrevious failed; falling back to uinput paste"
            );
            if let Err(fb_err) = uinput_fallback().await {
                warn!(id, is_terminal, error = %fb_err, "uinput paste fallback failed");
                return false;
            }
            true
        }
    }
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
    call_with_custom_timeout(proxy, method, body, BRIDGE_CALL_TIMEOUT).await
}

async fn call_with_custom_timeout<B, R>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
    timeout: Duration,
) -> Result<R, String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'de> serde::Deserialize<'de> + zbus::zvariant::Type,
{
    tokio::time::timeout(timeout, proxy.call::<_, _, R>(method, body))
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
    call_with_custom_timeout_cancellable(proxy, method, body, BRIDGE_CALL_TIMEOUT, cancel).await
}

async fn call_with_custom_timeout_cancellable<B, R>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Option<R>, String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'de> serde::Deserialize<'de> + zbus::zvariant::Type,
{
    tokio::select! {
        _ = cancel.cancelled() => Ok(None),
        res = call_with_custom_timeout(proxy, method, body, timeout) => res.map(Some),
    }
}

fn persist_captured_payload(
    store: &ClipboardStore,
    suppressor: &ClipboardSuppressor,
    kind: PayloadKind,
    bytes: &[u8],
) -> Result<Option<koe_copylite_core::ClipboardItem>, String> {
    match kind {
        PayloadKind::Image => store.insert_image(bytes).map_err(|e| e.to_string()),
        PayloadKind::Text => match std::str::from_utf8(bytes) {
            Ok(text) => {
                if suppressor.is_text_suppressed(text) {
                    debug!("ignoring text clipboard payload suppressed by content hash");
                    return Ok(None);
                }
                store.insert_text(text).map_err(|e| e.to_string())
            }
            Err(err) => {
                debug!(error = %err, "ignoring non-UTF-8 text clipboard payload");
                Ok(None)
            }
        },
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

        let bytes = match call_with_custom_timeout_cancellable::<_, Vec<u8>>(
            &proxy,
            "ReadClipboard",
            &(mime.as_str(),),
            READ_CLIPBOARD_TIMEOUT,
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
            persist_captured_payload(&store_clone, &suppressor_check, kind, &bytes)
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

    fn extension_file_source(file_name: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packaging/gnome-extension/koe@silverkurali.org")
            .join(file_name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
    }

    fn extension_bridge_source() -> String {
        extension_file_source("clipboardBridge.js")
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
            "CurrentProject",
            "CopyDictation",
            "SelectVoiceCompanion",
            "PreviewSelection",
            "HoldDictation",
            "PreviewDictation",
            "GetClipboardFormats",
            "ReadClipboard",
            "SetClipboard",
            "SetConfig",
            "GetPlacementSnapshot",
            "PositionPopup",
            "ActivatePreviousWindow",
            "PasteToPrevious",
            "ShowNativePopup",
            "HideNativePopup",
            "UpdateNativePopup",
            "IsNativePopupVisible",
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

        for signal in ["ClipboardChanged", "PopupAction"] {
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

        for removed in [
            "RestoreSystemSuperV",
            "GetSuperVStatus",
            "ToggleRequested",
            "takeover_super_v",
            "restore_on_disable",
            "grab_accelerator",
            "ungrab_accelerator",
            "allowKeybinding",
            "toggle-message-tray",
            "org.gnome.shell.keybindings",
        ] {
            assert!(
                !js.contains(removed),
                "clipboardBridge.js must not contain legacy shortcut hack {removed}"
            );
            assert!(
                !BRIDGE_INTROSPECT_XML.contains(removed),
                "Rust XML must not contain legacy shortcut hack {removed}"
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
    fn extension_js_disables_bridge_on_enable_and_vanish() {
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
            norm_enable.contains("this._clipboardBridge.enable({enabled: false});"),
            "enable() must initialize clipboardBridge with capture disabled until Koe pushes SyncConfig; got: {norm_enable}"
        );
        assert!(
            !js.contains("takeoverSuperV"),
            "extension.js must not reference legacy takeoverSuperV"
        );
        assert!(
            js.contains("new PopupMenu.PopupMenuItem('历史剪贴板')"),
            "indicator menu item should use portal-agnostic label '历史剪贴板'"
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
            norm_vanish.contains("this._clipboardBridge?.setConfig({enabled: false});"),
            "_onNameVanished() must disable clipboard capture; got: {norm_vanish}"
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
        // A successful transfer can still return zero bytes for a private
        // marker. Only the explicit public value permits a second read.
        for value in [
            b"".as_slice(),
            b"  \0",
            b"unknown",
            b"public\0secret",
            b"\xff",
        ] {
            assert!(should_skip_for_sensitive_hint(Ok(value)), "{value:?}");
        }
        assert!(!should_skip_for_sensitive_hint(Ok(b"public")));
        assert!(!should_skip_for_sensitive_hint(Ok(b" PUBLIC\0\n")));
    }

    #[test]
    fn private_offers_never_fall_through_to_a_text_or_image_copy() {
        for marker in [
            "application/x-keepassxc",
            "org.nspasteboard.ConcealedType",
            "application/x-sensitive",
            "application/X-Secret",
            "x-unknown-passwordmanagerhint",
        ] {
            for mime in ["text/plain", "text/plain;charset=utf-8", "image/png"] {
                let mimes = [mime.to_owned(), marker.to_owned()];
                assert_eq!(select_payload_mime(&mimes), None, "{mimes:?}");
            }
        }
        // Only the known value-bearing hint may be explicitly public.
        let with_hint = ["text/plain".to_owned(), SENSITIVE_MIME_HINT.to_owned()];
        assert!(has_sensitive_hint(&with_hint));
        assert!(select_payload_mime(&with_hint).is_some());
    }

    #[test]
    fn file_offers_never_persist_their_incidental_text_paths() {
        for mime in [
            "x-special/gnome-copied-files",
            "TEXT/URI-LIST",
            "application/x-kde-cutselection",
        ] {
            let mimes = vec!["text/plain;charset=utf-8".to_string(), mime.to_string()];
            assert_eq!(select_payload_mime(&mimes), None);
        }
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
        let focused =
            ToggleSnapshot::from_tuple((100, 80, 800, 600, true, 420, 300, 0, 32, 1920, 1048));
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

    #[tokio::test]
    async fn prepare_popup_toggle_with_handles_online_offline_and_errors() {
        let sample: PlacementSnapshotTuple =
            (100, 80, 800, 600, true, 420, 300, 0, 32, 1920, 1048);
        let expected = popup_coords_from_toggle(ToggleSnapshot::from_tuple(sample));

        // Offline returns None promptly without calling remote closures.
        let offline = prepare_popup_toggle_with(
            false,
            || async { panic!("fetch must not run offline") },
            |_, _| async { panic!("position must not run offline") },
        )
        .await;
        assert_eq!(offline, None);

        // Snapshot error returns None.
        let snap_err = prepare_popup_toggle_with(
            true,
            || async { Err("timeout".to_string()) },
            |_, _| async { panic!("position must not run after snapshot failure") },
        )
        .await;
        assert_eq!(snap_err, None);

        // Position error returns None.
        let pos_err = prepare_popup_toggle_with(
            true,
            || async { Ok(sample) },
            |_, _| async { Err("PositionPopup failed".to_string()) },
        )
        .await;
        assert_eq!(pos_err, None);

        // Success computes coordinates, calls PositionPopup with them, and returns Some.
        let mut positioned = None;
        let ok = prepare_popup_toggle_with(
            true,
            || async { Ok(sample) },
            |x, y| {
                positioned = Some((x, y));
                async { Ok(()) }
            },
        )
        .await;
        assert_eq!(positioned, Some((expected.x, expected.y)));
        assert_eq!(ok, Some((expected.x, expected.y)));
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

    #[test]
    fn persist_captured_payload_rejects_voice_suppressed_text_after_time_guard() {
        use std::sync::Mutex;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let store = ClipboardStore::open(&dir.path().join("clip"), 10).unwrap();

        let base = Instant::now();
        let elapsed = Arc::new(Mutex::new(Duration::ZERO));
        let elapsed_for_clock = Arc::clone(&elapsed);
        let suppressor =
            ClipboardSuppressor::with_clock(Arc::new(move || base + *elapsed_for_clock.lock().unwrap()));

        suppressor.suppress_text("dictated secret", Duration::from_secs(3));
        let guard = suppressor.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN);
        drop(guard);
        *elapsed.lock().unwrap() += Duration::from_millis(750);
        assert!(
            !suppressor.is_suppressed(),
            "time guard must already be expired"
        );
        assert!(suppressor.is_text_suppressed("dictated secret"));

        let skipped = persist_captured_payload(
            &store,
            &suppressor,
            PayloadKind::Text,
            b"dictated secret",
        )
        .unwrap();
        assert!(skipped.is_none(), "voice-suppressed text must be skipped");

        let allowed = persist_captured_payload(
            &store,
            &suppressor,
            PayloadKind::Text,
            b"normal user copy",
        )
        .unwrap()
        .expect("unrelated text must be stored");

        let grouped = store.list_grouped().unwrap();
        assert_eq!(grouped.recent.len(), 1);
        assert_eq!(grouped.recent[0].id, allowed.id);
        assert_eq!(
            store.get_raw_payload(allowed.id).unwrap().unwrap().bytes,
            b"normal user copy"
        );
    }

    #[tokio::test]
    async fn toggle_native_popup_with_handles_offline_hide_and_show() {
        let sample: PlacementSnapshotTuple =
            (100, 80, 800, 600, true, 420, 300, 0, 32, 1920, 1048);
        let expected = popup_coords_from_toggle(ToggleSnapshot::from_tuple(sample));

        let offline = toggle_native_popup_with(
            false,
            true,
            "{}".to_string(),
            || async { panic!("must not query offline") },
            || async { panic!("must not hide offline") },
            || async { panic!("must not snapshot offline") },
            |_, _, _| async { panic!("must not show offline") },
        )
        .await;
        assert_eq!(offline, Ok(false));

        let missing_stream = toggle_native_popup_with(
            true,
            false,
            "{}".to_string(),
            || async { panic!("must not query without PopupAction stream") },
            || async { panic!("must not hide without PopupAction stream") },
            || async { panic!("must not snapshot without PopupAction stream") },
            |_, _, _| async { panic!("must not show without PopupAction stream") },
        )
        .await;
        assert_eq!(missing_stream, Ok(false));

        let mut hid = false;
        let hide_res = toggle_native_popup_with(
            true,
            true,
            "{}".to_string(),
            || async { Ok(true) },
            || async {
                hid = true;
                Ok(())
            },
            || async { panic!("must not snapshot when hiding") },
            |_, _, _| async { panic!("must not show when hiding") },
        )
        .await;
        assert_eq!(hide_res, Ok(true));
        assert!(hid);

        let mut shown = None;
        let shown_slot = &mut shown;
        let show_res = toggle_native_popup_with(
            true,
            true,
            r#"{"pinned":[],"recent":[]}"#.to_string(),
            || async { Ok(false) },
            || async { panic!("must not hide when showing") },
            || async { Ok(sample) },
            |x, y, json| async move {
                *shown_slot = Some((x, y, json));
                Ok(())
            },
        )
        .await;
        assert_eq!(show_res, Ok(true));
        assert_eq!(
            shown,
            Some((
                expected.x,
                expected.y,
                r#"{"pinned":[],"recent":[]}"#.to_string()
            ))
        );

        let timed_out = toggle_native_popup_with(
            true,
            true,
            "{}".to_string(),
            || async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(false)
            },
            || async { Ok(()) },
            || async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(sample)
            },
            |_, _, _| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(())
            },
        )
        .await;
        assert_eq!(timed_out, Err("ToggleNativePopup timed out".to_string()));
    }

    #[tokio::test]
    async fn trigger_auto_paste_prefers_native_paste_and_falls_back_to_uinput() {
        let mut fallback_called = false;
        let ok = trigger_auto_paste_with(
            || async { Ok(true) },
            || async {
                fallback_called = true;
                Ok(())
            },
            1,
            false,
        )
        .await;
        assert!(ok);
        assert!(
            !fallback_called,
            "uinput fallback must not run when native PasteToPrevious succeeds"
        );

        let mut fallback_on_false = false;
        let ok_false = trigger_auto_paste_with(
            || async { Ok(false) },
            || async {
                fallback_on_false = true;
                Ok(())
            },
            2,
            true,
        )
        .await;
        assert!(ok_false);
        assert!(fallback_on_false);

        let mut fallback_on_err = false;
        let failed = trigger_auto_paste_with(
            || async { Err("bridge unavailable".to_string()) },
            || async {
                fallback_on_err = true;
                Err("uinput missing".to_string())
            },
            3,
            false,
        )
        .await;
        assert!(!failed);
        assert!(fallback_on_err);
    }

    #[test]
    fn gnome_shell_51_extension_invariants_hold() {
        let popup_js = extension_file_source("clipboardPopup.js");
        let bridge_js = extension_bridge_source();
        let ext_js = extension_file_source("extension.js");
        let css = extension_file_source("stylesheet.css");

        for (name, src) in [
            ("clipboardPopup.js", &popup_js),
            ("clipboardBridge.js", &bridge_js),
            ("extension.js", &ext_js),
        ] {
            assert!(
                !src.contains("vertical: true"),
                "{name} must use orientation: Clutter.Orientation.VERTICAL instead of vertical: true"
            );
            assert!(
                !src.contains("async disable(") && !src.contains("async destroy("),
                "{name} must keep disable()/destroy() strictly synchronous"
            );
        }

        assert!(
            popup_js.contains("Shell.ActionMode.POPUP"),
            "clipboardPopup.js must use Shell.ActionMode.POPUP modal grab"
        );
        assert!(
            !popup_js.contains("global.stage.connect("),
            "clipboardPopup.js must NOT attach modal events to global.stage"
        );
        assert!(
            popup_js.contains("Clutter.ClickGesture"),
            "clipboardPopup.js must attach Clutter.ClickGesture to the grabbed container"
        );
        assert!(
            popup_js.contains("Clutter.KeyController"),
            "clipboardPopup.js must attach Clutter.KeyController to the grabbed container on GNOME Shell 51"
        );
        assert!(
            popup_js.contains("St.SystemColorScheme.PREFER_DARK"),
            "clipboardPopup.js must detect default light theme via !== PREFER_DARK"
        );
        assert!(
            popup_js.contains("scale_factor"),
            "clipboardPopup.js must account for HiDPI scale_factor when clamping work area"
        );
        assert!(
            popup_js.contains("Main.overview.connect('showing'"),
            "clipboardPopup.js must dismiss when GNOME Overview opens"
        );
        assert!(
            !popup_js.contains("new Gio.BytesIcon("),
            "clipboardPopup.js must use Gio.BytesIcon.new(...) instead of positional new Gio.BytesIcon(...) which yields null bytes in GJS"
        );
        assert!(
            popup_js.contains("Gio.BytesIcon.new("),
            "clipboardPopup.js must construct inline SVG icons via Gio.BytesIcon.new(...)"
        );
        assert!(
            popup_js.contains("Main.inputMethod") && popup_js.contains("_detachCaretObservers"),
            "clipboardPopup.js must anchor near active text caret and detach observers synchronously on destroy"
        );
        assert!(
            popup_js.contains("style_class: 'koe-clip-card-body',\n            x_expand: true,\n            y_expand: false,"),
            "clipboardPopup.js cards must keep y_expand: false so short lists stay compact instead of stretching vertically"
        );
        assert!(
            popup_js.contains("EASE_OUT_QUAD")
                && popup_js.contains("EASE_IN_QUAD")
                && popup_js.contains("translation_y"),
            "clipboardPopup.js must animate enter and exit with capsule-matched easing and subtle slide"
        );
        assert!(
            css.contains("width: 356px;") && css.contains("height: 420px;"),
            "stylesheet.css must keep fixed Style B 356x420 popup dimensions across empty and non-empty states"
        );
    }
}
