use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config};
use gtk4::{glib, prelude::*};
use koe_copylite_core::{
    ClipboardStore, GroupedItems, PortalShortcutCmd, PortalShortcutState,
};
use koe_copylite_ui::{ClipboardHistoryView, HistoryViewCallbacks};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;
use tracing::warn;

use crate::clipboard_bridge::ClipboardBridgeCmd;
use crate::scroll_top_fab::wrap_with_scroll_top_fab;
use crate::window::persist_config_mutation_serialized;

pub fn humanize_portal_trigger(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.contains('<') || !trimmed.contains('>') {
        return trimmed.to_string();
    }

    let stripped = trimmed
        .strip_prefix("按 ")
        .or_else(|| trimmed.strip_prefix("按"))
        .or_else(|| trimmed.strip_prefix("Press "))
        .unwrap_or(trimmed)
        .trim();

    let mut rest = stripped;
    let mut parts: Vec<String> = Vec::new();
    while let Some(after_open) = rest.strip_prefix('<') {
        let Some((token, tail)) = after_open.split_once('>') else {
            return trimmed.to_string();
        };
        let label = match token.trim().to_ascii_lowercase().as_str() {
            "super" | "logo" | "meta" | "mod4" => "Super",
            "control" | "ctrl" | "primary" => "Ctrl",
            "alt" | "mod1" => "Alt",
            "shift" => "Shift",
            other if !other.is_empty() => token.trim(),
            _ => continue,
        };
        parts.push(label.to_string());
        rest = tail.trim_start();
    }

    let key = rest.trim();
    if !key.is_empty() {
        let formatted_key = if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() {
            key.to_ascii_uppercase()
        } else {
            key.to_string()
        };
        parts.push(formatted_key);
    }

    if parts.is_empty() {
        trimmed.to_string()
    } else {
        parts.join(" + ")
    }
}

