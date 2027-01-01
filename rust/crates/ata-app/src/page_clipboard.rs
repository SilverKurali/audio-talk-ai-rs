use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config};
use gtk4::{glib, prelude::*};
use koe_copylite_core::{ClipboardStore, GroupedItems};
use koe_copylite_ui::{ClipboardHistoryView, HistoryViewCallbacks};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;
use tracing::warn;

use crate::clipboard_bridge::ClipboardBridgeCmd;
use crate::window::persist_config_mutation_serialized;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SuperVStatusInfo {
    pub grabbed: bool,
    pub taken_over: bool,
}

pub fn format_super_v_status(
    enabled: bool,
    takeover_super_v: bool,
    status: SuperVStatusInfo,
) -> &'static str {
    if status.grabbed {
        if status.taken_over {
            "已接管（GNOME 通知栏保留 Super + M）"
        } else {
            "已接管 Super + V 快捷键"
        }
    } else if enabled && takeover_super_v {
        "正在等待 GNOME 扩展连接（更新扩展后需注销重登生效）"
    } else {
        "未接管（当前由 GNOME 通知栏使用）"
    }
}

pub fn super_v_action_label(takeover_super_v: bool) -> &'static str {
    if takeover_super_v {
        "恢复通知栏默认"
    } else {
        "接管 Super + V"
    }
}

pub fn format_copy_result_toast(res: &Result<(), String>) -> String {
    match res {
        Ok(()) => "已复制到剪贴板".to_string(),
        Err(err) => format!("复制失败：{err}"),
    }
}

pub(crate) enum ClipboardItemOp {
    TogglePin(i64),
    Delete(i64),
    ClearUnpinned,
}

pub(crate) fn spawn_clipboard_item_op(
    op: ClipboardItemOp,
    store: &Arc<ClipboardStore>,
    tokio_handle: &tokio::runtime::Handle,
    toasts: &adw::ToastOverlay,
    refresh_all: &Rc<dyn Fn()>,
) {
    let store = Arc::clone(store);
    let (tx, rx) = async_channel::bounded(1);
    tokio_handle.spawn_blocking(move || {
        let res = match op {
            ClipboardItemOp::TogglePin(id) => store.toggle_pin(id).map(|_| ()),
            ClipboardItemOp::Delete(id) => store.delete(id).map(|_| ()),
            ClipboardItemOp::ClearUnpinned => store.clear_unpinned().map(|_| ()),
        }
        .map_err(|err| err.to_string());
        let _ = tx.send_blocking(res);
    });

    let toasts = toasts.clone();
    let refresh_all = Rc::clone(refresh_all);
    glib::MainContext::default().spawn_local(async move {
        match rx.recv().await {
            Ok(Ok(())) => refresh_all(),
            Ok(Err(err)) => {
                warn!(%err, "clipboard store mutation failed");
                toasts.add_toast(adw::Toast::new(&format!("操作剪贴板历史失败：{err}")));
            }
            Err(_) => {
                warn!("clipboard store mutation task dropped unexpectedly");
            }
        }
    });
}

pub(crate) struct ClipboardPage {
    pub root: gtk4::Box,
    enabled_row: adw::SwitchRow,
    auto_paste_row: adw::SwitchRow,
    super_v_row: adw::ActionRow,
    super_v_toggle_btn: gtk4::Button,
    history_view: Rc<ClipboardHistoryView>,
    super_v_status: Cell<SuperVStatusInfo>,
    enabled: Cell<bool>,
    takeover_super_v: Cell<bool>,
    syncing: Cell<bool>,

    state: Arc<AppState>,
    bridge_cmd_tx: mpsc::UnboundedSender<ClipboardBridgeCmd>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl ClipboardPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        initial_cfg: &Config,
        state: Arc<AppState>,
        clipboard_store: Arc<ClipboardStore>,
        bridge_cmd_tx: mpsc::UnboundedSender<ClipboardBridgeCmd>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_preview: Rc<dyn Fn()>,
        refresh_all: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .vexpand(true)
            .hexpand(true)
            .build();

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(16)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .vexpand(true)
            .hexpand(true)
            .build();

        let settings_group = adw::PreferencesGroup::builder()
            .title("剪贴板设置")
            .description("全局 Super + V 呼出极简历史浮窗，与语音自动上屏协同防污染")
            .build();

        let enabled_row = adw::SwitchRow::builder()
            .title("启用历史剪贴板")
            .subtitle("后台记录纯文本与图片，按 Super + V 呼出浮窗")
            .build();

