use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use ata_wayland::{
    DoctorReport, GnomeExtensionStatus, Severity, clipboard_write, detect_koe_gnome_extension,
    enable_koe_gnome_extension,
};
use gtk4::{gdk, glib, prelude::*};
use libadwaita as adw;
use tokio::sync::mpsc;

use crate::BackendCommand;
use crate::viewmodel::{can_offer_enable_extension, summarize_doctor_report};

const MAX_UI_LOG_LINES: usize = 200;

pub(crate) struct DoctorPage {
    pub root: gtk4::ScrolledWindow,
    summary_label: gtk4::Label,
    enable_ext_btn: gtk4::Button,
    checks_box: gtk4::ListBox,
    log_buffer: gtk4::TextBuffer,
    log_view: gtk4::TextView,
    log_lines: Rc<RefCell<VecDeque<String>>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl DoctorPage {
    pub fn new(
        initial_report: &DoctorReport,
        initial_logs: Vec<String>,
        backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
    ) -> Self {
        let outer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(16)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // Header bar with summary & action buttons.
        let header_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .build();

        let summary_label = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["title-3"])
            .build();

        let enable_ext_btn = gtk4::Button::builder()
            .label("一键启用 GNOME 原生扩展")
            .css_classes(["suggested-action"])
            .visible(false)
            .build();

        let recheck_content = adw::ButtonContent::builder()
            .icon_name("view-refresh-symbolic")
            .label("重新检查")
            .build();
        let recheck_btn = gtk4::Button::builder().child(&recheck_content).build();

        {
            let cmd_tx = backend_cmd_tx.clone();
            let toasts = toast_overlay.clone();
            recheck_btn.connect_clicked(move |_| {
                let _ = cmd_tx.send(BackendCommand::RecheckDoctor);
                toasts.add_toast(adw::Toast::new("正在重新执行环境诊断…"));
            });
        }

        {
            let cmd_tx = backend_cmd_tx.clone();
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
                                toasts.add_toast(adw::Toast::new("已启用 GNOME 原生扩展，正在刷新诊断"));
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

        header_row.append(&summary_label);
        header_row.append(&enable_ext_btn);
        header_row.append(&recheck_btn);
        outer.append(&header_row);

        let checks_box = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        outer.append(&checks_box);

        // Live logs section.
        let logs_header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .margin_top(8)
            .build();
        let logs_title = gtk4::Label::builder()
            .label("实时日志")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let copy_logs_btn = gtk4::Button::builder()
            .label("复制日志")
            .css_classes(["flat"])
            .build();
        let clear_logs_btn = gtk4::Button::builder()
            .label("清空视图")
            .css_classes(["flat"])
            .build();
        logs_header.append(&logs_title);
        logs_header.append(&copy_logs_btn);
        logs_header.append(&clear_logs_btn);
        outer.append(&logs_header);

        let log_buffer = gtk4::TextBuffer::new(None);
        let log_view = gtk4::TextView::builder()
            .buffer(&log_buffer)
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .build();

        let log_scroller = gtk4::ScrolledWindow::builder()
            .min_content_height(220)
            .vexpand(true)
            .child(&log_view)
            .css_classes(["card"])
            .build();
        outer.append(&log_scroller);

        let mut ring = VecDeque::with_capacity(MAX_UI_LOG_LINES);
        for line in initial_logs {
            if ring.len() >= MAX_UI_LOG_LINES {
                ring.pop_front();
            }
            ring.push_back(line);
        }
        let log_lines = Rc::new(RefCell::new(ring));

        {
            let lines_ref = log_lines.clone();
            let toasts = toast_overlay.clone();
            let handle = tokio_handle.clone();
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
            let lines_ref = log_lines.clone();
            let buf_ref = log_buffer.clone();
            clear_logs_btn.connect_clicked(move |_| {
                lines_ref.borrow_mut().clear();
                buf_ref.set_text("");
            });
        }

        let clamp = adw::Clamp::builder()
            .maximum_size(860)
            .child(&outer)
            .build();

        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();

        let page = Self {
            root,
            summary_label,
            enable_ext_btn,
            checks_box,
            log_buffer,
            log_view,
            log_lines,
            toast_overlay,
            tokio_handle,
        };
        page.render_logs();
        page.update_report(initial_report);
        page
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

            let (badge_text, badge_class) = if check.ok {
                ("✓", "success")
            } else if check.severity == Severity::Required {
                ("✗", "error")
            } else {
                ("!", "warning")
            };

            let badge = gtk4::Label::builder()
                .label(badge_text)
                .width_chars(2)
                .css_classes(["heading", badge_class])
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

        // Probe GNOME extension status asynchronously so we never block the GTK loop.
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
}

pub(crate) fn copy_text_to_clipboard(text: &str, tokio_handle: &tokio::runtime::Handle) {
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(text);
    }
    let owned = text.to_string();
    tokio_handle.spawn(async move {
        let _ = clipboard_write(&owned).await;
    });
}
