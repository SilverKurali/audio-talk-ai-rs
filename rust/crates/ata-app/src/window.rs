use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use ata_core::{AppState, ClipboardConfig, Config, VoiceState, VoiceStats, VoiceStatus, save_config};
use ata_wayland::DoctorReport;
use gtk4::{gdk, gio, glib, prelude::*};
use koe_copylite_core::{
    GroupedItems, NativePopupPayload, PortalShortcutCmd, PortalShortcutEvent,
    spawn_portal_shortcuts_task,
};
use koe_copylite_ui::{ClipboardPopupWindow, PopupCallbacks};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::autostart::sync_autostart;
use crate::clipboard_bridge::{
    ClipboardBridgeCmd, ClipboardBridgeEvent, KOE_CLIPBOARD_POPUP_TITLE,
    spawn_clipboard_bridge_task,
};
use crate::dbus_shell::{ShellCommand, ShellSnapshot, spawn_shell_dbus_service};
use crate::page_about::AboutPage;
use crate::page_accuracy::AccuracyPage;
use crate::page_asr::AsrPage;
use crate::page_audio::AudioPage;
use crate::page_clipboard::{ClipboardItemOp, ClipboardPage, spawn_clipboard_item_op};
use crate::page_history::HistoryPage;
use crate::page_system::SystemPage;
use crate::page_voice::VoicePage;
use crate::search_index::{SearchEntry, filter_search_entries};
use crate::tray::spawn_fallback_tray_task;
use crate::updater::should_run_silent_check_now;
use crate::{AppLaunchHooks, BackendCommand};

const APP_ID: &str = "org.silverkurali.Koe";

enum UiEvent {
    Status(VoiceStatus),
    PartialText(String),
    Stats(VoiceStats),
    Config(Box<Config>),
    Doctor(DoctorReport),
    LogLine(String),
    HistoryChanged,
    Clipboard(ClipboardBridgeEvent),
    PortalShortcut(PortalShortcutEvent),
    Shell(ShellCommand),
    Shutdown,
}

enum NativeToggleOutcome {
    Handled,
    Fallback { try_position: bool },
}

fn serialize_native_popup_payload(grouped: &GroupedItems, auto_paste: bool) -> Option<String> {
    #[derive(serde::Serialize)]
    struct Popup {
        #[serde(flatten)]
        items: NativePopupPayload,
        file_auto_paste: bool,
    }
    let payload = Popup {
        items: NativePopupPayload::from_grouped(grouped),
        file_auto_paste: auto_paste,
    };
    match serde_json::to_string(&payload) {
        Ok(json) => Some(json),
        Err(err) => {
            warn!(%err, "failed to serialize native clipboard popup payload");
            None
        }
    }
}

const KNOWN_SUBPAGE_TAGS: &[&str] = &[
    "clipboard-settings",
    "voice-backpack",
    "voice-report",
    "accuracy-context",
    "accuracy-hotwords",
    "accuracy-commands",
    "accuracy-projects",
    "accuracy-replacements",
    "system-logs",
];

struct AppUi {
    backpack: Rc<crate::page_backpack::BackpackPage>,
    report: Rc<crate::page_report::ReportPage>,
    window: adw::ApplicationWindow,
    split_view: adw::NavigationSplitView,
    sidebar_list: gtk4::ListBox,
    search_bar: gtk4::SearchBar,
    nav_view: adw::NavigationView,
    syncing_nav: Cell<bool>,
    hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
}

pub fn page_index_and_title(name: &str) -> (i32, &'static str) {
    match name {
        "clipboard" => (1, "历史剪贴板"),
        "history" => (2, "转写历史"),
        "audio" => (3, "音频采集"),
        "accuracy" => (4, "识别与词库"),
        "doubao" => (5, "语音引擎"),
        "system" | "doctor" => (6, "常规与诊断"),
        "about" => (7, "关于"),
        _ => (0, "语音输入"),
    }
}

pub fn page_name_and_title_for_index(idx: i32) -> (&'static str, &'static str) {
    match idx {
        1 => ("clipboard", "历史剪贴板"),
        2 => ("history", "转写历史"),
        3 => ("audio", "音频采集"),
        4 => ("accuracy", "识别与词库"),
        5 => ("doubao", "语音引擎"),
        6 => ("system", "常规与诊断"),
        7 => ("about", "关于"),
        _ => ("voice", "语音输入"),
    }
}

/// Returns `true` when a hairline group divider should appear directly above sidebar row `idx`.
///
/// Groups:
/// - Core (0..=2): `voice`, `clipboard`, `history`
/// - Audio & ASR (3..=5): `audio`, `accuracy`, `doubao`
/// - System (6..=7): `system`, `about`
pub fn sidebar_group_boundary_before(idx: i32) -> bool {
    matches!(idx, 3 | 6)
}

fn canonical_page_id(name: &str) -> &'static str {
    let (idx, _) = page_index_and_title(name);
    page_name_and_title_for_index(idx).0
}

pub(crate) fn navigation_target_tags(
    page_id: &str,
    subpage_tag: Option<&str>,
) -> Vec<&'static str> {
    let root = canonical_page_id(page_id);
    if let Some(sub) = subpage_tag
        && let Some(&static_sub) = KNOWN_SUBPAGE_TAGS.iter().find(|&&t| t == sub)
    {
        return vec![root, static_sub];
    }
    vec![root]
}

pub(crate) fn resolve_search_activate_target(query: &str) -> Option<&'static SearchEntry> {
    filter_search_entries(query).into_iter().next()
}

pub(crate) fn should_capture_search_hotkey(key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let relevant = mods
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK);
    relevant == gdk::ModifierType::CONTROL_MASK && matches!(key, gdk::Key::f | gdk::Key::F)
}

pub(crate) fn should_bubble_escape_close_search(key: gdk::Key, search_mode: bool) -> bool {
    key == gdk::Key::Escape && search_mode
}

fn nav_stack_contains_tag(nav_view: &adw::NavigationView, tag: &str) -> bool {
    let stack = nav_view.navigation_stack();
    for i in 0..stack.n_items() {
        if let Some(obj) = stack.item(i)
            && let Ok(page) = obj.downcast::<adw::NavigationPage>()
            && page.tag().as_deref() == Some(tag)
        {
            return true;
        }
    }
    false
}

fn push_subpage_by_tag_safe(nav_view: &adw::NavigationView, tag: &str) {
    if nav_view
        .visible_page()
        .and_then(|p| p.tag())
        .as_deref()
        == Some(tag)
    {
        return;
    }
    if nav_stack_contains_tag(nav_view, tag) {
        nav_view.pop_to_tag(tag);
        return;
    }
    nav_view.push_by_tag(tag);
}

pub(crate) fn clipboard_sync_cmd_on_config_change(
    prev: &ClipboardConfig,
    next: &ClipboardConfig,
) -> Option<ClipboardBridgeCmd> {
    if prev.enabled == next.enabled {
        return None;
    }
    Some(ClipboardBridgeCmd::SyncConfig {
        enabled: next.enabled,
    })
}

impl AppUi {
    fn navigate_to(&self, page_id: &str, subpage_tag: Option<&str>) {
        let tags = navigation_target_tags(page_id, subpage_tag);
        let canonical = tags[0];
        let (row_idx, _) = page_index_and_title(canonical);

        self.syncing_nav.set(true);
        if let Some(row) = self.sidebar_list.row_at_index(row_idx) {
            self.sidebar_list.select_row(Some(&row));
        }
        self.syncing_nav.set(false);

        let visible_tag = self.nav_view.visible_page().and_then(|p| p.tag());
        if visible_tag.as_deref() != tags.last().copied() {
            self.nav_view.replace_with_tags(&tags);
        }
        self.split_view.set_show_content(true);
    }

    fn select_page(&self, name: &str) {
        self.navigate_to(name, None);
    }

    fn present(&self, open_doctor_if_unhealthy: bool, doctor_healthy: bool) {
        if open_doctor_if_unhealthy && !doctor_healthy {
            self.select_page("system");
        }
        self.window.present();
    }

    fn toggle_visible(&self, doctor_healthy: bool) {
        if self.window.is_visible() {
            self.search_bar.set_search_mode(false);
            self.window.set_visible(false);
        } else {
            self.present(true, doctor_healthy);
        }
    }
}

