use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config, VoiceState, VoiceStats, VoiceStatus, save_config};
use ata_wayland::DoctorReport;
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::autostart::sync_autostart;
use crate::dbus_shell::{ShellCommand, ShellSnapshot, spawn_shell_dbus_service};
use crate::page_doctor::DoctorPage;
use crate::page_history::HistoryPage;
use crate::page_voice::VoicePage;
use crate::tray::spawn_fallback_tray_task;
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
    Shell(ShellCommand),
    Shutdown,
}

struct AppUi {
    window: adw::ApplicationWindow,
    sidebar_list: gtk4::ListBox,
    stack: gtk4::Stack,
    content_page: adw::NavigationPage,
    hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
}

impl AppUi {
    fn select_page(&self, name: &str) {
        let (row_idx, title) = match name {
            "history" => (1, "转写历史"),
            "doctor" => (2, "环境诊断与日志"),
            _ => (0, "语音与豆包 ASR"),
        };
        if let Some(row) = self.sidebar_list.row_at_index(row_idx) {
            self.sidebar_list.select_row(Some(&row));
        }
        self.stack.set_visible_child_name(name);
        self.content_page.set_title(title);
    }

    fn present(&self, open_doctor_if_unhealthy: bool, doctor_healthy: bool) {
        if open_doctor_if_unhealthy && !doctor_healthy {
            self.select_page("doctor");
        }
        self.window.present();
    }