        let auto_paste_row = adw::SwitchRow::builder()
            .title("选中自动粘贴")
            .subtitle("在浮窗中点击或回车选中条目后，自动粘贴到上一个输入窗口")
            .build();

        let super_v_toggle_btn = gtk4::Button::builder()
            .valign(gtk4::Align::Center)
            .build();

        let preview_btn = gtk4::Button::builder()
            .label("预览浮窗")
            .valign(gtk4::Align::Center)
            .css_classes(["flat", "pill"])
            .build();

        let super_v_row = adw::ActionRow::builder()
            .title("Super + V 快捷键")
            .build();
        super_v_row.add_suffix(&preview_btn);
        super_v_row.add_suffix(&super_v_toggle_btn);

        settings_group.add(&enabled_row);
        settings_group.add(&auto_paste_row);
        settings_group.add(&super_v_row);
        content.append(&settings_group);

        let history_callbacks = {
            let cmd_tx = bridge_cmd_tx.clone();
            let toasts_activate = toast_overlay.clone();
            let handle_activate = tokio_handle.clone();
            let on_activate: Rc<dyn Fn(i64)> = Rc::new(move |id| {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                if cmd_tx
                    .send(ClipboardBridgeCmd::CopyItem {
                        id,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    toasts_activate.add_toast(adw::Toast::new(&format_copy_result_toast(&Err(
                        "剪贴板服务未运行".to_string(),
                    ))));
                    return;
                }
                let (done_tx, done_rx) = async_channel::bounded(1);
                handle_activate.spawn(async move {
                    let res =
                        match tokio::time::timeout(std::time::Duration::from_secs(3), reply_rx)
                            .await
                        {
                            Ok(Ok(inner)) => inner,
                            Ok(Err(_)) => Err("剪贴板服务已关闭".to_string()),
                            Err(_) => Err("写入剪贴板超时".to_string()),
                        };
                    let _ = done_tx.send(res).await;
                });
                let toasts_done = toasts_activate.clone();
                glib::MainContext::default().spawn_local(async move {
                    let msg = match done_rx.recv().await {
                        Ok(res) => format_copy_result_toast(&res),
                        Err(_) => format_copy_result_toast(&Err("剪贴板服务未响应".to_string())),
                    };
                    toasts_done.add_toast(adw::Toast::new(&msg));
                });
            });

            let store_pin = Arc::clone(&clipboard_store);
            let handle_pin = tokio_handle.clone();
            let toasts_pin = toast_overlay.clone();
            let refresh_pin = Rc::clone(&refresh_all);
            let on_toggle_pin: Rc<dyn Fn(i64)> = Rc::new(move |id| {
                spawn_clipboard_item_op(
                    ClipboardItemOp::TogglePin(id),
                    &store_pin,
                    &handle_pin,
                    &toasts_pin,
                    &refresh_pin,
                );
            });

            let store_del = Arc::clone(&clipboard_store);
            let handle_del = tokio_handle.clone();
            let toasts_del = toast_overlay.clone();
            let refresh_del = Rc::clone(&refresh_all);
            let on_delete: Rc<dyn Fn(i64)> = Rc::new(move |id| {
                spawn_clipboard_item_op(
                    ClipboardItemOp::Delete(id),
                    &store_del,
                    &handle_del,
                    &toasts_del,
                    &refresh_del,
                );
            });

            let store_clear = Arc::clone(&clipboard_store);
            let handle_clear = tokio_handle.clone();
            let toasts_clear = toast_overlay.clone();
            let refresh_clear = Rc::clone(&refresh_all);
            let on_clear_unpinned: Rc<dyn Fn()> = Rc::new(move || {
                spawn_clipboard_item_op(
                    ClipboardItemOp::ClearUnpinned,
                    &store_clear,
                    &handle_clear,
                    &toasts_clear,
                    &refresh_clear,
                );
            });

            HistoryViewCallbacks {
                on_activate,
                on_toggle_pin,
                on_delete,
                on_clear_unpinned,
            }
        };

        let history_view = ClipboardHistoryView::new(history_callbacks);
        history_view.widget().set_vexpand(true);
        history_view.widget().set_hexpand(true);
        content.append(history_view.widget());

        let clamp = adw::Clamp::builder()
            .maximum_size(820)
            .vexpand(true)
            .hexpand(true)
            .child(&content)
            .build();
        root.append(&clamp);

        let page = Rc::new(Self {
            root,
            enabled_row,
            auto_paste_row,
            super_v_row,
            super_v_toggle_btn,
            history_view,
            super_v_status: Cell::new(SuperVStatusInfo::default()),
            enabled: Cell::new(initial_cfg.clipboard.enabled),
            takeover_super_v: Cell::new(initial_cfg.clipboard.takeover_super_v),
            syncing: Cell::new(false),
            state,
            bridge_cmd_tx,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        page.apply_config_to_widgets(initial_cfg);

        {
            let weak = Rc::downgrade(&page);
            page.enabled_row.connect_active_notify(move |switch| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                if page.syncing.get() {
                    return;
                }
                let enabled = switch.is_active();
                let takeover_super_v = page.takeover_super_v.get();
                page.enabled.set(enabled);
                page.refresh_super_v_row();

                let _ = page.bridge_cmd_tx.send(ClipboardBridgeCmd::SyncConfig {
                    enabled,
                    takeover_super_v,
                    restore_on_disable: !enabled,
                });

                page.persist_clipboard_change(
                    move |cfg| {
                        let mut next = cfg.clone();
                        next.clipboard.enabled = enabled;
                        Ok(next)
                    },
                    true,
                );
            });
        }

        {
            let weak = Rc::downgrade(&page);
            page.auto_paste_row.connect_active_notify(move |switch| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                if page.syncing.get() {
                    return;
                }
                let auto_paste = switch.is_active();
                page.persist_clipboard_change(
                    move |cfg| {
                        let mut next = cfg.clone();
                        next.clipboard.auto_paste = auto_paste;
                        Ok(next)
                    },
                    false,
                );
            });
        }

        {
            let weak = Rc::downgrade(&page);
            page.super_v_toggle_btn.connect_clicked(move |_| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                let next_takeover = !page.takeover_super_v.get();
                let current_enabled = page.enabled.get();
                page.takeover_super_v.set(next_takeover);
                page.refresh_super_v_row();
                if !next_takeover {
                    let _ = page
                        .bridge_cmd_tx
                        .send(ClipboardBridgeCmd::RestoreSystemSuperV);
                } else {
                    let _ = page.bridge_cmd_tx.send(ClipboardBridgeCmd::SyncConfig {
                        enabled: current_enabled,
                        takeover_super_v: true,
                        restore_on_disable: false,
                    });
                }
                page.persist_clipboard_change(
                    move |cfg| {
                        let mut next = cfg.clone();
                        next.clipboard.takeover_super_v = next_takeover;
                        Ok(next)
                    },
                    true,
                );
            });
        }