/// Runs the single-instance GTK4/Libadwaita application.
///
/// `init_primary` is invoked **exclusively** on the primary instance (never on remote
/// secondary launches), guaranteeing secondary `koe` / `koe --background` commands never
/// spawn duplicate Tokio runtimes, evdev listeners, or concurrent config migrations.
pub fn run_gtk_app<F>(init_primary: F, start_background: bool) -> i32
where
    F: FnOnce() -> Result<AppLaunchHooks, String> + 'static,
{
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let init_cell: Rc<RefCell<Option<F>>> = Rc::new(RefCell::new(Some(init_primary)));
    let ui_cell: Rc<RefCell<Option<Rc<AppUi>>>> = Rc::new(RefCell::new(None));
    let doctor_healthy_cell: Rc<Cell<bool>> = Rc::new(Cell::new(true));

    // Handle D-Bus / desktop notification activation cleanly without GLib warnings.
    {
        let ui_cell = ui_cell.clone();
        let doctor_healthy_cell = doctor_healthy_cell.clone();
        app.connect_activate(move |_| {
            if let Some(ui) = ui_cell.borrow().as_ref() {
                ui.present(true, doctor_healthy_cell.get());
            }
        });
    }

    {
        let init_cell = init_cell.clone();
        let ui_cell = ui_cell.clone();
        let doctor_healthy_cell = doctor_healthy_cell.clone();

        app.connect_command_line(move |app, cmd| {
            let is_bg = cmd
                .arguments()
                .iter()
                .any(|arg| arg.to_string_lossy() == "--background");

            if cmd.is_remote() {
                if !is_bg
                    && let Some(ui) = ui_cell.borrow().as_ref()
                {
                    ui.present(true, doctor_healthy_cell.get());
                }
                return 0;
            }

            if ui_cell.borrow().is_none() {
                let Some(init_fn) = init_cell.borrow_mut().take() else {
                    return 0;
                };
                let hooks = match init_fn() {
                    Ok(h) => h,
                    Err(err) => {
                        eprintln!("{err}");
                        return 1;
                    }
                };
                let initial_doctor = hooks.doctor_rx.borrow().clone();
                let initial_healthy = initial_doctor.healthy();
                doctor_healthy_cell.set(initial_healthy);

                let ui = build_primary_ui(
                    app,
                    hooks,
                    initial_doctor,
                    doctor_healthy_cell.clone(),
                    is_bg,
                );
                *ui_cell.borrow_mut() = Some(ui);
            } else if !is_bg
                && let Some(ui) = ui_cell.borrow().as_ref()
            {
                ui.present(true, doctor_healthy_cell.get());
            }

            0
        });
    }

    let args: Vec<&str> = if start_background {
        vec!["koe", "--background"]
    } else {
        vec!["koe"]
    };
    app.run_with_args(&args).into()
}

