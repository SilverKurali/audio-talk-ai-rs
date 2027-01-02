use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ata_core::{
    AppState, Config, VoiceState, VoiceStats, VoiceStatus, parse_hotkey, validate_voice_hotkey,
};
use ata_wayland::DoctorReport;
use gtk4::{gdk, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;

use crate::BackendCommand;
use crate::viewmodel::{
    GdkCaptureOutcome, active_engine_display_subtitle, apply_voice_control_patch,
    capture_gdk_hotkey,
};
use crate::window::persist_config_mutation_serialized;

pub(crate) struct VoicePage {
    pub nav_page: adw::NavigationPage,
    doctor_banner: adw::Banner,
    state_badge: gtk4::Label,
    detail_label: gtk4::Label,
    countdown_label: gtk4::Label,
    partial_label: gtk4::Label,
    cancel_btn: gtk4::Button,
    retry_btn: gtk4::Button,
    sessions_value: gtk4::Label,
    chars_value: gtk4::Label,
    avg_cpm_value: gtk4::Label,
    recent_cpm_value: gtk4::Label,
    active_engine_row: adw::ActionRow,

    enabled_row: adw::SwitchRow,
    auto_submit_row: adw::SwitchRow,
    hotkey_value: Rc<RefCell<String>>,
    hotkey_label: gtk4::Label,
    mode_row: adw::ComboRow,

    suppress_signals: Rc<Cell<bool>>,
    countdown_deadline: Rc<Cell<Option<(Instant, &'static str)>>>,
    countdown_source: Rc<RefCell<Option<glib::SourceId>>>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl VoicePage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        initial_doctor: &DoctorReport,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_open_diagnostics: Rc<dyn Fn()>,
        on_open_asr: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .build();

        let doctor_banner = adw::Banner::builder()
            .title("环境诊断发现必需项未就绪，语音热键已暂停")
            .button_label("前往环境诊断")
            .revealed(!initial_doctor.healthy())
            .build();
        {
            let cb = on_open_diagnostics;
            doctor_banner.connect_button_clicked(move |_| cb());
        }
        root.append(&doctor_banner);

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(18)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // ── Live status card ─────────────────────────────────────────────
        let status_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .margin_top(2)
            .css_classes(["card"])
            .build();

        let status_inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(16)
            .margin_end(16)
            .build();

        let status_top = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();

        let state_badge = gtk4::Label::builder()
            .label("待机")
            .css_classes(["heading"])
            .build();
        let detail_label = gtk4::Label::builder()
            .label("等待热键")
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let countdown_label = gtk4::Label::builder()
            .visible(false)
            .css_classes(["numeric", "dim-label"])
            .build();
        let cancel_btn = gtk4::Button::builder()
            .label("取消")
            .visible(false)
            .css_classes(["destructive-action"])
            .build();
        let retry_btn = gtk4::Button::builder()
            .label("重试")
            .visible(false)
            .css_classes(["suggested-action"])
            .build();

        {
            let cmd_tx = backend_cmd_tx.clone();
            cancel_btn.connect_clicked(move |_| {
                let _ = cmd_tx.send(BackendCommand::CancelRecording);
            });
        }
        {
            let cmd_tx = backend_cmd_tx;
            retry_btn.connect_clicked(move |_| {
                let _ = cmd_tx.send(BackendCommand::RetryRecording);
            });
        }

        status_top.append(&state_badge);
        status_top.append(&detail_label);
        status_top.append(&countdown_label);
        status_top.append(&cancel_btn);
        status_top.append(&retry_btn);
        status_inner.append(&status_top);

        let partial_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .css_classes(["body"])
            .build();
        status_inner.append(&partial_label);

        status_card.append(&status_inner);
        content.append(&status_card);

        // ── Usage metrics strip ──────────────────────────────────────────
        let stats_grid = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .homogeneous(true)
            .build();

        let (sessions_box, sessions_value) = build_stat_tile("总次数", "0");
        let (chars_box, chars_value) = build_stat_tile("总字数", "0");
        let (avg_box, avg_cpm_value) = build_stat_tile("平均语速", "0 字/分");
        let (recent_box, recent_cpm_value) = build_stat_tile("最近语速", "0 字/分");
        stats_grid.append(&sessions_box);
        stats_grid.append(&chars_box);
        stats_grid.append(&avg_box);
        stats_grid.append(&recent_box);
        content.append(&stats_grid);

        // ── Active ASR Engine status row ─────────────────────────────────
        let engine_group = adw::PreferencesGroup::new();
        let active_engine_row = adw::ActionRow::builder()
            .title("当前语音引擎")
            .use_markup(false)
            .activatable(true)
            .build();
        active_engine_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        engine_group.add(&active_engine_row);
        content.append(&engine_group);

        // ── Voice Control PreferencesGroup (4 clean rows) ────────────────
        let control_group = adw::PreferencesGroup::builder()
            .title("语音控制")
            .description("全局唤醒热键、录音模式与自动上屏；设备与词库请在左侧对应分区调整")
            .build();

        let enabled_row = adw::SwitchRow::builder()
            .title("启用语音输入")
            .subtitle("关闭后暂停全局热键监听")
            .build();
        let auto_submit_row = adw::SwitchRow::builder()
            .title("自动上屏")
            .subtitle("识别完成后通过 /dev/uinput Shift+Insert 自动粘贴到当前输入框")
            .build();

        let hotkey_value = Rc::new(RefCell::new("F9".to_string()));
        let hotkey_label = gtk4::Label::builder()
            .label("F9")
            .valign(gtk4::Align::Center)
            .css_classes(["monospace", "heading"])
            .build();
        let capture_btn = gtk4::Button::builder()
            .label("按键捕获")
            .valign(gtk4::Align::Center)
            .build();
        let hotkey_suffix = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        hotkey_suffix.append(&hotkey_label);
        hotkey_suffix.append(&capture_btn);

        let hotkey_row = adw::ActionRow::builder()
            .title("语音热键")
            .subtitle("支持功能键、组合键或修饰键组合（如 F9、Alt+F8、Alt+Super）")
            .build();
        hotkey_row.add_suffix(&hotkey_suffix);

        let mode_row = adw::ComboRow::builder()
            .title("录音模式")
            .model(&gtk4::StringList::new(&[
                "按键切换 (toggle)",
                "按住说话 (hold)",
            ]))
            .build();

        control_group.add(&enabled_row);
        control_group.add(&auto_submit_row);
        control_group.add(&hotkey_row);
        control_group.add(&mode_row);
        content.append(&control_group);

        let clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&content)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        root.append(&scroller);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&root));

        let nav_page = adw::NavigationPage::builder()
            .tag("voice")
            .title("语音输入")
            .child(&toolbar)
            .build();

        let page = Rc::new(Self {
            nav_page,
            doctor_banner,
            state_badge,
            detail_label,
            countdown_label,
            partial_label,
            cancel_btn,
            retry_btn,
            sessions_value,
            chars_value,
            avg_cpm_value,
            recent_cpm_value,
            active_engine_row,
            enabled_row,
            auto_submit_row,
            hotkey_value,
            hotkey_label,
            mode_row,
            suppress_signals: Rc::new(Cell::new(false)),
            countdown_deadline: Rc::new(Cell::new(None)),
            countdown_source: Rc::new(RefCell::new(None)),
            state: state.clone(),
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        page.apply_config_to_widgets(&state.current_config());
        page.update_status(&state.current_status());
        page.update_partial_text(&state.current_partial_text());
        page.update_stats(*state.stats_rx().borrow());

        page.active_engine_row.connect_activated(move |_| {
            (on_open_asr)();
        });

        for switch in [&page.enabled_row, &page.auto_submit_row] {
            let p = Rc::clone(&page);
            switch.connect_active_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_voice_control(None);
                }
            });
        }

        {
            let p = Rc::clone(&page);
            page.mode_row.connect_selected_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_voice_control(None);
                }
            });
        }

        {
            let p = Rc::clone(&page);
            let win_ref = parent_window;
            capture_btn.connect_clicked(move |_| {
                open_hotkey_capture_dialog(&p, &win_ref);
            });
        }

        page
    }

    pub fn update_doctor(&self, report: &DoctorReport) {
        self.doctor_banner.set_revealed(!report.healthy());
    }

    pub fn update_status(&self, status: &VoiceStatus) {
        let badge = match status.state {
            VoiceState::Idle => "待机",
            VoiceState::Connecting => "连接中",
            VoiceState::Recording => "录音中",
            VoiceState::StoppingDelayed => "即将停止",
            VoiceState::Stopping => "识别中",
            VoiceState::Error => "出错",
        };
        self.state_badge.set_text(badge);
        self.detail_label.set_text(&status.detail);

        let show_cancel = matches!(
            status.state,
            VoiceState::Connecting
                | VoiceState::Recording
                | VoiceState::StoppingDelayed
                | VoiceState::Stopping
        );
        self.cancel_btn.set_visible(show_cancel);
        self.retry_btn
            .set_visible(status.state == VoiceState::Error);

        let deadline = match status.state {
            VoiceState::StoppingDelayed => status.stop_at.map(|t| (t, "停止倒计时")),
            VoiceState::Error => status.error_until.map(|t| (t, "自动恢复")),
            _ => None,
        };
        self.countdown_deadline.set(deadline);
        self.sync_countdown_timer();
    }

    pub fn update_partial_text(&self, text: &str) {
        let retake = self.state.resay(text);
        let (corrected, _) =
            ata_core::rewind::correct_times_with(&retake.text, &self.state.commands());
        let trimmed = corrected.trim();
        if trimmed.is_empty() {
            self.partial_label.set_text("");
            self.partial_label.set_visible(false);
        } else {
            self.partial_label.set_text(&format!("实时识别：{trimmed}"));
            self.partial_label.set_visible(true);
        }
    }

    pub fn update_stats(&self, stats: VoiceStats) {
        self.sessions_value.set_text(&stats.sessions.to_string());
        self.chars_value.set_text(&stats.chars.to_string());
        let avg_cpm = if stats.audio_duration_ms > 0 {
            ((stats.chars as f64) * 60_000.0 / (stats.audio_duration_ms as f64)).round() as u64
        } else {
            0
        };
        let recent_cpm = if stats.last_audio_duration_ms > 0 {
            ((stats.last_text_chars as f64) * 60_000.0 / (stats.last_audio_duration_ms as f64))
                .round() as u64
        } else {
            0
        };
        self.avg_cpm_value.set_text(&format!("{avg_cpm} 字/分"));
        self.recent_cpm_value
            .set_text(&format!("{recent_cpm} 字/分"));
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.suppress_signals.set(true);
        self.active_engine_row
            .set_subtitle(&active_engine_display_subtitle(cfg));
        self.enabled_row.set_active(cfg.voice.enabled);
        self.auto_submit_row.set_active(cfg.voice.auto_submit);
        let ptt = if cfg.voice.push_to_talk.trim().is_empty() {
            "F9".to_string()
        } else {
            cfg.voice.push_to_talk.clone()
        };
        *self.hotkey_value.borrow_mut() = ptt.clone();
        self.hotkey_label.set_text(&ptt);
        self.mode_row
            .set_selected(if cfg.voice.mode == "hold" { 1 } else { 0 });
        self.suppress_signals.set(false);
    }

    fn persist_voice_control(self: &Rc<Self>, success_toast: Option<String>) {
        let enabled = self.enabled_row.is_active();
        let auto_submit = self.auto_submit_row.is_active();
        let push_to_talk = self.hotkey_value.borrow().clone();
        let mode = if self.mode_row.selected() == 1 {
            "hold".to_string()
        } else {
            "toggle".to_string()
        };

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
                    apply_voice_control_patch(current, enabled, auto_submit, &push_to_talk, &mode)
                        .map_err(|e| format!("配置校验失败：{e}"))
                },
                None,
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
                    Ok(None) => {
                        if let Some(msg) = success_toast {
                            toasts.add_toast(adw::Toast::new(&msg));
                        }
                    }
                    Err(err) => {
                        page_ref.apply_config_to_widgets(&page_ref.state.current_config());
                        toasts.add_toast(adw::Toast::new(&err));
                    }
                }
            }
        });
    }

    fn sync_countdown_timer(&self) {
        if self.countdown_deadline.get().is_none() {
            self.countdown_label.set_visible(false);
            if let Some(id) = self.countdown_source.borrow_mut().take() {
                id.remove();
            }
            return;
        }
        self.refresh_countdown_label();
        if self.countdown_source.borrow().is_some() {
            return;
        }
        let deadline_cell = self.countdown_deadline.clone();
        let label = self.countdown_label.clone();
        let source_cell = self.countdown_source.clone();
        let id = glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some((until, prefix)) = deadline_cell.get() else {
                label.set_visible(false);
                *source_cell.borrow_mut() = None;
                return glib::ControlFlow::Break;
            };
            let now = Instant::now();
            if now >= until {
                label.set_visible(false);
                deadline_cell.set(None);
                *source_cell.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            let secs = until.saturating_duration_since(now).as_secs_f32();
            label.set_text(&format!("{prefix} {secs:.1}s"));
            label.set_visible(true);
            glib::ControlFlow::Continue
        });
        *self.countdown_source.borrow_mut() = Some(id);
    }

    fn refresh_countdown_label(&self) {
        if let Some((until, prefix)) = self.countdown_deadline.get() {
            let now = Instant::now();
            if now < until {
                let secs = until.saturating_duration_since(now).as_secs_f32();
                self.countdown_label
                    .set_text(&format!("{prefix} {secs:.1}s"));
                self.countdown_label.set_visible(true);
                return;
            }
        }
        self.countdown_label.set_visible(false);
    }
}