    fn toggle_visible(&self, doctor_healthy: bool) {
        if self.window.is_visible() {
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
    let hold_guard = Rc::new(RefCell::new(Some(app.hold())));
    let config_save_lock = Arc::new(tokio::sync::Mutex::new(()));

    // Spawn ShellSnapshot publisher + zbus D-Bus bridge + ksni auto-fallback tray on Tokio.
    let initial_cfg = hooks.state.current_config();
    let initial_status = hooks.state.current_status();
    let initial_partial = hooks.state.current_partial_text();
    let initial_snapshot = ShellSnapshot::from_parts(
        initial_doctor.healthy(),
        &initial_status,
        &initial_partial,
        &initial_cfg,
    );

    let (snapshot_tx, snapshot_rx) = watch::channel(initial_snapshot);
    let (ext_attached_tx, ext_attached_rx) = watch::channel(false);
    let (shell_cmd_tx, shell_cmd_rx) = mpsc::unbounded_channel::<ShellCommand>();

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

    // Bridge all Tokio streams into an async_channel consumed on GLib MainContext.
    let (ui_tx, ui_rx) = async_channel::unbounded::<UiEvent>();
    spawn_tokio_to_gtk_bridge(
        hooks.state.clone(),
        hooks.doctor_rx.clone(),
        hooks.history_changed_rx.clone(),
        shell_cmd_rx,
        ui_tx,
        hooks.shutdown.clone(),
        &hooks.tokio_handle,
    );

    // Build GTK4 + Libadwaita 3-page NavigationSplitView window.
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

    // Close button hides to background instead of quitting the voice engine.
    window.connect_close_request(|win| {
        win.set_visible(false);
        glib::Propagation::Stop
    });

    // Primary menu with explicit "退出 Koe" action.
    let quit_action = gio::SimpleAction::new("quit-koe", None);
    {
        let app_ref = app.clone();
        let backend_tx = hooks.backend_cmd_tx.clone();
        let shutdown = hooks.shutdown.clone();
        let hold_ref = hold_guard.clone();
        quit_action.connect_activate(move |_, _| {
            trigger_clean_quit(&app_ref, &backend_tx, &shutdown, &hold_ref);
        });
    }
    app.add_action(&quit_action);

    let app_menu = gio::Menu::new();
    app_menu.append(Some("退出 Koe"), Some("app.quit-koe"));
    let menu_btn = gtk4::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&app_menu)
        .tooltip_text("主菜单")
        .build();

    let sidebar_header = adw::HeaderBar::new();
    sidebar_header.pack_end(&menu_btn);

    let sidebar_list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .css_classes(["navigation-sidebar"])
        .build();

    let nav_items = [
        ("voice", "audio-input-microphone-symbolic", "语音与豆包 ASR"),
        ("history", "document-open-recent-symbolic", "转写历史"),
        ("doctor", "emblem-system-symbolic", "环境诊断与日志"),
    ];
    for (_, icon_name, label) in nav_items {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(6)
            .margin_end(6)
            .build();
        let icon = gtk4::Image::from_icon_name(icon_name);
        let lbl = gtk4::Label::builder().label(label).xalign(0.0).build();
        row_box.append(&icon);
        row_box.append(&lbl);
        let row = gtk4::ListBoxRow::builder().child(&row_box).build();
        sidebar_list.append(&row);
    }

    let sidebar_toolbar = adw::ToolbarView::new();
    sidebar_toolbar.add_top_bar(&sidebar_header);
    sidebar_toolbar.set_content(Some(&sidebar_list));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Koe")
        .child(&sidebar_toolbar)
        .build();

    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .vexpand(true)
        .hexpand(true)
        .build();

    let content_header = adw::HeaderBar::new();
    let content_toolbar = adw::ToolbarView::new();
    content_toolbar.add_top_bar(&content_header);
    content_toolbar.set_content(Some(&stack));

    let content_page = adw::NavigationPage::builder()
        .title("语音与豆包 ASR")
        .child(&content_toolbar)
        .build();

    split_view.set_sidebar(Some(&sidebar_page));
    split_view.set_content(Some(&content_page));

    let ui = Rc::new(AppUi {
        window: window.clone(),
        sidebar_list: sidebar_list.clone(),
        stack: stack.clone(),
        content_page: content_page.clone(),
        hold_guard: hold_guard.clone(),
    });

    // Dedicated action so clicking the startup diagnostics notification opens Diagnostics directly.
    let show_diag_action = gio::SimpleAction::new("show-diagnostics", None);
    {
        let ui_ref = ui.clone();
        show_diag_action.connect_activate(move |_, _| {
            ui_ref.select_page("doctor");
            ui_ref.window.present();
        });
    }
    app.add_action(&show_diag_action);

    // Build the 3 content pages.
    let open_diag_cb: Rc<dyn Fn()> = {
        let ui_ref = ui.clone();
        Rc::new(move || ui_ref.select_page("doctor"))
    };

    let voice_page = VoicePage::new(
        hooks.state.clone(),
        hooks.recorder_factory.clone(),
        &initial_doctor,
        hooks.config_path.clone(),
        hooks.key_path.clone(),
        config_save_lock.clone(),
        hooks.backend_cmd_tx.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
        open_diag_cb,
    );

    let history_page = HistoryPage::new(
        hooks.history.clone(),
        window.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    );

    let doctor_page = Rc::new(DoctorPage::new(
        &initial_doctor,
        hooks.state.recent_logs(),
        hooks.backend_cmd_tx.clone(),
        toast_overlay.clone(),
        hooks.tokio_handle.clone(),
    ));

    stack.add_named(&voice_page.root, Some("voice"));
    stack.add_named(&history_page.root, Some("history"));
    stack.add_named(&doctor_page.root, Some("doctor"));

    {
        let stack_ref = stack.clone();
        let content_ref = content_page.clone();
        let split_ref = split_view.clone();
        sidebar_list.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            let (name, title) = match row.index() {
                1 => ("history", "转写历史"),
                2 => ("doctor", "环境诊断与日志"),
                _ => ("voice", "语音与豆包 ASR"),
            };
            stack_ref.set_visible_child_name(name);
            content_ref.set_title(title);
            split_ref.set_show_content(true);
        });
    }

    // Initial page selection & visibility.
    if !initial_doctor.healthy() && !start_background {
        ui.select_page("doctor");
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
        let config_path = hooks.config_path.clone();
        let key_path = hooks.key_path.clone();
        let backend_tx = hooks.backend_cmd_tx.clone();
        let shutdown = hooks.shutdown.clone();
        let tokio_handle = hooks.tokio_handle.clone();
        let toasts = toast_overlay.clone();
        let healthy_cell = doctor_healthy_cell;

        glib::MainContext::default().spawn_local(async move {
            let mut last_notified_error: Option<(u64, String)> = None;

            while let Ok(evt) = ui_rx.recv().await {
                match evt {
                    UiEvent::Status(status) => {
                        voice_page.update_status(&status);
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
                        voice_page.update_partial_text(&text);
                    }
                    UiEvent::Stats(stats) => {
                        voice_page.update_stats(stats);
                    }
                    UiEvent::Config(cfg) => {
                        voice_page.apply_config_to_widgets(&cfg);
                    }
                    UiEvent::Doctor(report) => {
                        healthy_cell.set(report.healthy());
                        voice_page.update_doctor(&report);
                        doctor_page.update_report(&report);
                    }
                    UiEvent::LogLine(line) => {
                        doctor_page.append_log(line);
                    }
                    UiEvent::HistoryChanged => {
                        history_page.refresh();
                    }
                    UiEvent::Shell(cmd) => match cmd {
                        ShellCommand::ToggleWindow => ui_ref.toggle_visible(healthy_cell.get()),
                        ShellCommand::ShowDiagnostics => {
                            ui_ref.select_page("doctor");
                            ui_ref.window.present();
                        }
                        ShellCommand::OpenClipboardPage => {
                            // Task 7 wires the dedicated "clipboard" page.
                            ui_ref.present(false, healthy_cell.get());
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
                            trigger_clean_quit(&app_ref, &backend_tx, &shutdown, &ui_ref.hold_guard);
                            break;
                        }
                    },
                    UiEvent::Shutdown => {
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
    backend_tx: &mpsc::UnboundedSender<BackendCommand>,
    shutdown: &CancellationToken,
    hold_guard: &Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
) {
    debug!("triggering clean Koe shutdown");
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
            let next = ShellSnapshot::from_parts(doctor.healthy(), status, partial, cfg);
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
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use ata_core::load_config;
    use tempfile::tempdir;

    use super::*;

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
}