        preview_btn.connect_clicked(move |_| (on_preview)());

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.syncing.set(true);
        self.enabled_row.set_active(cfg.clipboard.enabled);
        self.auto_paste_row.set_active(cfg.clipboard.auto_paste);
        self.syncing.set(false);

        self.enabled.set(cfg.clipboard.enabled);
        self.takeover_super_v.set(cfg.clipboard.takeover_super_v);
        self.refresh_super_v_row();
    }

    pub fn update_super_v_status(&self, grabbed: bool, taken_over: bool) {
        self.super_v_status.set(SuperVStatusInfo {
            grabbed,
            taken_over,
        });
        self.refresh_super_v_row();
    }

    pub fn set_items(&self, grouped: &GroupedItems) {
        self.history_view.set_items(grouped);
    }

    fn refresh_super_v_row(&self) {
        let enabled = self.enabled.get();
        let subtitle = format_super_v_status(
            enabled,
            self.takeover_super_v.get(),
            self.super_v_status.get(),
        );
        self.super_v_row.set_subtitle(subtitle);
        self.super_v_toggle_btn
            .set_label(super_v_action_label(self.takeover_super_v.get()));
        self.super_v_toggle_btn.set_sensitive(enabled);
    }

    fn persist_clipboard_change<F>(self: &Rc<Self>, mutate: F, resync_bridge_on_error: bool)
    where
        F: FnOnce(&Config) -> Result<Config, String> + Send + 'static,
    {
        let state = Arc::clone(&self.state);
        let cfg_path = self.config_path.clone();
        let key_path = self.key_path.clone();
        let save_lock = Arc::clone(&self.config_save_lock);
        let (tx, rx) = async_channel::bounded(1);

        self.tokio_handle.spawn(async move {
            let res = persist_config_mutation_serialized(
                state,
                cfg_path,
                key_path,
                save_lock,
                mutate,
                None,
            )
            .await;
            let _ = tx.send(res).await;
        });

        let weak = Rc::downgrade(self);
        let toasts = self.toast_overlay.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(Err(err)) = rx.recv().await {
                warn!(%err, "failed to persist clipboard config");
                if let Some(page) = weak.upgrade() {
                    let reverted = page.state.current_config();
                    page.apply_config_to_widgets(&reverted);
                    if resync_bridge_on_error {
                        if reverted.clipboard.takeover_super_v {
                            let _ = page.bridge_cmd_tx.send(ClipboardBridgeCmd::SyncConfig {
                                enabled: reverted.clipboard.enabled,
                                takeover_super_v: true,
                                restore_on_disable: !reverted.clipboard.enabled,
                            });
                        } else {
                            let _ = page
                                .bridge_cmd_tx
                                .send(ClipboardBridgeCmd::RestoreSystemSuperV);
                        }
                    }
                }
                toasts.add_toast(adw::Toast::new(&err));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use koe_copylite_core::{ClipboardStore, ClipboardSuppressor, DEFAULT_SUPPRESSION_COOLDOWN};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn super_v_status_formats_all_states_in_chinese() {
        assert_eq!(
            format_super_v_status(
                true,
                true,
                SuperVStatusInfo {
                    grabbed: true,
                    taken_over: true,
                }
            ),
            "已接管（GNOME 通知栏保留 Super + M）"
        );
        assert_eq!(
            format_super_v_status(
                true,
                true,
                SuperVStatusInfo {
                    grabbed: true,
                    taken_over: false,
                }
            ),
            "已接管 Super + V 快捷键"
        );
        assert_eq!(
            format_super_v_status(
                true,
                true,
                SuperVStatusInfo {
                    grabbed: false,
                    taken_over: false,
                }
            ),
            "正在等待 GNOME 扩展连接（更新扩展后需注销重登生效）"
        );
        assert_eq!(
            format_super_v_status(
                false,
                true,
                SuperVStatusInfo {
                    grabbed: false,
                    taken_over: false,
                }
            ),
            "未接管（当前由 GNOME 通知栏使用）"
        );
        assert_eq!(
            format_super_v_status(
                true,
                false,
                SuperVStatusInfo {
                    grabbed: false,
                    taken_over: false,
                }
            ),
            "未接管（当前由 GNOME 通知栏使用）"
        );
    }

    #[test]
    fn super_v_action_label_toggles_with_takeover_flag() {
        assert_eq!(super_v_action_label(true), "恢复通知栏默认");
        assert_eq!(super_v_action_label(false), "接管 Super + V");
    }

    #[test]
    fn copy_result_toast_reports_success_and_error_explicitly() {
        assert_eq!(format_copy_result_toast(&Ok(())), "已复制到剪贴板");
        assert_eq!(
            format_copy_result_toast(&Err("wl-copy missing".to_string())),
            "复制失败：wl-copy missing"
        );
    }

    #[test]
    fn clipboard_store_mutations_dedup_and_suppressor_hold_cleanly() {
        let dir = tempdir().unwrap();
        let store = ClipboardStore::open(&dir.path().join("clipboard"), 50).unwrap();
        let suppressor = ClipboardSuppressor::new();

        let first = store.insert_text("hello koe").unwrap().unwrap();
        let dup = store.insert_text("hello koe").unwrap().unwrap();
        assert_eq!(first.id, dup.id, "duplicate text should coalesce in place");

        let pinned = store.toggle_pin(first.id).unwrap().unwrap();
        assert!(pinned.pinned);

        let second = store.insert_text("second item").unwrap().unwrap();
        assert_eq!(store.clear_unpinned().unwrap(), 1);

        let grouped = store.list_grouped().unwrap();
        assert_eq!(grouped.pinned.len(), 1);
        assert_eq!(grouped.pinned[0].id, first.id);
        assert!(grouped.recent.is_empty());
        assert!(store.get_raw_payload(second.id).unwrap().is_none());

        let guard = suppressor.begin_suppression(DEFAULT_SUPPRESSION_COOLDOWN);
        assert!(suppressor.is_suppressed());
        let raw = store.get_raw_payload(first.id).unwrap().unwrap();
        assert_eq!(raw.bytes, b"hello koe");
        drop(guard);
        assert!(suppressor.is_suppressed());
    }
}
