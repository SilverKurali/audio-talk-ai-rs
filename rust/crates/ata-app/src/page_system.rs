use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config};
use ata_wayland::{
    DoctorReport, GnomeExtensionStatus, Severity, detect_koe_gnome_extension,
    enable_koe_gnome_extension,
};
use gtk4::{glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;

use crate::BackendCommand;
use crate::page_doctor::copy_text_to_clipboard;
use crate::viewmodel::{
    apply_system_appearance_patch, can_offer_enable_extension, summarize_doctor_report,
};
use crate::window::persist_config_mutation_serialized;

const MAX_UI_LOG_LINES: usize = 200;

pub(crate) struct SystemPage {
    pub nav_page: adw::NavigationPage,
    pub logs_subpage: adw::NavigationPage,
    capsule_enabled_row: adw::SwitchRow,
    capsule_pos_row: adw::ComboRow,
    autostart_row: adw::SwitchRow,
    notify_error_row: adw::SwitchRow,
    summary_label: gtk4::Label,
    enable_ext_btn: gtk4::Button,
    checks_box: gtk4::ListBox,
    logs_nav_row: adw::ActionRow,
    log_buffer: gtk4::TextBuffer,
    log_view: gtk4::TextView,
    log_lines: Rc<RefCell<VecDeque<String>>>,
    suppress_signals: Cell<bool>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl SystemPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        initial_report: &DoctorReport,
        initial_logs: Vec<String>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_open_logs: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let initial_cfg = state.current_config();

        // ── Root Page: 常规与诊断 ────────────────────────────────────────
        let outer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // 1. Desktop & Appearance group (4 rows).
        let desktop_group = adw::PreferencesGroup::builder()
            .title("桌面与外观")
            .description("GNOME 原生录音胶囊、开机自启与桌面通知")
            .build();

        let capsule_enabled_row = adw::SwitchRow::builder()
            .title("显示原生语音胶囊")
            .subtitle("在 GNOME 桌面显示无焦点抢占的录音与实时字幕胶囊")
            .build();
        let capsule_pos_row = adw::ComboRow::builder()
            .title("胶囊位置")
            .model(&gtk4::StringList::new(&["底部居中", "顶部居中"]))
            .build();
        let autostart_row = adw::SwitchRow::builder()
            .title("开机静默到托盘")
            .subtitle("登录 GNOME 后自动执行 koe --background，不弹出主窗口")
            .build();
        let notify_error_row = adw::SwitchRow::builder()
            .title("出错时系统通知")
            .subtitle("识别或环境检查异常时发送 GNOME 桌面通知")
            .build();

        desktop_group.add(&capsule_enabled_row);
        desktop_group.add(&capsule_pos_row);
        desktop_group.add(&autostart_row);
        desktop_group.add(&notify_error_row);
        outer.append(&desktop_group);

        // 2. Environment Diagnostics section.
        let diag_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();

        let header_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        let diag_heading = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        let diag_title = gtk4::Label::builder()
            .label("环境诊断")
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let summary_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        diag_heading.append(&diag_title);
        diag_heading.append(&summary_label);

        let enable_ext_btn = gtk4::Button::builder()
            .label("一键启用 GNOME 原生扩展")
            .css_classes(["suggested-action"])
            .valign(gtk4::Align::Center)
            .visible(false)
            .build();

        let recheck_content = adw::ButtonContent::builder()
            .icon_name("view-refresh-symbolic")
            .label("重新检查")
            .build();
        let recheck_btn = gtk4::Button::builder()
            .child(&recheck_content)
            .valign(gtk4::Align::Center)
            .build();

        {
            let cmd_tx = backend_cmd_tx.clone();
            let toasts = toast_overlay.clone();
            recheck_btn.connect_clicked(move |_| {
                let _ = cmd_tx.send(BackendCommand::RecheckDoctor);
                toasts.add_toast(adw::Toast::new("正在重新执行环境诊断…"));
            });
        }

        {
            let cmd_tx = backend_cmd_tx;
            let toasts = toast_overlay.clone();
            let handle = tokio_handle.clone();
            let btn_ref = enable_ext_btn.clone();
            enable_ext_btn.connect_clicked(move |_| {
                btn_ref.set_sensitive(false);
                let (tx, rx) = async_channel::bounded(1);
                handle.spawn_blocking(move || {
                    let res = enable_koe_gnome_extension().map_err(|e| e.to_string());
                    let _ = tx.send_blocking(res);
                });
                let cmd_tx = cmd_tx.clone();
                let toasts = toasts.clone();
                let btn_done = btn_ref.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(res) = rx.recv().await {
                        match res {
                            Ok(()) => {
                                toasts.add_toast(adw::Toast::new(
                                    "已启用 GNOME 原生扩展，正在刷新诊断",
                                ));
                                let _ = cmd_tx.send(BackendCommand::RecheckDoctor);
                            }
                            Err(err) => {
                                toasts.add_toast(adw::Toast::new(&format!("启用扩展失败：{err}")));
                                btn_done.set_sensitive(true);
                            }
                        }
                    }
                });
            });
        }

        header_row.append(&diag_heading);
        header_row.append(&enable_ext_btn);
        header_row.append(&recheck_btn);
        diag_box.append(&header_row);

        let checks_box = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        diag_box.append(&checks_box);
        outer.append(&diag_box);

        // 3. Troubleshooting -> Live Logs navigation row.
        let tools_group = adw::PreferencesGroup::builder()
            .title("排错工具")
            .build();
        let logs_nav_row = adw::ActionRow::builder()
            .title("实时日志")
            .subtitle("查看并复制最近运行日志")
            .activatable(true)
            .build();
        logs_nav_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        tools_group.add(&logs_nav_row);
        outer.append(&tools_group);

        let clamp = adw::Clamp::builder()
            .maximum_size(820)
            .child(&outer)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&scroller));

        let nav_page = adw::NavigationPage::builder()
            .tag("system")
            .title("常规与诊断")
            .child(&toolbar)
            .build();

        // ── Subpage: 实时日志 ────────────────────────────────────────────
        let log_buffer = gtk4::TextBuffer::new(None);
        let log_view = gtk4::TextView::builder()
            .buffer(&log_buffer)
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .build();

        let log_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .child(&log_view)
            .css_classes(["card"])
            .build();

        let logs_header = adw::HeaderBar::new();
        let copy_logs_btn = gtk4::Button::builder()
            .label("复制日志")
            .css_classes(["flat"])
            .build();
        let clear_logs_btn = gtk4::Button::builder()
            .label("清空视图")
            .css_classes(["flat"])
            .build();
        logs_header.pack_end(&clear_logs_btn);
        logs_header.pack_end(&copy_logs_btn);

        let logs_toolbar = adw::ToolbarView::new();
        logs_toolbar.add_top_bar(&logs_header);
        logs_toolbar.set_content(Some(&log_scroller));

        let logs_subpage = adw::NavigationPage::builder()
            .tag("system-logs")
            .title("实时日志")
            .child(&logs_toolbar)
            .build();

        let mut ring = VecDeque::with_capacity(MAX_UI_LOG_LINES);
        for line in initial_logs {
            if ring.len() >= MAX_UI_LOG_LINES {
                ring.pop_front();
            }
            ring.push_back(line);
        }
        let log_lines = Rc::new(RefCell::new(ring));

        let page = Rc::new(Self {
            nav_page,
            logs_subpage,
            capsule_enabled_row,
            capsule_pos_row,
            autostart_row,
            notify_error_row,
            summary_label,
            enable_ext_btn,
            checks_box,
            logs_nav_row,
            log_buffer,
            log_view,
            log_lines,
            suppress_signals: Cell::new(false),
            state,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        page.apply_config_to_widgets(&initial_cfg);
        page.render_logs();
        page.update_report(initial_report);

        page.logs_nav_row.connect_activated(move |_| {
            (on_open_logs)();
        });

        for switch in [
            &page.capsule_enabled_row,
            &page.autostart_row,
            &page.notify_error_row,
        ] {
            let p = Rc::clone(&page);
            switch.connect_active_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_appearance();
                }
            });
        }
        {
            let p = Rc::clone(&page);
            page.capsule_pos_row.connect_selected_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_appearance();
                }
            });
        }

        {
            let lines_ref = page.log_lines.clone();
            let toasts = page.toast_overlay.clone();
            let handle = page.tokio_handle.clone();
            copy_logs_btn.connect_clicked(move |_| {
                let text = lines_ref
                    .borrow()
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                copy_text_to_clipboard(&text, &handle);
                toasts.add_toast(adw::Toast::new("已复制日志到剪贴板"));
            });
        }

        {
            let p = Rc::clone(&page);
            clear_logs_btn.connect_clicked(move |_| {
                p.log_lines.borrow_mut().clear();
                p.render_logs();
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.suppress_signals.set(true);
        self.capsule_enabled_row.set_active(cfg.app.capsule_enabled);
        self.capsule_pos_row
            .set_selected(if cfg.app.capsule_position == "top-center" {
                1
            } else {
                0
            });
        self.autostart_row.set_active(cfg.app.autostart);
        self.notify_error_row.set_active(cfg.app.notify_on_error);
        self.suppress_signals.set(false);
    }

    pub fn update_report(&self, report: &DoctorReport) {
        let summary = summarize_doctor_report(report);
        self.summary_label.set_text(&summary.headline);

        self.checks_box.remove_all();

        for check in &report.checks {
            let row_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(6)
                .margin_top(10)
                .margin_bottom(10)
                .margin_start(14)
                .margin_end(14)
                .build();

            let top = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(10)
                .build();

            let (badge_icon, badge_class) = if check.ok {
                ("object-select-symbolic", "success")
            } else if check.severity == Severity::Required {
                ("dialog-error-symbolic", "error")
            } else {
                ("dialog-warning-symbolic", "warning")
            };

            let badge = gtk4::Image::builder()
                .icon_name(badge_icon)
                .pixel_size(16)
                .css_classes([badge_class])
                .build();

            let title = gtk4::Label::builder()
                .label(&check.name)
                .xalign(0.0)
                .css_classes(["heading"])
                .build();

            let detail = gtk4::Label::builder()
                .label(&check.detail)
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .css_classes(["dim-label"])
                .build();

            top.append(&badge);
            top.append(&title);
            top.append(&detail);
            row_box.append(&top);

            for note in &check.notes {
                let note_lbl = gtk4::Label::builder()
                    .label(note)
                    .xalign(0.0)
                    .wrap(true)
                    .margin_start(28)
                    .css_classes(["caption", "dim-label"])
                    .build();
                row_box.append(&note_lbl);
            }

            if !check.ok && !check.fix.trim().is_empty() {
                let fix_row = gtk4::Box::builder()
                    .orientation(gtk4::Orientation::Horizontal)
                    .spacing(8)
                    .margin_start(28)
                    .build();

                let fix_lbl = gtk4::Label::builder()
                    .label(&check.fix)
                    .xalign(0.0)
                    .hexpand(true)
                    .wrap(true)
                    .selectable(true)
                    .css_classes(["monospace", "caption"])
                    .build();

                let copy_btn = gtk4::Button::builder()
                    .label("复制命令")
                    .valign(gtk4::Align::Center)
                    .css_classes(["flat"])
                    .build();

                let fix_text = check.fix.clone();
                let toasts = self.toast_overlay.clone();
                let handle = self.tokio_handle.clone();
                copy_btn.connect_clicked(move |_| {
                    copy_text_to_clipboard(&fix_text, &handle);
                    toasts.add_toast(adw::Toast::new("已复制修复命令"));
                });

                fix_row.append(&fix_lbl);
                fix_row.append(&copy_btn);
                row_box.append(&fix_row);
            }

            let list_row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&row_box)
                .build();
            self.checks_box.append(&list_row);
        }

        let (tx, rx) = async_channel::bounded::<GnomeExtensionStatus>(1);
        self.tokio_handle.spawn_blocking(move || {
            let status = detect_koe_gnome_extension();
            let _ = tx.send_blocking(status);
        });
        let enable_btn = self.enable_ext_btn.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(status) = rx.recv().await {
                let show = can_offer_enable_extension(status);
                enable_btn.set_visible(show);
                enable_btn.set_sensitive(show);
            }
        });
    }

    pub fn append_log(&self, line: String) {
        {
            let mut ring = self.log_lines.borrow_mut();
            if ring.len() >= MAX_UI_LOG_LINES {
                ring.pop_front();
            }
            ring.push_back(line);
        }
        self.render_logs();
    }

    fn render_logs(&self) {
        let count = self.log_lines.borrow().len();
        self.logs_nav_row.set_subtitle(&if count == 0 {
            "查看并复制实时运行日志".to_string()
        } else {
            format!("当前已记录 {count} 行实时运行日志，点击查看")
        });

        let joined = self
            .log_lines
            .borrow()
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        self.log_buffer.set_text(&joined);
        let mut end = self.log_buffer.end_iter();
        self.log_view.scroll_to_iter(&mut end, 0.0, false, 0.0, 1.0);
    }

    fn persist_appearance(self: &Rc<Self>) {
        let capsule_enabled = self.capsule_enabled_row.is_active();
        let capsule_position = if self.capsule_pos_row.selected() == 1 {
            "top-center".to_string()
        } else {
            "bottom-center".to_string()
        };
        let autostart = self.autostart_row.is_active();
        let notify_on_error = self.notify_error_row.is_active();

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
                move |current| {
                    apply_system_appearance_patch(
                        current,
                        capsule_enabled,
                        &capsule_position,
                        autostart,
                        notify_on_error,
                    )
                    .map_err(|e| format!("配置校验失败：{e}"))
                },
                Some(autostart),
            )
            .await;
            let _ = tx.send(res).await;
        });

        let toasts = self.toast_overlay.clone();
        let page_ref = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(Some(warning)) => toasts.add_toast(adw::Toast::new(&warning)),
                    Ok(None) => {}
                    Err(err) => {
                        page_ref.apply_config_to_widgets(&page_ref.state.current_config());
                        toasts.add_toast(adw::Toast::new(&err));
                    }
                }
            }
        });
    }
}