fn build_primary_ui(
    app: &adw::Application,
    hooks: AppLaunchHooks,
    initial_doctor: DoctorReport,
    doctor_healthy_cell: Rc<Cell<bool>>,
    start_background: bool,
) -> Rc<AppUi> {
    koe_copylite_ui::ensure_css_loaded();

    let hold_guard = Rc::new(RefCell::new(Some(app.hold())));
    let config_save_lock = Arc::new(tokio::sync::Mutex::new(()));

    // Spawn ShellSnapshot publisher + zbus D-Bus bridge + ksni auto-fallback tray on Tokio.
    let initial_cfg = hooks.state.current_config();
    let initial_status = hooks.state.current_status();
    let initial_partial = hooks.state.current_partial_text();
    let initial_snapshot = ShellSnapshot::from_live(
        initial_doctor.healthy(),
        &initial_status,
        &initial_partial,
        &initial_cfg,
        &hooks.state,
    );

    let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);
    let (ext_attached_tx, ext_attached_rx) = watch::channel(false);
    let (shell_cmd_tx, shell_cmd_rx) = mpsc::unbounded_channel::<ShellCommand>();
    let (clip_cmd_tx, clip_cmd_rx) = mpsc::unbounded_channel::<ClipboardBridgeCmd>();
    let (clip_event_tx, clip_event_rx) = mpsc::unbounded_channel::<ClipboardBridgeEvent>();
    let (portal_cmd_tx, portal_cmd_rx) = mpsc::unbounded_channel::<PortalShortcutCmd>();
    let (portal_event_tx, portal_event_rx) = mpsc::unbounded_channel::<PortalShortcutEvent>();

    spawn_snapshot_aggregator(
        hooks.state.clone(),
        hooks.doctor_rx.clone(),
        snapshot_tx,
        hooks.shutdown.clone(),
        &hooks.tokio_handle,
    );
    let _dbus_handle = {
        let _guard = hooks.tokio_handle.enter();
        spawn_shell_dbus_service(
            snapshot_rx.clone(),
            shell_cmd_tx.clone(),
            ext_attached_tx,
            hooks.shutdown.clone(),
        )
    };
    let _tray_handle = {
        let _guard = hooks.tokio_handle.enter();
        spawn_fallback_tray_task(
            snapshot_rx,
            ext_attached_rx,
            shell_cmd_tx,
            hooks.shutdown.clone(),
        )
    };
    let _clipboard_bridge_handle = {
        let _guard = hooks.tokio_handle.enter();
        spawn_clipboard_bridge_task(
            Arc::clone(&hooks.clipboard_store),
            (*hooks.clipboard_suppressor).clone(),
            initial_cfg.clipboard.enabled,
            clip_cmd_rx,
            clip_event_tx,
            hooks.shutdown.clone(),
        )
    };
    let _portal_shortcuts_handle = {
        let _guard = hooks.tokio_handle.enter();
        spawn_portal_shortcuts_task(
            APP_ID.to_string(),
            initial_cfg.clipboard.enabled,
            portal_cmd_rx,
            portal_event_tx,
        )
    };

    // Bridge all Tokio streams into an async_channel consumed on GLib MainContext.
    let (ui_tx, ui_rx) = async_channel::unbounded::<UiEvent>();
    spawn_tokio_to_gtk_bridge(
        hooks.state.clone(),
        hooks.doctor_rx.clone(),
        hooks.history_changed_rx.clone(),
        shell_cmd_rx,
        clip_event_rx,
        portal_event_rx,
        ui_tx,
        hooks.shutdown.clone(),
        &hooks.tokio_handle,
    );

    // Build GTK4 + Libadwaita GNOME 51 Settings shell (NavigationSplitView + NavigationView).
    let toast_overlay = adw::ToastOverlay::new();
    let split_view = adw::NavigationSplitView::new();
    toast_overlay.set_child(Some(&split_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Koe")
        .default_width(960)
        .default_height(680)
        .content(&toast_overlay)
        .build();

    crate::appearance::style(&window);

    // Close button hides to background instead of quitting the voice engine.
    window.connect_close_request(|win| {
        win.set_visible(false);
        glib::Propagation::Stop
    });

    // Weak slots break any potential Rc cycles between popup, clipboard page, and refresh callbacks.
    let popup_weak_slot: Rc<RefCell<Option<Weak<ClipboardPopupWindow>>>> =
        Rc::new(RefCell::new(None));
    let clipboard_page_weak_slot: Rc<RefCell<Option<Weak<ClipboardPage>>>> =
        Rc::new(RefCell::new(None));
    let popup_toggle_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));

    let refresh_clipboard_views: Rc<dyn Fn()> = {
        let state = Arc::clone(&hooks.state);
        let store = Arc::clone(&hooks.clipboard_store);
        let handle = hooks.tokio_handle.clone();
        let page_slot = Rc::clone(&clipboard_page_weak_slot);
        let popup_slot = Rc::clone(&popup_weak_slot);
        let clip_tx = clip_cmd_tx.clone();
        Rc::new(move || {
            let store = Arc::clone(&store);
            let (tx, rx) = async_channel::bounded(1);
            handle.spawn_blocking(move || {
                let res = store.list_grouped().map_err(|err| err.to_string());
                let _ = tx.send_blocking(res);
            });
            let auto_paste = state.current_config().clipboard.auto_paste;
            let page_slot = Rc::clone(&page_slot);
            let popup_slot = Rc::clone(&popup_slot);
            let clip_tx = clip_tx.clone();
            glib::MainContext::default().spawn_local(async move {
                match rx.recv().await {
                    Ok(Ok(grouped)) => {
                        if let Some(page) = page_slot.borrow().as_ref().and_then(Weak::upgrade) {
                            page.set_items(&grouped);
                        }
                        if let Some(popup) = popup_slot.borrow().as_ref().and_then(Weak::upgrade)
                            && popup.is_visible()
                        {
                            popup.set_items(&grouped);
                        }
                        if let Some(items_json) =
                            serialize_native_popup_payload(&grouped, auto_paste)
                        {
                            let _ = clip_tx
                                .send(ClipboardBridgeCmd::UpdateNativePopup { items_json });
                        }
                    }
                    Ok(Err(err)) => {
                        warn!(%err, "failed to load clipboard items for refresh");
                    }
                    Err(_) => {}
                }
            });
        })
    };

    let popup = {
        let state_activate = Arc::clone(&hooks.state);
        let cmd_activate = clip_cmd_tx.clone();
        let popup_slot_activate = Rc::clone(&popup_weak_slot);
        let gen_activate = Rc::clone(&popup_toggle_gen);
        let on_activate: Rc<dyn Fn(i64)> = Rc::new(move |id| {
            gen_activate.set(gen_activate.get().wrapping_add(1));
            if let Some(popup) = popup_slot_activate
                .borrow()
                .as_ref()
                .and_then(Weak::upgrade)
            {
                popup.hide_popup();
            }
            let auto_paste = state_activate.current_config().clipboard.auto_paste;
            let _ = cmd_activate.send(ClipboardBridgeCmd::ActivateItem { id, auto_paste });
        });

        let store_pin = Arc::clone(&hooks.clipboard_store);
        let handle_pin = hooks.tokio_handle.clone();
        let toasts_pin = toast_overlay.clone();
        let refresh_pin = Rc::clone(&refresh_clipboard_views);
        let on_toggle_pin: Rc<dyn Fn(i64)> = Rc::new(move |id| {
            spawn_clipboard_item_op(
                ClipboardItemOp::TogglePin(id),
                &store_pin,
                &handle_pin,
                &toasts_pin,
                &refresh_pin,
            );
        });

        let store_del = Arc::clone(&hooks.clipboard_store);
        let handle_del = hooks.tokio_handle.clone();
        let toasts_del = toast_overlay.clone();
        let refresh_del = Rc::clone(&refresh_clipboard_views);
        let on_delete: Rc<dyn Fn(i64)> = Rc::new(move |id| {
            spawn_clipboard_item_op(
                ClipboardItemOp::Delete(id),
                &store_del,
                &handle_del,
                &toasts_del,
                &refresh_del,
            );
        });

        let store_clear = Arc::clone(&hooks.clipboard_store);
        let handle_clear = hooks.tokio_handle.clone();
        let toasts_clear = toast_overlay.clone();
        let refresh_clear = Rc::clone(&refresh_clipboard_views);
        let on_clear_unpinned: Rc<dyn Fn()> = Rc::new(move || {
            spawn_clipboard_item_op(
                ClipboardItemOp::ClearUnpinned,
                &store_clear,
                &handle_clear,
                &toasts_clear,
                &refresh_clear,
            );
        });

        let gen_dismiss = Rc::clone(&popup_toggle_gen);
        let on_dismiss: Rc<dyn Fn()> = Rc::new(move || {
            gen_dismiss.set(gen_dismiss.get().wrapping_add(1));
        });

        ClipboardPopupWindow::new(
            app,
            KOE_CLIPBOARD_POPUP_TITLE,
            PopupCallbacks {
                on_activate,
                on_toggle_pin,
                on_delete,
                on_clear_unpinned,
                on_dismiss,
            },
        )
    };
    *popup_weak_slot.borrow_mut() = Some(Rc::downgrade(&popup));

    // Primary menu with explicit "退出 Koe" action.
    let quit_action = gio::SimpleAction::new("quit-koe", None);
    {
        let app_ref = app.clone();
        let backend_tx = hooks.backend_cmd_tx.clone();
        let clip_tx = clip_cmd_tx.clone();
        let portal_tx = portal_cmd_tx.clone();
        let shutdown = hooks.shutdown.clone();
        let hold_ref = hold_guard.clone();
        let popup_ref = Rc::clone(&popup);
        quit_action.connect_activate(move |_, _| {
            trigger_clean_quit(
                &app_ref,
                &popup_ref,
                &clip_tx,
                &backend_tx,
                &portal_tx,
                &shutdown,
                &hold_ref,
            );
        });
    }
    app.add_action(&quit_action);

    let app_menu = gio::Menu::new();
    app_menu.append(Some("关于 Koe"), Some("app.show-about"));
    app_menu.append(Some("退出 Koe"), Some("app.quit-koe"));
    let menu_btn = gtk4::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&app_menu)
        .tooltip_text("主菜单")
        .build();

    let search_toggle_btn = gtk4::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text("搜索设置 (Ctrl+F)")
        .build();

    let sidebar_header = adw::HeaderBar::new();
    let brand = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    brand.append(&crate::appearance::mascot(32));
    let wordmark = gtk4::Label::new(Some("Koe"));
    wordmark.add_css_class("koe-wordmark");
    brand.append(&wordmark);
    sidebar_header.set_title_widget(Some(&brand));
    sidebar_header.pack_start(&search_toggle_btn);
    sidebar_header.pack_end(&menu_btn);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("搜索设置…")
        .hexpand(true)
        .build();
    let search_bar = gtk4::SearchBar::builder()
        .child(&search_entry)
        .show_close_button(false)
        .build();
    search_bar.connect_entry(&search_entry);
    search_toggle_btn
        .bind_property("active", &search_bar, "search-mode-enabled")
        .bidirectional()
        .sync_create()
        .build();

    // Grouped navigation sidebar matching GNOME 51 Settings.
    let sidebar_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .activate_on_single_click(true)
        .css_classes(["navigation-sidebar", "koe-nav"])
        .build();

    sidebar_list.set_header_func(|row, before| {
        if before.is_some() && sidebar_group_boundary_before(row.index()) {
            let sep = gtk4::Separator::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .margin_top(6)
                .margin_bottom(6)
                .margin_start(12)
                .margin_end(12)
                .build();
            row.set_header(Some(&sep));
        } else {
            row.set_header(None::<&gtk4::Widget>);
        }
    });

    let nav_items = [
        ("voice", "audio-input-microphone-symbolic", "语音输入"),
        ("clipboard", "edit-paste-symbolic", "历史剪贴板"),
        ("history", "document-open-recent-symbolic", "转写历史"),
        ("audio", "audio-card-symbolic", "音频采集"),
        ("accuracy", "accessories-dictionary-symbolic", "识别与词库"),
        ("doubao", "network-server-symbolic", "语音引擎"),
        ("system", "emblem-system-symbolic", "常规与诊断"),
        ("about", "help-about-symbolic", "关于"),
    ];
    let about_update_dot = gtk4::Box::builder()
        .valign(gtk4::Align::Center)
        .css_classes(["koe-update-dot"])
        .visible(false)
        .build();
    for (id, icon_name, label) in nav_items {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(6)
            .margin_end(6)
            .build();
        let icon = gtk4::Image::from_icon_name(icon_name);
        let lbl = gtk4::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .build();
        row_box.append(&icon);
        row_box.append(&lbl);
        if id == "about" {
            row_box.append(&about_update_dot);
        }
        let row = gtk4::ListBoxRow::builder().child(&row_box).build();
        sidebar_list.append(&row);
    }

    // Live search results view inside sidebar stack.
    let results_container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .vexpand(true)
        .build();
    let results_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .activate_on_single_click(true)
        .css_classes(["navigation-sidebar", "koe-nav"])
        .build();
    let results_empty_label = gtk4::Label::builder()
        .label("未找到匹配的设置项")
        .margin_top(28)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .visible(false)
        .build();
    results_container.append(&results_list);
    results_container.append(&results_empty_label);

    let sidebar_stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();
    sidebar_stack.add_named(&sidebar_list, Some("nav"));
    sidebar_stack.add_named(&results_container, Some("results"));
    sidebar_stack.set_visible_child_name("nav");

    let sidebar_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&sidebar_stack)
        .build();

    let sidebar_footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(0)
        .build();
    sidebar_footer.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let quit_btn_content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk4::Align::Start)
        .margin_start(6)
        .margin_end(6)
        .margin_top(4)
        .margin_bottom(4)
        .build();
    quit_btn_content.append(&gtk4::Image::from_icon_name("application-exit-symbolic"));
    quit_btn_content.append(&gtk4::Label::new(Some("退出 Koe")));

    let sidebar_quit_btn = gtk4::Button::builder()
        .child(&quit_btn_content)
        .hexpand(true)
        .css_classes(["flat", "koe-sidebar-quit-btn"])
        .margin_top(6)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .tooltip_text("完全退出 Koe（停止后台语音与剪贴板服务）")
        .build();
    {
        let app_ref = app.clone();
        let backend_tx = hooks.backend_cmd_tx.clone();
        let clip_tx = clip_cmd_tx.clone();
        let portal_tx = portal_cmd_tx.clone();
        let shutdown = hooks.shutdown.clone();
        let hold_ref = hold_guard.clone();
        let popup_ref = Rc::clone(&popup);
        sidebar_quit_btn.connect_clicked(move |_| {
            trigger_clean_quit(
                &app_ref,
                &popup_ref,
                &clip_tx,
                &backend_tx,
                &portal_tx,
                &shutdown,
                &hold_ref,
            );
        });
    }
    sidebar_footer.append(&sidebar_quit_btn);

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.add_top_bar(&search_bar);
    sidebar_toolbar.set_content(Some(&sidebar_scroll));
    sidebar_toolbar.add_bottom_bar(&sidebar_footer);

    let sidebar_page = adw::NavigationPage::builder()
        .title("Koe")
        .child(&sidebar_toolbar)
        .build();

    // Right pane: Libadwaita NavigationView wrapped inside an outer NavigationPage for SplitView.
    let nav_view = adw::NavigationView::new();
    let content_shell_page = adw::NavigationPage::builder()
        .title("Koe")
        .child(&nav_view)
        .build();

    split_view.set_sidebar(Some(&sidebar_page));
    split_view.set_content(Some(&content_shell_page));

    // Weak slot for doctor banner callback (zero Rc cycles).
    let ui_weak_slot: Rc<RefCell<Option<Weak<AppUi>>>> = Rc::new(RefCell::new(None));

    // Share the navigation stack between search and voice-page shortcuts.
    let open_diag_cb: Rc<dyn Fn()> = {
        let ui_slot = Rc::clone(&ui_weak_slot);
        Rc::new(move || {
            if let Some(ui) = ui_slot.borrow().as_ref().and_then(Weak::upgrade) {
                ui.select_page("system");
            }
        })
    };

    let open_asr_cb: Rc<dyn Fn()> = {
        let ui_slot = Rc::clone(&ui_weak_slot);
        Rc::new(move || {
            if let Some(ui) = ui_slot.borrow().as_ref().and_then(Weak::upgrade) {
                ui.select_page("doubao");
            }
        })
    };

    let commands_cb: Rc<dyn Fn()> = {
        let ui_slot = Rc::clone(&ui_weak_slot);
        Rc::new(move || {
            if let Some(ui) = ui_slot.borrow().as_ref().and_then(Weak::upgrade) {
                ui.navigate_to("accuracy", Some("accuracy-commands"));
            }
        })
    };
    let backpack = crate::page_backpack::BackpackPage::new(
        hooks.state.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    );
    let tools = gtk4::Box::builder().homogeneous(true).spacing(10).build();
    let bag = crate::desk_widgets::action("folder-symbolic", "猫猫背包");
    bag.set_tooltip_text(Some("把截图、文件和语音说明整理成 ZIP"));
    let nav = nav_view.clone();
    bag.connect_clicked(move |_| push_subpage_by_tag_safe(&nav, "voice-backpack"));
    tools.append(&bag);
    let report_button = crate::desk_widgets::action("view-list-symbolic", "语音填表");
    report_button.set_tooltip_text(Some("分三步填写问题报告，不会自动提交"));
    let nav = nav_view.clone();
    report_button.connect_clicked(move |_| push_subpage_by_tag_safe(&nav, "voice-report"));
    tools.append(&report_button);
    let back = ui_weak_slot.clone();
    let collect = ui_weak_slot.clone();
    let report = crate::page_report::ReportPage::new(
        hooks.state.clone(),
        toast_overlay.clone(),
        initial_doctor.healthy(),
        Rc::new(move || {
            if let Some(ui) = back.borrow().as_ref().and_then(Weak::upgrade) {
                ui.select_page("voice");
            }
        }),
        Rc::new(move |markdown| {
            if let Some(ui) = collect.borrow().as_ref().and_then(Weak::upgrade) {
                ui.navigate_to("voice", Some("voice-backpack"));
                ui.backpack
                    .collect(ata_core::backpack::Source::Report(markdown));
            }
        }),
    );
    let form = Rc::downgrade(&report);
    window.connect_is_active_notify(move |win| {
        if let Some(page) = form.upgrade() {
            page.focus_changed(win.is_active());
        }
    });
    let voice_page = VoicePage::new(
        hooks.state.clone(),
        &initial_doctor,
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        hooks.backend_cmd_tx.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        open_diag_cb,
        open_asr_cb,
        commands_cb,
        &tools,
    );

    let audio_page = AudioPage::new(
        hooks.state.clone(),
        hooks.recorder_factory.clone(),
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        hooks.backend_cmd_tx.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    );

    let on_open_commands: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "accuracy-commands"))
    };
    let on_open_projects: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "accuracy-projects"))
    };
    let on_open_context: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "accuracy-context"))
    };
    let on_open_hotwords: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "accuracy-hotwords"))
    };
    let on_open_replacements: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "accuracy-replacements"))
    };
    let accuracy_page = AccuracyPage::new(
        hooks.state.clone(),
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        on_open_commands,
        on_open_projects,
        on_open_context,
        on_open_hotwords,
        on_open_replacements,
    );

    let asr_page = AsrPage::new(
        hooks.state.clone(),
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    );

    let history_page = HistoryPage::new(
        hooks.history.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    );

    let toggle_clipboard_popup: Rc<dyn Fn(bool)> = {
        let state = Arc::clone(&hooks.state);
        let store = Arc::clone(&hooks.clipboard_store);
        let handle = hooks.tokio_handle.clone();
        let clip_tx = clip_cmd_tx.clone();
        let popup_slot = Rc::clone(&popup_weak_slot);
        let gen_ref = Rc::clone(&popup_toggle_gen);
        let toasts = toast_overlay.clone();
        Rc::new(move |dismiss_on_hide: bool| {
            if let Some(popup) = popup_slot.borrow().as_ref().and_then(Weak::upgrade)
                && popup.is_visible()
            {
                gen_ref.set(gen_ref.get().wrapping_add(1));
                popup.hide_popup();
                if dismiss_on_hide {
                    let _ = clip_tx.send(ClipboardBridgeCmd::DismissToPrevious);
                }
                return;
            }

            let auto_paste = state.current_config().clipboard.auto_paste;
            let my_gen = gen_ref.get().wrapping_add(1);
            gen_ref.set(my_gen);
            let store = Arc::clone(&store);
            let (tx, rx) = async_channel::bounded(1);
            handle.spawn_blocking(move || {
                let res = store.list_grouped().map_err(|err| err.to_string());
                let _ = tx.send_blocking(res);
            });

            let clip_tx = clip_tx.clone();
            let handle = handle.clone();
            let popup_slot = Rc::clone(&popup_slot);
            let gen_ref = Rc::clone(&gen_ref);
            let toasts = toasts.clone();
            glib::MainContext::default().spawn_local(async move {
                let grouped = match rx.recv().await {
                    Ok(Ok(grouped)) => grouped,
                    Ok(Err(err)) => {
                        if gen_ref.get() == my_gen {
                            warn!(%err, "failed to load clipboard items for popup");
                            toasts.add_toast(adw::Toast::new(&format!(
                                "读取剪贴板历史失败：{err}"
                            )));
                        }
                        return;
                    }
                    Err(_) => return,
                };
                if gen_ref.get() != my_gen {
                    return;
                }

                let items_json = serialize_native_popup_payload(&grouped, auto_paste)
                    .unwrap_or_else(|| "{\"pinned\":[],\"recent\":[]}".to_string());
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                let sent = clip_tx
                    .send(ClipboardBridgeCmd::ToggleNativePopup {
                        items_json,
                        reply: reply_tx,
                    })
                    .is_ok();
                let outcome = if sent {
                    let (done_tx, done_rx) = async_channel::bounded(1);
                    handle.spawn(async move {
                        let res = match tokio::time::timeout(
                            std::time::Duration::from_millis(1600),
                            reply_rx,
                        )
                        .await
                        {
                            Ok(Ok(Ok(true))) => NativeToggleOutcome::Handled,
                            Ok(Ok(Ok(false))) => NativeToggleOutcome::Fallback {
                                try_position: false,
                            },
                            Ok(Ok(Err(err))) => {
                                debug!(%err, "ToggleNativePopup failed; falling back to GTK4 popup");
                                NativeToggleOutcome::Fallback { try_position: true }
                            }
                            Ok(Err(_)) | Err(_) => {
                                debug!("ToggleNativePopup timed out or closed; falling back to GTK4 popup");
                                NativeToggleOutcome::Fallback {
                                    try_position: false,
                                }
                            }
                        };
                        let _ = done_tx.send(res).await;
                    });
                    done_rx.recv().await.unwrap_or(NativeToggleOutcome::Fallback {
                        try_position: false,
                    })
                } else {
                    NativeToggleOutcome::Fallback {
                        try_position: false,
                    }
                };

                if gen_ref.get() != my_gen {
                    return;
                }

                match outcome {
                    NativeToggleOutcome::Handled => {
                        if let Some(popup) = popup_slot.borrow().as_ref().and_then(Weak::upgrade) {
                            popup.hide_popup();
                        }
                    }
                    NativeToggleOutcome::Fallback { try_position } => {
                        if try_position {
                            let (pos_tx, pos_rx) = tokio::sync::oneshot::channel();
                            if clip_tx
                                .send(ClipboardBridgeCmd::PreparePopupToggle { reply: pos_tx })
                                .is_ok()
                            {
                                let (pos_done_tx, pos_done_rx) = async_channel::bounded(1);
                                handle.spawn(async move {
                                    let coords = tokio::time::timeout(
                                        std::time::Duration::from_millis(1600),
                                        pos_rx,
                                    )
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                                    .flatten();
                                    let _ = pos_done_tx.send(coords).await;
                                });
                                let _ = pos_done_rx.recv().await;
                                if gen_ref.get() != my_gen {
                                    return;
                                }
                            }
                        }
                        if let Some(popup) = popup_slot.borrow().as_ref().and_then(Weak::upgrade) {
                            popup.set_items(&grouped);
                            popup.show_popup();
                        }
                    }
                }
            });
        })
    };

    let on_preview_popup: Rc<dyn Fn()> = {
        let toggle = Rc::clone(&toggle_clipboard_popup);
        Rc::new(move || toggle(false))
    };
    let on_open_clipboard_settings: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "clipboard-settings"))
    };

    let clipboard_page = ClipboardPage::new(
        &initial_cfg,
        hooks.state.clone(),
        Arc::clone(&hooks.clipboard_store),
        clip_cmd_tx.clone(),
        portal_cmd_tx.clone(),
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        on_preview_popup,
        on_open_clipboard_settings,
        Rc::clone(&refresh_clipboard_views),
    );
    *clipboard_page_weak_slot.borrow_mut() = Some(Rc::downgrade(&clipboard_page));
    refresh_clipboard_views();

    let on_open_logs: Rc<dyn Fn()> = {
        let nav_ref = nav_view.clone();
        Rc::new(move || push_subpage_by_tag_safe(&nav_ref, "system-logs"))
    };

    let system_page = SystemPage::new(
        hooks.state.clone(),
        &initial_doctor,
        hooks.state.recent_logs(),
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        hooks.backend_cmd_tx.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        on_open_logs,
    );

    let on_update_badge: Rc<dyn Fn(bool)> = {
        let dot = about_update_dot.clone();
        Rc::new(move |available: bool| {
            dot.set_visible(available);
        })
    };
    let about_page = AboutPage::new(
        hooks.state.clone(),
        &initial_doctor,
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        on_update_badge,
    );

    // Register all 8 static root pages and 6 subpages once with Libadwaita NavigationView
    // so replace_with_tags / push_by_tag remain reliable even during active pop transitions.
    for page in [
        &voice_page.nav_page,
        &backpack.sheet.page,
        &report.sheet.page,
        &clipboard_page.nav_page,
        &history_page.nav_page,
        &audio_page.nav_page,
        &accuracy_page.nav_page,
        &asr_page.nav_page,
        &system_page.nav_page,
        &about_page.nav_page,
        &clipboard_page.settings_subpage,
        &accuracy_page.context_subpage,
        &accuracy_page.commands.page,
        &accuracy_page.projects.page,
        &accuracy_page.hotwords_subpage,
        &accuracy_page.replacements_subpage,
        &system_page.logs_subpage,
    ] {
        nav_view.add(page);
    }

    let ui = Rc::new(AppUi {
        backpack,
        report,
        window: window.clone(),
        split_view: split_view.clone(),
        sidebar_list: sidebar_list.clone(),
        search_bar: search_bar.clone(),
        nav_view: nav_view.clone(),
        syncing_nav: Cell::new(false),
        hold_guard: hold_guard.clone(),
    });
    *ui_weak_slot.borrow_mut() = Some(Rc::downgrade(&ui));

    // Route local work on the GTK thread even after closing the main window
    // to the background. Do not give a late result to a different question.
    {
        let weak = Rc::downgrade(&ui);
        let state = hooks.state.clone();
        let mut tasks = state.desk.subscribe();
        glib::spawn_future_local(async move {
            use ata_core::forms::Task;
            loop {
                let req = match tasks.recv().await {
                    Ok(request) => request,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let Some(ui) = weak.upgrade() else {
                    break;
                };
                if !state.desk.current(req.target) {
                    continue;
                }
                match req.task {
                    Task::Pack => {
                        ui.navigate_to("voice", Some("voice-backpack"));
                        ui.window.present();
                        if !req.text.trim().is_empty() {
                            ui.backpack
                                .collect(ata_core::backpack::Source::Voice(req.text));
                        }
                    }
                    Task::StartReport => {
                        ui.navigate_to("voice", Some("voice-report"));
                        ui.window.present();
                    }
                    Task::Answer { literal } => ui.report.answer(req.target, &req.text, literal),
                }
            }
        });
    }

    // Dedicated action so clicking the startup diagnostics notification opens Diagnostics directly.
    let show_diag_action = gio::SimpleAction::new("show-diagnostics", None);
    {
        let ui_weak = Rc::downgrade(&ui);
        show_diag_action.connect_activate(move |_, _| {
            if let Some(ui_ref) = ui_weak.upgrade() {
                ui_ref.select_page("system");
                ui_ref.window.present();
            }
        });
    }
    app.add_action(&show_diag_action);

    // Hamburger menu shortcut to About page.
    let show_about_action = gio::SimpleAction::new("show-about", None);
    {
        let ui_weak = Rc::downgrade(&ui);
        show_about_action.connect_activate(move |_, _| {
            if let Some(ui_ref) = ui_weak.upgrade() {
                ui_ref.select_page("about");
                ui_ref.window.present();
            }
        });
    }
    app.add_action(&show_about_action);

    // Schedule non-blocking silent update check 5 seconds after startup (24h cooldown).
    if initial_cfg.app.auto_check_updates && should_run_silent_check_now() {
        let about_weak = Rc::downgrade(&about_page);
        glib::timeout_add_seconds_local_once(5, move || {
            if let Some(page) = about_weak.upgrade() {
                page.trigger_check(true);
            }
        });
    }

    // Sidebar root selection & re-click pop-to-root.
    {
        let ui_weak = Rc::downgrade(&ui);
        sidebar_list.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            let Some(ui_ref) = ui_weak.upgrade() else {
                return;
            };
            if ui_ref.syncing_nav.get() {
                return;
            }
            let (name, _) = page_name_and_title_for_index(row.index());
            // Leaving search mode re-selects the parent in the sidebar. A
            // selection notification must not pop the editor we just opened.
            // An explicit click on that parent still activates it below.
            let root = ui_ref
                .nav_view
                .navigation_stack()
                .item(0)
                .and_downcast::<adw::NavigationPage>()
                .and_then(|page| page.tag());
            if root.as_deref() != Some(name) {
                ui_ref.navigate_to(name, None);
            }
        });
    }
    {
        let ui_weak = Rc::downgrade(&ui);
        sidebar_list.connect_row_activated(move |_, row| {
            let Some(ui_ref) = ui_weak.upgrade() else {
                return;
            };
            if ui_ref.syncing_nav.get() {
                return;
            }
            let (name, _) = page_name_and_title_for_index(row.index());
            ui_ref.navigate_to(name, None);
        });
    }

    // Live sidebar settings search (GNOME 51 Settings behavior).
    let matched_entries: Rc<RefCell<Vec<&'static SearchEntry>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let entry_ref = search_entry.clone();
        let stack_ref = sidebar_stack.clone();
        let matched_ref = Rc::clone(&matched_entries);
        search_bar.connect_search_mode_enabled_notify(move |bar| {
            if bar.is_search_mode() {
                entry_ref.grab_focus();
            } else {
                entry_ref.set_text("");
                matched_ref.borrow_mut().clear();
                stack_ref.set_visible_child_name("nav");
            }
        });
    }
    {
        let results_list_ref = results_list.clone();
        let empty_lbl_ref = results_empty_label.clone();
        let stack_ref = sidebar_stack.clone();
        let matched_ref = Rc::clone(&matched_entries);
        search_entry.connect_search_changed(move |entry| {
            let query = entry.text();
            if query.trim().is_empty() {
                matched_ref.borrow_mut().clear();
                stack_ref.set_visible_child_name("nav");
                return;
            }

            let matches = filter_search_entries(&query);
            while let Some(child) = results_list_ref.first_child() {
                results_list_ref.remove(&child);
            }

            if matches.is_empty() {
                results_list_ref.set_visible(false);
                empty_lbl_ref.set_visible(true);
            } else {
                for item in &matches {
                    let item_box = gtk4::Box::builder()
                        .orientation(gtk4::Orientation::Vertical)
                        .spacing(2)
                        .margin_top(6)
                        .margin_bottom(6)
                        .margin_start(6)
                        .margin_end(6)
                        .build();
                    let title_lbl = gtk4::Label::builder()
                        .label(item.title)
                        .xalign(0.0)
                        .ellipsize(gtk4::pango::EllipsizeMode::End)
                        .build();
                    let path_lbl = gtk4::Label::builder()
                        .label(item.path_label)
                        .xalign(0.0)
                        .ellipsize(gtk4::pango::EllipsizeMode::End)
                        .css_classes(["dim-label", "caption"])
                        .build();
                    item_box.append(&title_lbl);
                    item_box.append(&path_lbl);
                    let row = gtk4::ListBoxRow::builder().child(&item_box).build();
                    results_list_ref.append(&row);
                }
                results_list_ref.set_visible(true);
                empty_lbl_ref.set_visible(false);
            }

            *matched_ref.borrow_mut() = matches;
            stack_ref.set_visible_child_name("results");
        });
    }
    {
        let matched_ref = Rc::clone(&matched_entries);
        let ui_weak = Rc::downgrade(&ui);
        let bar_ref = search_bar.clone();
        results_list.connect_row_activated(move |_, row| {
            let idx = usize::try_from(row.index()).ok();
            let target = idx.and_then(|i| matched_ref.borrow().get(i).copied());
            if let (Some(entry), Some(ui_ref)) = (target, ui_weak.upgrade()) {
                ui_ref.navigate_to(entry.page_id, entry.subpage_tag);
                bar_ref.set_search_mode(false);
            }
        });
    }
    {
        let ui_weak = Rc::downgrade(&ui);
        let bar_ref = search_bar.clone();
        search_entry.connect_activate(move |entry| {
            let query = entry.text();
            if let (Some(entry_hit), Some(ui_ref)) =
                (resolve_search_activate_target(&query), ui_weak.upgrade())
            {
                ui_ref.navigate_to(entry_hit.page_id, entry_hit.subpage_tag);
                bar_ref.set_search_mode(false);
            }
        });
    }
    {
        let bar_ref = search_bar.clone();
        search_entry.connect_stop_search(move |_| {
            bar_ref.set_search_mode(false);
        });
    }

    // Window-level Ctrl+F (Capture phase) for sidebar settings search.
    let capture_key_ctrl = gtk4::EventControllerKey::new();
    capture_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let bar_ref = search_bar.clone();
        let entry_ref = search_entry.clone();
        capture_key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if should_capture_search_hotkey(key, mods) {
                if !bar_ref.is_search_mode() {
                    bar_ref.set_search_mode(true);
                }
                entry_ref.grab_focus();
                entry_ref.select_region(0, -1);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(capture_key_ctrl);

    // Bubble-phase Esc closes search mode only if no popover/dropdown/entry consumed it first.
    let bubble_key_ctrl = gtk4::EventControllerKey::new();
    bubble_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Bubble);
    {
        let bar_ref = search_bar.clone();
        bubble_key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if should_bubble_escape_close_search(key, bar_ref.is_search_mode()) {
                bar_ref.set_search_mode(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(bubble_key_ctrl);

    // Initial page selection & visibility.
    if !initial_doctor.healthy() && !start_background {
        ui.select_page("system");
    } else {
        ui.select_page("voice");
    }

    if start_background {
        window.set_visible(false);
        if !initial_doctor.healthy() && initial_cfg.app.notify_on_error {
            send_desktop_notification(
                app,
                "koe-doctor-startup",
                "Koe 需要处理环境诊断",
                "点击此通知或顶部状态栏 Koe 图标即可打开环境诊断并修复缺失项。",
                Some("app.show-diagnostics"),
            );
        }
    } else {
        window.present();
    }

    // Main-thread event loop receiving bridged Tokio updates.
    {
        let app_ref = app.clone();
        let ui_ref = ui.clone();
        let state = hooks.state.clone();
        let clipboard_store = Arc::clone(&hooks.clipboard_store);
        let config_path = hooks.config_path.clone();
        let key_path = hooks.key_path.clone();
        let backend_tx = hooks.backend_cmd_tx.clone();
        let shutdown = hooks.shutdown.clone();
        let tokio_handle = hooks.tokio_handle.clone();
        let toasts = toast_overlay.clone();
        let healthy_cell = doctor_healthy_cell;
        let popup_ref = Rc::clone(&popup);
        let clip_cmd_tx_loop = clip_cmd_tx.clone();
        let portal_cmd_tx_loop = portal_cmd_tx.clone();
        let refresh_views = Rc::clone(&refresh_clipboard_views);
        let toggle_popup = Rc::clone(&toggle_clipboard_popup);
        let mut last_clipboard_cfg = initial_cfg.clipboard.clone();

        glib::MainContext::default().spawn_local(async move {
            let mut last_notified_error: Option<(u64, String)> = None;

            while let Ok(evt) = ui_rx.recv().await {
                match evt {
                    UiEvent::Status(status) => {
                        voice_page.update_status(&status);
                        ui_ref.report.status(&status);
                        if status.state == VoiceState::Error {
                            let key = (status.session_id, status.detail.clone());
                            if last_notified_error.as_ref() != Some(&key)
                                && state.current_config().app.notify_on_error
                            {
                                last_notified_error = Some(key);
                                send_desktop_notification(
                                    &app_ref,
                                    "koe-voice-error",
                                    "Koe 语音识别出错",
                                    &status.detail,
                                    None,
                                );
                            }
                        } else if status.state == VoiceState::Idle {
                            last_notified_error = None;
                        }
                    }
                    UiEvent::PartialText(text) => {
                        if state.desk.private_preview() {
                            ui_ref.report.partial(&text);
                            voice_page.update_partial_text("");
                        } else {
                            voice_page.update_partial_text(&text);
                        }
                    }
                    UiEvent::Stats(stats) => {
                        voice_page.update_stats(stats);
                    }
                    UiEvent::Config(cfg) => {
                        voice_page.apply_config_to_widgets(&cfg);
                        ui_ref.report.doctor(healthy_cell.get());
                        audio_page.apply_config_to_widgets(&cfg);
                        accuracy_page.apply_config_to_widgets(&cfg);
                        asr_page.apply_config_to_widgets(&cfg);
                        system_page.apply_config_to_widgets(&cfg);
                        about_page.apply_config_to_widgets(&cfg);
                        clipboard_page.apply_config_to_widgets(&cfg);
                        if let Some(cmd) =
                            clipboard_sync_cmd_on_config_change(&last_clipboard_cfg, &cfg.clipboard)
                        {
                            let _ = clip_cmd_tx_loop.send(cmd);
                            let _ = portal_cmd_tx_loop.send(PortalShortcutCmd::SetEnabled {
                                enabled: cfg.clipboard.enabled,
                                prompt_bind_if_unregistered: false,
                            });
                        }
                        last_clipboard_cfg = cfg.clipboard.clone();
                    }
                    UiEvent::Doctor(report) => {
                        healthy_cell.set(report.healthy());
                        ui_ref.report.doctor(report.healthy());
                        voice_page.update_doctor(&report);
                        system_page.update_report(&report);
                        about_page.update_doctor(&report);
                    }
                    UiEvent::LogLine(line) => {
                        system_page.append_log(line);
                    }
                    UiEvent::HistoryChanged => {
                        history_page.refresh();
                    }
                    UiEvent::Clipboard(clip_evt) => match clip_evt {
                        ClipboardBridgeEvent::ItemsUpdated => {
                            refresh_views();
                        }
                        ClipboardBridgeEvent::NativePopupAction { action, item_id } => {
                            match action.as_str() {
                                "activate" => {
                                    let auto_paste = state.current_config().clipboard.auto_paste;
                                    let _ = clip_cmd_tx_loop.send(ClipboardBridgeCmd::ActivateItem {
                                        id: item_id,
                                        auto_paste,
                                    });
                                }
                                "toggle_pin" => {
                                    spawn_clipboard_item_op(
                                        ClipboardItemOp::TogglePin(item_id),
                                        &clipboard_store,
                                        &tokio_handle,
                                        &toasts,
                                        &refresh_views,
                                    );
                                }
                                "delete" => {
                                    spawn_clipboard_item_op(
                                        ClipboardItemOp::Delete(item_id),
                                        &clipboard_store,
                                        &tokio_handle,
                                        &toasts,
                                        &refresh_views,
                                    );
                                }
                                "clear_unpinned" => {
                                    spawn_clipboard_item_op(
                                        ClipboardItemOp::ClearUnpinned,
                                        &clipboard_store,
                                        &tokio_handle,
                                        &toasts,
                                        &refresh_views,
                                    );
                                }
                                "dismissed" => {}
                                other => {
                                    debug!(
                                        action = other,
                                        item_id,
                                        "ignoring unknown NativePopupAction"
                                    );
                                }
                            }
                        }
                    },
                    UiEvent::PortalShortcut(portal_evt) => match portal_evt {
                        PortalShortcutEvent::Activated => {
                            if !state.current_config().clipboard.enabled {
                                continue;
                            }
                            toggle_popup(true);
                        }
                        PortalShortcutEvent::StateChanged(portal_state) => {
                            clipboard_page.update_portal_state(&portal_state);
                        }
                        PortalShortcutEvent::ConfigureFailed(err) => {
                            toasts.add_toast(adw::Toast::new(&format!(
                                "配置 GNOME 全局快捷键失败：{err}"
                            )));
                        }
                    },
                    UiEvent::Shell(cmd) => match cmd {
                        ShellCommand::ToggleWindow => ui_ref.toggle_visible(healthy_cell.get()),
                        ShellCommand::ShowDiagnostics => {
                            ui_ref.select_page("system");
                            ui_ref.window.present();
                        }
                        ShellCommand::OpenClipboardPage => {
                            ui_ref.select_page("clipboard");
                            ui_ref.window.present();
                        }
                        ShellCommand::SetVoiceEnabled(val) => {
                            mutate_and_persist_config(
                                &state,
                                &config_path,
                                &key_path,
                                &config_save_lock,
                                &tokio_handle,
                                &toasts,
                                move |cfg| {
                                    let mut next = cfg.clone();
                                    next.voice.enabled = val;
                                    Ok(next)
                                },
                                None,
                            );
                        }
                        ShellCommand::SetAutoSubmit(val) => {
                            mutate_and_persist_config(
                                &state,
                                &config_path,
                                &key_path,
                                &config_save_lock,
                                &tokio_handle,
                                &toasts,
                                move |cfg| {
                                    let mut next = cfg.clone();
                                    next.voice.auto_submit = val;
                                    Ok(next)
                                },
                                None,
                            );
                        }
                        ShellCommand::SetAutostart(val) => {
                            mutate_and_persist_config(
                                &state,
                                &config_path,
                                &key_path,
                                &config_save_lock,
                                &tokio_handle,
                                &toasts,
                                move |cfg| {
                                    let mut next = cfg.clone();
                                    next.app.autostart = val;
                                    Ok(next)
                                },
                                Some(val),
                            );
                        }
                        ShellCommand::Quit => {
                            trigger_clean_quit(
                                &app_ref,
                                &popup_ref,
                                &clip_cmd_tx_loop,
                                &backend_tx,
                                &portal_cmd_tx_loop,
                                &shutdown,
                                &ui_ref.hold_guard,
                            );
                            break;
                        }
                    },
                    UiEvent::Shutdown => {
                        let _ = clip_cmd_tx_loop.send(ClipboardBridgeCmd::HideNativePopup);
                        let _ = portal_cmd_tx_loop.send(PortalShortcutCmd::Shutdown);
                        popup_ref.hide_popup();
                        let _ = ui_ref.hold_guard.borrow_mut().take();
                        app_ref.quit();
                        break;
                    }
                }
            }
        });
    }

    ui
}

/// Serializes read-modify-save-publish across rapid GUI, D-Bus, and tray toggles so
/// concurrent mutations never clobber one another or publish out of order.
pub(crate) async fn persist_config_mutation_serialized<F>(
    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    save_lock: Arc<tokio::sync::Mutex<()>>,
    mutate: F,
    sync_autostart_flag: Option<bool>,
) -> Result<Option<String>, String>
where
    F: FnOnce(&Config) -> Result<Config, String> + Send + 'static,
{
    let _guard = save_lock.lock().await;
    let current = state.current_config();
    let next = mutate(&current)?;

    let disk_cfg = next.clone();
    tokio::task::spawn_blocking(move || {
        save_config(&disk_cfg, Some(&config_path), key_path.as_deref())
            .map_err(|e| format!("保存配置失败：{e}"))
    })
    .await
    .map_err(|e| format!("保存配置任务异常：{e}"))??;

    // Publish immediately once config.toml has been atomically persisted (even if autostart
    // file sync subsequently emits a warning).
    state.publish_config(next);

    if let Some(enabled) = sync_autostart_flag {
        let autostart_res = tokio::task::spawn_blocking(move || sync_autostart(enabled))
            .await
            .map_err(|e| format!("同步开机自启任务异常：{e}"))?;
        if let Err(err) = autostart_res {
            return Ok(Some(format!("配置已保存，但同步开机自启失败：{err}")));
        }
    }

    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn mutate_and_persist_config<F>(
    state: &Arc<AppState>,
    config_path: &Path,
    key_path: &Option<PathBuf>,
    save_lock: &Arc<tokio::sync::Mutex<()>>,
    tokio_handle: &tokio::runtime::Handle,
    toasts: &adw::ToastOverlay,
    mutate: F,
    sync_autostart_flag: Option<bool>,
) where
    F: FnOnce(&Config) -> Result<Config, String> + Send + 'static,
{
    let state = Arc::clone(state);
    let cfg_path = config_path.to_path_buf();
    let kp = key_path.clone();
    let lock = Arc::clone(save_lock);
    let (tx, rx) = async_channel::bounded(1);

    tokio_handle.spawn(async move {
        let res = persist_config_mutation_serialized(
            state,
            cfg_path,
            kp,
            lock,
            mutate,
            sync_autostart_flag,
        )
        .await;
        let _ = tx.send(res).await;
    });

    let toasts = toasts.clone();
    glib::MainContext::default().spawn_local(async move {
        if let Ok(res) = rx.recv().await {
            match res {
                Ok(Some(warning_msg)) => {
                    warn!(%warning_msg, "autostart sync warning");
                    toasts.add_toast(adw::Toast::new(&warning_msg));
                }
                Ok(None) => {}
                Err(err) => {
                    warn!(%err, "failed to persist shell toggle");
                    toasts.add_toast(adw::Toast::new(&err));
                }
            }
        }
    });
}

fn trigger_clean_quit(
    app: &adw::Application,
    popup: &Rc<ClipboardPopupWindow>,
    clip_cmd_tx: &mpsc::UnboundedSender<ClipboardBridgeCmd>,
    backend_tx: &mpsc::UnboundedSender<BackendCommand>,
    portal_cmd_tx: &mpsc::UnboundedSender<PortalShortcutCmd>,
    shutdown: &CancellationToken,
    hold_guard: &Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
) {
    debug!("triggering clean Koe shutdown");
    let _ = clip_cmd_tx.send(ClipboardBridgeCmd::HideNativePopup);
    popup.hide_popup();
    let _ = portal_cmd_tx.send(PortalShortcutCmd::Shutdown);
    let _ = backend_tx.send(BackendCommand::Quit);
    shutdown.cancel();
    let _ = hold_guard.borrow_mut().take();
    app.quit();
}

fn send_desktop_notification(
    app: &adw::Application,
    id: &str,
    title: &str,
    body: &str,
    default_action: Option<&str>,
) {
    let notif = gio::Notification::new(title);
    if !body.trim().is_empty() {
        notif.set_body(Some(body));
    }
    if let Some(action) = default_action {
        notif.set_default_action(action);
    }
    app.send_notification(Some(id), &notif);
}

fn spawn_snapshot_aggregator(
    state: Arc<AppState>,
    mut doctor_rx: watch::Receiver<DoctorReport>,
    snapshot_tx: watch::Sender<ShellSnapshot>,
    shutdown: CancellationToken,
    tokio_handle: &tokio::runtime::Handle,
) {
    tokio_handle.spawn(async move {
        let mut status_rx = state.status_rx();
        let mut partial_rx = state.partial_text_rx();
        let mut config_rx = state.config_rx();

        let publish = |status: &VoiceStatus,
                       partial: &str,
                       cfg: &Config,
                       doctor: &DoctorReport| {
            let next = ShellSnapshot::from_live(doctor.healthy(), status, partial, cfg, &state);
            if *snapshot_tx.borrow() != next {
                snapshot_tx.send_replace(next);
            }
        };

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                res = status_rx.changed() => {
                    if res.is_err() { break; }
                    let s = status_rx.borrow_and_update().clone();
                    let p = partial_rx.borrow().clone();
                    let c = config_rx.borrow().clone();
                    let d = doctor_rx.borrow().clone();
                    publish(&s, &p, &c, &d);
                }
                res = partial_rx.changed() => {
                    if res.is_err() { break; }
                    let s = status_rx.borrow().clone();
                    let p = partial_rx.borrow_and_update().clone();
                    let c = config_rx.borrow().clone();
                    let d = doctor_rx.borrow().clone();
                    publish(&s, &p, &c, &d);
                }
                res = config_rx.changed() => {
                    if res.is_err() { break; }
                    let s = status_rx.borrow().clone();
                    let p = partial_rx.borrow().clone();
                    let c = config_rx.borrow_and_update().clone();
                    let d = doctor_rx.borrow().clone();
                    publish(&s, &p, &c, &d);
                }
                res = doctor_rx.changed() => {
                    if res.is_err() { break; }
                    let s = status_rx.borrow().clone();
                    let p = partial_rx.borrow().clone();
                    let c = config_rx.borrow().clone();
                    let d = doctor_rx.borrow_and_update().clone();
                    publish(&s, &p, &c, &d);
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_tokio_to_gtk_bridge(
    state: Arc<AppState>,
    mut doctor_rx: watch::Receiver<DoctorReport>,
    mut history_changed_rx: watch::Receiver<u64>,
    mut shell_cmd_rx: mpsc::UnboundedReceiver<ShellCommand>,
    clip_event_rx: mpsc::UnboundedReceiver<ClipboardBridgeEvent>,
    portal_event_rx: mpsc::UnboundedReceiver<PortalShortcutEvent>,
    ui_tx: async_channel::Sender<UiEvent>,
    shutdown: CancellationToken,
    tokio_handle: &tokio::runtime::Handle,
) {
    tokio_handle.spawn(async move {
        let mut status_rx = state.status_rx();
        let mut partial_rx = state.partial_text_rx();
        let mut stats_rx = state.stats_rx();
        let mut config_rx = state.config_rx();
        let mut log_rx = state.log_rx();
        let mut clip_event_rx = Some(clip_event_rx);
        let mut portal_event_rx = Some(portal_event_rx);

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    let _ = ui_tx.send(UiEvent::Shutdown).await;
                    break;
                }
                res = status_rx.changed() => {
                    if res.is_err() { break; }
                    let s = status_rx.borrow_and_update().clone();
                    if ui_tx.send(UiEvent::Status(s)).await.is_err() { break; }
                }
                res = partial_rx.changed() => {
                    if res.is_err() { break; }
                    let p = partial_rx.borrow_and_update().clone();
                    if ui_tx.send(UiEvent::PartialText(p)).await.is_err() { break; }
                }
                res = stats_rx.changed() => {
                    if res.is_err() { break; }
                    let st = *stats_rx.borrow_and_update();
                    if ui_tx.send(UiEvent::Stats(st)).await.is_err() { break; }
                }
                res = config_rx.changed() => {
                    if res.is_err() { break; }
                    let c = config_rx.borrow_and_update().clone();
                    if ui_tx.send(UiEvent::Config(Box::new(c))).await.is_err() { break; }
                }
                res = doctor_rx.changed() => {
                    if res.is_err() { break; }
                    let d = doctor_rx.borrow_and_update().clone();
                    if ui_tx.send(UiEvent::Doctor(d)).await.is_err() { break; }
                }
                res = history_changed_rx.changed() => {
                    if res.is_err() { break; }
                    let _ = *history_changed_rx.borrow_and_update();
                    if ui_tx.send(UiEvent::HistoryChanged).await.is_err() { break; }
                }
                res = log_rx.recv() => {
                    match res {
                        Ok(line) => {
                            if ui_tx.send(UiEvent::LogLine(line)).await.is_err() { break; }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                maybe_cmd = shell_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => {
                            if ui_tx.send(UiEvent::Shell(cmd)).await.is_err() { break; }
                        }
                        None => break,
                    }
                }
                maybe_clip = async {
                    match clip_event_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match maybe_clip {
                        Some(evt) => {
                            if ui_tx.send(UiEvent::Clipboard(evt)).await.is_err() { break; }
                        }
                        None => {
                            clip_event_rx = None;
                        }
                    }
                }
                maybe_portal = async {
                    match portal_event_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match maybe_portal {
                        Some(evt) => {
                            if ui_tx.send(UiEvent::PortalShortcut(evt)).await.is_err() { break; }
                        }
                        None => {
                            portal_event_rx = None;
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use ata_core::load_config;
    use tempfile::tempdir;

    use crate::viewmodel::{VoiceDoubaoForm, apply_doubao_patch, apply_voice_control_patch};

    use super::*;

    #[test]
    fn popup_payload_carries_the_clipboard_paste_choice() {
        for auto_paste in [false, true] {
            let raw = serialize_native_popup_payload(&GroupedItems::default(), auto_paste).unwrap();
            let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(value["file_auto_paste"], auto_paste);
            assert_eq!(value["pinned"], serde_json::json!([]));
            assert_eq!(value["recent"], serde_json::json!([]));
        }
    }

    #[tokio::test]
    async fn serialized_config_mutations_preserve_both_concurrent_toggles() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let save_lock = Arc::new(tokio::sync::Mutex::new(()));

        let t1 = tokio::spawn(persist_config_mutation_serialized(
            Arc::clone(&state),
            cfg_path.clone(),
            Some(key_path.clone()),
            Arc::clone(&save_lock),
            |cfg| {
                let mut next = cfg.clone();
                next.voice.enabled = false;
                Ok(next)
            },
            None,
        ));
        let t2 = tokio::spawn(persist_config_mutation_serialized(
            Arc::clone(&state),
            cfg_path.clone(),
            Some(key_path.clone()),
            Arc::clone(&save_lock),
            |cfg| {
                let mut next = cfg.clone();
                next.voice.auto_submit = false;
                Ok(next)
            },
            None,
        ));

        t1.await.unwrap().unwrap();
        t2.await.unwrap().unwrap();

        let live = state.current_config();
        assert!(!live.voice.enabled, "first toggle must not be dropped");
        assert!(!live.voice.auto_submit, "second toggle must not be dropped");

        let on_disk = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert!(!on_disk.voice.enabled);
        assert!(!on_disk.voice.auto_submit);
    }

    #[tokio::test]
    async fn cross_page_per_slice_mutations_do_not_clobber_other_pages() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let key_path = dir.path().join("key");
        let mut initial = Config::default();
        initial.clipboard.auto_paste = false;
        let state = AppState::new(initial, dir.path().join("stats.json"));
        let save_lock = Arc::new(tokio::sync::Mutex::new(()));

        // 1. Save Doubao credentials from DoubaoPage slice.
        persist_config_mutation_serialized(
            Arc::clone(&state),
            cfg_path.clone(),
            Some(key_path.clone()),
            Arc::clone(&save_lock),
            |cfg| {
                Ok(apply_doubao_patch(
                    cfg,
                    "app-123",
                    "acc-456",
                    "api-789",
                    "volc.seedasr.sauc.duration",
                ))
            },
            None,
        )
        .await
        .unwrap();

        // 2. Toggle VoicePage slice afterwards; Doubao creds & clipboard config must survive intact.
        persist_config_mutation_serialized(
            Arc::clone(&state),
            cfg_path.clone(),
            Some(key_path.clone()),
            Arc::clone(&save_lock),
            |cfg| apply_voice_control_patch(cfg, false, false, "F8", "hold"),
            None,
        )
        .await
        .unwrap();

        let on_disk = load_config(Some(&cfg_path), Some(&key_path)).unwrap();
        assert!(!on_disk.voice.enabled);
        assert!(!on_disk.voice.auto_submit);
        assert_eq!(on_disk.voice.push_to_talk, "F8");
        assert_eq!(on_disk.voice.mode, "hold");
        let doubao = VoiceDoubaoForm::from_config(&on_disk);
        assert_eq!(doubao.app_key, "app-123");
        assert_eq!(doubao.access_key, "acc-456");
        assert_eq!(doubao.api_key, "api-789");
        assert!(!on_disk.clipboard.auto_paste);
    }

    #[test]
    fn sidebar_page_mapping_orders_eight_pages_aliases_doctor_and_falls_back_to_voice() {
        assert_eq!(page_index_and_title("voice"), (0, "语音输入"));
        assert_eq!(page_index_and_title("clipboard"), (1, "历史剪贴板"));
        assert_eq!(page_index_and_title("history"), (2, "转写历史"));
        assert_eq!(page_index_and_title("audio"), (3, "音频采集"));
        assert_eq!(page_index_and_title("accuracy"), (4, "识别与词库"));
        assert_eq!(page_index_and_title("doubao"), (5, "语音引擎"));
        assert_eq!(page_index_and_title("system"), (6, "常规与诊断"));
        assert_eq!(page_index_and_title("doctor"), (6, "常规与诊断"));
        assert_eq!(page_index_and_title("about"), (7, "关于"));
        assert_eq!(page_index_and_title("unknown"), (0, "语音输入"));

        assert_eq!(page_name_and_title_for_index(0), ("voice", "语音输入"));
        assert_eq!(page_name_and_title_for_index(1), ("clipboard", "历史剪贴板"));
        assert_eq!(page_name_and_title_for_index(2), ("history", "转写历史"));
        assert_eq!(page_name_and_title_for_index(3), ("audio", "音频采集"));
        assert_eq!(page_name_and_title_for_index(4), ("accuracy", "识别与词库"));
        assert_eq!(page_name_and_title_for_index(5), ("doubao", "语音引擎"));
        assert_eq!(page_name_and_title_for_index(6), ("system", "常规与诊断"));
        assert_eq!(page_name_and_title_for_index(7), ("about", "关于"));
        assert_eq!(page_name_and_title_for_index(99), ("voice", "语音输入"));
    }

    #[test]
    fn sidebar_group_boundaries_split_three_semantic_groups() {
        assert!(!sidebar_group_boundary_before(0));
        assert!(!sidebar_group_boundary_before(1));
        assert!(!sidebar_group_boundary_before(2));
        assert!(sidebar_group_boundary_before(3));
        assert!(!sidebar_group_boundary_before(4));
        assert!(!sidebar_group_boundary_before(5));
        assert!(sidebar_group_boundary_before(6));
        assert!(!sidebar_group_boundary_before(7));
        assert!(!sidebar_group_boundary_before(8));
    }

    #[test]
    fn clipboard_config_diff_emits_sync_only_when_enabled_changes() {
        let base = ClipboardConfig::default();
        assert!(clipboard_sync_cmd_on_config_change(&base, &base).is_none());

        // Changing auto_paste, max_items, or legacy takeover_super_v does not require a SetConfig call.
        let mut non_bridge = base.clone();
        non_bridge.auto_paste = !base.auto_paste;
        non_bridge.max_items = 120;
        non_bridge.takeover_super_v = !base.takeover_super_v;
        assert!(clipboard_sync_cmd_on_config_change(&base, &non_bridge).is_none());

        // Disabling clipboard emits SyncConfig { enabled: false }.
        let mut disabled = base.clone();
        disabled.enabled = false;
        assert!(matches!(
            clipboard_sync_cmd_on_config_change(&base, &disabled),
            Some(ClipboardBridgeCmd::SyncConfig { enabled: false })
        ));

        // Re-enabling emits SyncConfig { enabled: true }.
        assert!(matches!(
            clipboard_sync_cmd_on_config_change(&disabled, &base),
            Some(ClipboardBridgeCmd::SyncConfig { enabled: true })
        ));
    }

    #[test]
    fn search_activate_resolves_live_query_immediately_without_debounce_race() {
        let hit = resolve_search_activate_target("热词").expect("hotwords query must match");
        assert_eq!(hit.page_id, "accuracy");
        assert_eq!(hit.subpage_tag, Some("accuracy-hotwords"));

        let api_hit = resolve_search_activate_target("豆包 api").expect("doubao api must match");
        assert_eq!(api_hit.page_id, "doubao");

        assert!(resolve_search_activate_target("   ").is_none());
        assert!(resolve_search_activate_target("definitely-nonexistent-xyz").is_none());
    }

    #[test]
    fn capture_phase_handles_only_ctrl_f_while_bubble_handles_escape() {
        assert!(should_capture_search_hotkey(
            gdk::Key::f,
            gdk::ModifierType::CONTROL_MASK
        ));
        assert!(should_capture_search_hotkey(
            gdk::Key::F,
            gdk::ModifierType::CONTROL_MASK
        ));
        assert!(!should_capture_search_hotkey(
            gdk::Key::Escape,
            gdk::ModifierType::empty()
        ));
        assert!(!should_capture_search_hotkey(
            gdk::Key::f,
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK
        ));

        assert!(should_bubble_escape_close_search(gdk::Key::Escape, true));
        assert!(!should_bubble_escape_close_search(gdk::Key::Escape, false));
        assert!(!should_bubble_escape_close_search(gdk::Key::Return, true));
    }

    #[test]
    fn bug_form_is_discoverable_from_search() {
        for query in ["语音填表", "问题报告", "提交一个 Bug"] {
            let hit = resolve_search_activate_target(query).expect("report form");
            assert_eq!(
                navigation_target_tags(hit.page_id, hit.subpage_tag),
                ["voice", "voice-report"]
            );
        }
    }

    #[test]
    fn searching_for_zip_and_packing_opens_the_backpack() {
        for query in ["猫猫背包", "打个包", "压缩包", "zip"] {
            let hit = resolve_search_activate_target(query).expect("packing tools");
            assert_eq!(
                navigation_target_tags(hit.page_id, hit.subpage_tag),
                ["voice", "voice-backpack"]
            );
        }
    }

    #[test]
    fn project_word_search_opens_the_local_editor() {
        for query in ["项目词库", "固定项目", "候选词", "workspace"] {
            let hit = resolve_search_activate_target(query).expect("project settings");
            assert_eq!(
                navigation_target_tags(hit.page_id, hit.subpage_tag),
                ["accuracy", "accuracy-projects"],
                "{query}"
            );
        }
    }

    #[test]
    fn command_search_targets_the_editor_including_common_transcriptions() {
        for query in ["猫猫", "帮我戴上", "自定义称呼", "commands"] {
            let hit = resolve_search_activate_target(query).expect("command settings");
            assert_eq!(
                navigation_target_tags(hit.page_id, hit.subpage_tag),
                ["accuracy", "accuracy-commands"],
                "{query}"
            );
        }
    }

    #[test]
    fn navigation_target_tags_builds_root_and_subpage_stacks_cleanly() {
        assert_eq!(navigation_target_tags("voice", None), vec!["voice"]);
        assert_eq!(navigation_target_tags("doctor", None), vec!["system"]);
        assert_eq!(
            navigation_target_tags("accuracy", Some("accuracy-hotwords")),
            vec!["accuracy", "accuracy-hotwords"]
        );
        assert_eq!(
            navigation_target_tags("accuracy", Some("accuracy-replacements")),
            vec!["accuracy", "accuracy-replacements"]
        );
        assert_eq!(
            navigation_target_tags("clipboard", Some("clipboard-settings")),
            vec!["clipboard", "clipboard-settings"]
        );
        // Unknown subpage tags are ignored safely rather than passing unregistered tags to NavigationView.
        assert_eq!(
            navigation_target_tags("system", Some("bogus-tag")),
            vec!["system"]
        );
    }
}