fn build_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .css_classes(["card"])
        .build();
    let inner = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    let val_lbl = gtk4::Label::builder()
        .label(value)
        .xalign(0.0)
        .css_classes(["title-3", "numeric"])
        .build();
    let title_lbl = gtk4::Label::builder()
        .label(title)
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    inner.append(&val_lbl);
    inner.append(&title_lbl);
    tile.append(&inner);
    (tile, val_lbl)
}

fn open_hotkey_capture_dialog(page: &Rc<VoicePage>, parent: &adw::ApplicationWindow) {
    let dialog = gtk4::Window::builder()
        .title("捕获语音热键")
        .transient_for(parent)
        .modal(true)
        .default_width(480)
        .resizable(false)
        .build();

    let vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();

    let hint = gtk4::Label::builder()
        .label("请直接按下功能键、组合键或双修饰键（如 F9、Alt+F8、Alt+Super）；若组合键被 GNOME 拦截，可直接点选下方预设或手动输入后按 Enter / 点击“应用并生效”。")
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build();

    let current = page.hotkey_value.borrow().clone();
    let captured_preview = gtk4::Label::builder()
        .label(format!("当前热键：{current}"))
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .wrap(true)
        .css_classes(["title-3", "monospace"])
        .build();

    let capture_subhint = gtk4::Label::builder()
        .label("点击此区域后直接按键捕获（不支持单独修饰键或普通输入字符）")
        .margin_bottom(10)
        .css_classes(["caption", "dim-label"])
        .build();

    let capture_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .focusable(true)
        .can_focus(true)
        .css_classes(["card"])
        .build();
    capture_box.append(&captured_preview);
    capture_box.append(&capture_subhint);

    let click_ctrl = gtk4::GestureClick::new();
    {
        let cap_ref = capture_box.clone();
        click_ctrl.connect_pressed(move |_, _, _, _| {
            cap_ref.grab_focus();
        });
    }
    capture_box.add_controller(click_ctrl);

    let manual_entry = gtk4::Entry::builder()
        .placeholder_text("手动输入热键，如 F9、Alt+F8、Alt+Super（按 Enter 立即生效）")
        .text(&current)
        .build();

    let preset_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    let preset_label = gtk4::Label::builder()
        .label("常用预设：")
        .css_classes(["caption", "dim-label"])
        .build();
    preset_row.append(&preset_label);

    let error_label = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .css_classes(["error", "caption"])
        .build();

    let btn_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .build();
    let cancel_btn = gtk4::Button::builder().label("取消").build();
    let apply_btn = gtk4::Button::builder()
        .label("应用并生效")
        .css_classes(["suggested-action"])
        .build();
    btn_row.append(&cancel_btn);
    btn_row.append(&apply_btn);

    for preset in ["F9", "Alt+Super", "Alt+F8", "Ctrl+Alt", "CapsLock"] {
        let chip = gtk4::Button::builder()
            .label(preset)
            .css_classes(["flat", "monospace"])
            .build();
        let entry = manual_entry.clone();
        let preview = captured_preview.clone();
        let err_lbl = error_label.clone();
        let apply_ref = apply_btn.clone();
        chip.connect_clicked(move |_| {
            entry.set_text(preset);
            preview.set_text(&format!("已选择：{preset}"));
            err_lbl.set_visible(false);
            apply_ref.set_sensitive(true);
            apply_ref.grab_focus();
        });
        preset_row.append(&chip);
    }

    vbox.append(&hint);
    vbox.append(&capture_box);
    vbox.append(&preset_row);
    vbox.append(&manual_entry);
    vbox.append(&error_label);
    vbox.append(&btn_row);
    dialog.set_child(Some(&vbox));

    {
        let preview = captured_preview.clone();
        let err_lbl = error_label.clone();
        let apply_ref = apply_btn.clone();
        manual_entry.connect_changed(move |entry| {
            let raw = entry.text().to_string();
            match parse_hotkey(&raw).and_then(|c| validate_voice_hotkey(c).map(|()| c)) {
                Ok(combo) => {
                    let canonical = combo.to_string();
                    preview.set_text(&format!("将绑定：{canonical}"));
                    err_lbl.set_visible(false);
                    apply_ref.set_sensitive(true);
                }
                Err(err) => {
                    err_lbl.set_text(&format!("无效热键：{err}"));
                    err_lbl.set_visible(true);
                    apply_ref.set_sensitive(false);
                }
            }
        });
    }

    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let preview = captured_preview.clone();
        let entry = manual_entry.clone();
        let err_lbl = error_label.clone();
        let apply_ref = apply_btn.clone();
        key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
            let Some(name) = keyval.name() else {
                return glib::Propagation::Proceed;
            };
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = state.contains(gdk::ModifierType::ALT_MASK);
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            let super_mod = state.contains(gdk::ModifierType::SUPER_MASK);

            match capture_gdk_hotkey(&name, ctrl, alt, shift, super_mod) {
                Ok(GdkCaptureOutcome::Captured(combo)) => {
                    let display = combo.to_string();
                    entry.set_text(&display);
                    preview.set_text(&format!("已捕获：{display}"));
                    err_lbl.set_visible(false);
                    apply_ref.set_sensitive(true);
                }
                Ok(GdkCaptureOutcome::PendingModifier(mods)) => {
                    preview.set_text(&format!("已按住 {mods}… 请继续按第二个键"));
                    err_lbl.set_visible(false);
                }
                Err(err) => {
                    err_lbl.set_text(&err);
                    err_lbl.set_visible(true);
                }
            }
            glib::Propagation::Stop
        });
    }
    capture_box.add_controller(key_ctrl);

    {
        let dlg = dialog.clone();
        cancel_btn.connect_clicked(move |_| dlg.close());
    }

    let apply_hotkey: Rc<dyn Fn()> = {
        let dlg = dialog.clone();
        let p = Rc::clone(page);
        let entry = manual_entry.clone();
        let err_lbl = error_label.clone();
        Rc::new(move || {
            let raw = entry.text().to_string();
            match parse_hotkey(&raw).and_then(|c| validate_voice_hotkey(c).map(|()| c)) {
                Ok(combo) => {
                    let canonical = combo.to_string();
                    *p.hotkey_value.borrow_mut() = canonical.clone();
                    p.hotkey_label.set_text(&canonical);
                    dlg.close();
                    p.persist_voice_control(Some(format!("语音热键已切换为 {canonical}")));
                }
                Err(err) => {
                    err_lbl.set_text(&format!("无效热键：{err}"));
                    err_lbl.set_visible(true);
                }
            }
        })
    };

    {
        let apply = apply_hotkey.clone();
        apply_btn.connect_clicked(move |_| apply());
    }
    {
        let apply = apply_hotkey;
        manual_entry.connect_activate(move |_| apply());
    }

    gtk4::prelude::GtkWindowExt::set_focus(&dialog, Some(&capture_box));
    dialog.present();
}