pub fn format_portal_shortcut_status(enabled: bool, state: &PortalShortcutState) -> String {
    if !enabled {
        return "已暂停（开启“启用历史剪贴板”后恢复监听）".to_string();
    }
    if !state.available {
        return "未检测到 GNOME 全局快捷键 Portal（可在系统设置 → 键盘中查看）".to_string();
    }
    if let Some(trigger) = state
        .trigger_description
        .as_deref()
        .map(humanize_portal_trigger)
        .filter(|s| !s.is_empty())
    {
        return format!("当前 GNOME 系统快捷键：{trigger}（与系统设置 → 键盘联动）");
    }
    if state.registered {
        return "已登记到 GNOME，尚未设置按键（点击右侧“配置快捷键”绑定）".to_string();
    }
    "尚未绑定快捷键（点击右侧“配置快捷键”调用 GNOME 原生弹窗）".to_string()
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
    pub nav_page: adw::NavigationPage,
    pub settings_subpage: adw::NavigationPage,
    enabled_row: adw::SwitchRow,
    auto_paste_row: adw::SwitchRow,
    shortcut_row: adw::ActionRow,
    configure_shortcut_btn: gtk4::Button,
    history_view: Rc<ClipboardHistoryView>,
    history_stack: gtk4::Stack,
    empty_history: adw::StatusPage,
    portal_state: RefCell<PortalShortcutState>,
    enabled: Cell<bool>,
    syncing: Cell<bool>,

    state: Arc<AppState>,
    bridge_cmd_tx: mpsc::UnboundedSender<ClipboardBridgeCmd>,
    portal_cmd_tx: mpsc::UnboundedSender<PortalShortcutCmd>,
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
        portal_cmd_tx: mpsc::UnboundedSender<PortalShortcutCmd>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_preview: Rc<dyn Fn()>,
        on_open_settings: Rc<dyn Fn()>,
        refresh_all: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        // ── Root Page: 100% full-height clipboard history ────────────────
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

        let history_view = ClipboardHistoryView::new_inline(history_callbacks);
        history_view.widget().set_hexpand(true);

        let history_content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(14)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .hexpand(true)
            .build();
        history_content.append(history_view.widget());

        let history_clamp = adw::Clamp::builder()
            .maximum_size(840)
            .child(&history_content)
            .build();
        let history_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&history_clamp)
            .build();

        let history_overlay = wrap_with_scroll_top_fab(&history_scroller);

        let root_header = adw::HeaderBar::new();
        let settings_btn = gtk4::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text("剪贴板设置与快捷键")
            .build();
        settings_btn.connect_clicked(move |_| (on_open_settings)());
        root_header.pack_end(&settings_btn);

        let root_toolbar = adw::ToolbarView::new();
        root_toolbar.add_top_bar(&root_header);
        let setup = gtk4::Button::builder()
            .label("剪贴板设置")
            .css_classes(["pill"])
            .halign(gtk4::Align::Center)
            .build();
        setup.connect_clicked(move |_| settings_btn.emit_clicked());
        let empty_history = adw::StatusPage::builder()
            .paintable(&crate::appearance::mascot_paintable())
            .child(&setup)
            .build();
        let history_stack = gtk4::Stack::new();
        history_stack.add_named(&empty_history, Some("empty"));
        history_stack.add_named(&history_overlay, Some("items"));
        root_toolbar.set_content(Some(&history_stack));

        let nav_page = adw::NavigationPage::builder()
            .tag("clipboard")
            .title("历史剪贴板")
            .child(&root_toolbar)
            .build();

        // ── Subpage: 剪贴板设置 ──────────────────────────────────────────
        let settings_content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        let settings_group = adw::PreferencesGroup::builder()
            .title("剪贴板行为")
            .description("通过 GNOME 全局快捷键 Portal 呼出极简历史浮窗，语音转文字内容严格不进入剪贴板")
            .build();

        let enabled_row = adw::SwitchRow::builder()
            .title("启用历史剪贴板")
            .subtitle("后台记录纯文本与图片，通过全局快捷键呼出浮窗")
            .build();

        let auto_paste_row = adw::SwitchRow::builder()
            .title("选中自动粘贴")
            .subtitle("在浮窗中点击或回车选中条目后，自动粘贴到上一个输入窗口")
            .build();

        settings_group.add(&enabled_row);
        settings_group.add(&auto_paste_row);
        settings_content.append(&settings_group);

        let shortcut_group = adw::PreferencesGroup::builder()
            .title("全局快捷键")
            .description("使用 GNOME 官方 GlobalShortcuts Portal，与系统设置 → 键盘联动")
            .build();

        let configure_shortcut_btn = gtk4::Button::builder()
            .label("配置快捷键")
            .valign(gtk4::Align::Center)
            .build();

        let preview_btn = gtk4::Button::builder()
            .label("预览浮窗")
            .valign(gtk4::Align::Center)
            .css_classes(["flat", "pill"])
            .build();

        let shortcut_row = adw::ActionRow::builder()
            .title("呼出剪贴板浮窗")
            .use_markup(false)
            .build();
        shortcut_row.add_suffix(&preview_btn);
        shortcut_row.add_suffix(&configure_shortcut_btn);

        shortcut_group.add(&shortcut_row);
        settings_content.append(&shortcut_group);

        let settings_clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&settings_content)
            .build();
        let settings_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&settings_clamp)
            .build();
        let settings_toolbar = adw::ToolbarView::new();
        settings_toolbar.add_top_bar(&adw::HeaderBar::new());
        settings_toolbar.set_content(Some(&settings_scroller));

        let settings_subpage = adw::NavigationPage::builder()
            .tag("clipboard-settings")
            .title("剪贴板设置")
            .child(&settings_toolbar)
            .build();

        let page = Rc::new(Self {
            nav_page,
            settings_subpage,
            enabled_row,
            auto_paste_row,
            shortcut_row,
            configure_shortcut_btn,
            history_view,
            history_stack,
            empty_history,
            portal_state: RefCell::new(PortalShortcutState::default()),
            enabled: Cell::new(initial_cfg.clipboard.enabled),
            syncing: Cell::new(false),
            state,
            bridge_cmd_tx,
            portal_cmd_tx,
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
                page.enabled.set(enabled);
                page.refresh_shortcut_row();

                let _ = page
                    .bridge_cmd_tx
                    .send(ClipboardBridgeCmd::SyncConfig { enabled });
                let _ = page.portal_cmd_tx.send(PortalShortcutCmd::SetEnabled {
                    enabled,
                    prompt_bind_if_unregistered: enabled,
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
            page.configure_shortcut_btn.connect_clicked(move |_| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                let _ = page.portal_cmd_tx.send(PortalShortcutCmd::OpenConfigure {
                    parent_window: String::new(),
                });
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
        self.refresh_shortcut_row();
    }

    pub fn update_portal_state(&self, portal_state: &PortalShortcutState) {
        *self.portal_state.borrow_mut() = portal_state.clone();
        self.refresh_shortcut_row();
    }

    pub fn set_items(&self, grouped: &GroupedItems) {
        self.history_view.set_items(grouped);
        let empty = grouped.pinned.is_empty() && grouped.recent.is_empty();
        self.history_stack
            .set_visible_child_name(if empty { "empty" } else { "items" });
    }

    fn refresh_shortcut_row(&self) {
        let enabled = self.enabled.get();
        let (title, hint) = if enabled {
            (
                "还没有复制记录",
                "复制一段文字或一张图片，就能在这里找到它。",
            )
        } else {
            (
                "剪贴板历史已关闭",
                "在剪贴板设置里开启记录后，就能找回复制过的文字和图片。",
            )
        };
        self.empty_history.set_title(title);
        self.empty_history.set_description(Some(hint));
        let subtitle = format_portal_shortcut_status(enabled, &self.portal_state.borrow());
        self.shortcut_row.set_subtitle(&subtitle);
        self.configure_shortcut_btn.set_sensitive(enabled);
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
                        let _ = page.bridge_cmd_tx.send(ClipboardBridgeCmd::SyncConfig {
                            enabled: reverted.clipboard.enabled,
                        });
                        let _ = page.portal_cmd_tx.send(PortalShortcutCmd::SetEnabled {
                            enabled: reverted.clipboard.enabled,
                            prompt_bind_if_unregistered: false,
                        });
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
    fn portal_shortcut_status_formats_all_five_states_in_chinese() {
        let unavailable = PortalShortcutState {
            available: false,
            ..PortalShortcutState::default()
        };
        assert_eq!(
            format_portal_shortcut_status(false, &unavailable),
            "已暂停（开启“启用历史剪贴板”后恢复监听）"
        );
        assert_eq!(
            format_portal_shortcut_status(true, &unavailable),
            "未检测到 GNOME 全局快捷键 Portal（可在系统设置 → 键盘中查看）"
        );

        let bound = PortalShortcutState {
            available: true,
            registered: true,
            trigger_description: Some("Super+V".to_string()),
            ..PortalShortcutState::default()
        };
        assert_eq!(
            format_portal_shortcut_status(true, &bound),
            "当前 GNOME 系统快捷键：Super+V（与系统设置 → 键盘联动）"
        );

        let gnome_zh_bound = PortalShortcutState {
            available: true,
            registered: true,
            trigger_description: Some("按 <Super>v".to_string()),
            ..PortalShortcutState::default()
        };
        assert_eq!(
            format_portal_shortcut_status(true, &gnome_zh_bound),
            "当前 GNOME 系统快捷键：Super + V（与系统设置 → 键盘联动）"
        );
        assert_eq!(humanize_portal_trigger("<Control><Alt>v"), "Ctrl + Alt + V");

        let registered_unbound = PortalShortcutState {
            available: true,
            registered: true,
            trigger_description: Some("   ".to_string()),
            ..PortalShortcutState::default()
        };
        assert_eq!(
            format_portal_shortcut_status(true, &registered_unbound),
            "已登记到 GNOME，尚未设置按键（点击右侧“配置快捷键”绑定）"
        );

        let unregistered = PortalShortcutState {
            available: true,
            registered: false,
            trigger_description: None,
            ..PortalShortcutState::default()
        };
        assert_eq!(
            format_portal_shortcut_status(true, &unregistered),
            "尚未绑定快捷键（点击右侧“配置快捷键”调用 GNOME 原生弹窗）"
        );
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
