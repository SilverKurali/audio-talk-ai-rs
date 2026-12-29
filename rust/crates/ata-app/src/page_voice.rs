use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ata_asr::doubao::{DOUBAO_RESOURCE_PRESETS, test_doubao_connection};
use ata_core::{
    AppState, AudioRecorderFactory, Config, DEFAULT_VIBE_CODING_CONTEXT, MAX_RECENT_CONTEXT_TURNS,
    VoiceState, VoiceStats, VoiceStatus, parse_hotkey, validate_voice_hotkey,
};
use ata_wayland::DoctorReport;
use gtk4::{gdk, gio, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;

use crate::BackendCommand;
use crate::viewmodel::{
    GdkCaptureOutcome, MAX_HOTWORDS, VIBE_CODING_HOTWORDS, VoiceDoubaoForm,
    apply_voice_and_doubao_form, capture_gdk_hotkey, doubao_resource_preset_index,
    format_hotwords_multiline, merge_hotwords_text, parse_hotwords_text,
};
use crate::window::persist_config_mutation_serialized;

pub(crate) struct VoicePage {
    pub root: gtk4::Box,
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

    enabled_row: adw::SwitchRow,
    auto_submit_row: adw::SwitchRow,
    capsule_enabled_row: adw::SwitchRow,
    capsule_pos_row: adw::ComboRow,
    autostart_row: adw::SwitchRow,
    notify_error_row: adw::SwitchRow,
    hotkey_value: Rc<RefCell<String>>,
    hotkey_label: gtk4::Label,
    mode_row: adw::ComboRow,
    device_row: adw::ComboRow,
    device_list: Rc<RefCell<Vec<String>>>,
    custom_device_row: adw::EntryRow,
    gain_row: adw::SpinRow,
    stop_delay_row: adw::SpinRow,

    enable_ddc_row: adw::SwitchRow,
    tidy_text_row: adw::SwitchRow,
    recent_context_row: adw::SpinRow,
    context_prompt_view: gtk4::TextView,
    hotwords_view: gtk4::TextView,
    hotwords_count_label: gtk4::Label,

    app_key_row: adw::PasswordEntryRow,
    access_key_row: adw::PasswordEntryRow,
    api_key_row: adw::PasswordEntryRow,
    resource_preset_row: adw::ComboRow,
    resource_id_row: adw::EntryRow,
    test_btn: gtk4::Button,
    test_status_label: gtk4::Label,

    suppress_signals: Rc<Cell<bool>>,
    countdown_deadline: Rc<Cell<Option<(Instant, &'static str)>>>,
    countdown_source: Rc<RefCell<Option<glib::SourceId>>>,

    state: Arc<AppState>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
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
        recorder_factory: Arc<dyn AudioRecorderFactory>,
        initial_doctor: &DoctorReport,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_open_diagnostics: Rc<dyn Fn()>,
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
            let cb = on_open_diagnostics.clone();
            doctor_banner.connect_button_clicked(move |_| cb());
        }
        root.append(&doctor_banner);

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(16)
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
            let cmd_tx = backend_cmd_tx.clone();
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

        // ── Voice Settings PreferencesGroup ──────────────────────────────
        let voice_group = adw::PreferencesGroup::builder()
            .title("语音设置")
            .description("全局热键、PipeWire 采集与 GNOME 原生胶囊选项")
            .build();

        let enabled_row = adw::SwitchRow::builder()
            .title("启用语音输入")
            .subtitle("关闭后暂停全局热键监听")
            .build();
        let auto_submit_row = adw::SwitchRow::builder()
            .title("自动上屏")
            .subtitle("识别完成后通过 /dev/uinput Shift+Insert 自动粘贴到当前输入框")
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

        let device_list = Rc::new(RefCell::new(vec![String::new()]));
        let device_row = adw::ComboRow::builder()
            .title("输入设备")
            .subtitle("异步探测 PipeWire / ALSA 麦克风源")
            .model(&gtk4::StringList::new(&["系统默认"]))
            .build();
        let refresh_dev_btn = gtk4::Button::builder()
            .label("刷新设备")
            .valign(gtk4::Align::Center)
            .build();
        device_row.add_suffix(&refresh_dev_btn);

        let custom_device_row = adw::EntryRow::builder()
            .title("自定义设备名称（留空使用上方选择或系统默认）")
            .build();

        let gain_row = adw::SpinRow::builder()
            .title("软件增益")
            .subtitle("0 表示原始音量，范围 0–10")
            .adjustment(&gtk4::Adjustment::new(0.0, 0.0, 10.0, 1.0, 2.0, 0.0))
            .digits(0)
            .build();

        let stop_delay_row = adw::SpinRow::builder()
            .title("停止延迟 (ms)")
            .subtitle("松开/停止热键后额外缓冲毫秒数，范围 0–5000（推荐 200–350 防止截断尾字）")
            .adjustment(&gtk4::Adjustment::new(0.0, 0.0, 5000.0, 50.0, 200.0, 0.0))
            .digits(0)
            .build();

        voice_group.add(&enabled_row);
        voice_group.add(&auto_submit_row);
        voice_group.add(&capsule_enabled_row);
        voice_group.add(&capsule_pos_row);
        voice_group.add(&autostart_row);
        voice_group.add(&notify_error_row);
        voice_group.add(&hotkey_row);
        voice_group.add(&mode_row);
        voice_group.add(&device_row);
        voice_group.add(&custom_device_row);
        voice_group.add(&gain_row);
        voice_group.add(&stop_delay_row);
        content.append(&voice_group);

        // ── Accuracy & Vibe Coding Context PreferencesGroup ──────────────
        let accuracy_group = adw::PreferencesGroup::builder()
            .title("识别准确率与语境优化（豆包 2.0 / Vibe Coding）")
            .description("云端语义顺滑、本地口水词与句子整洁、2.0 领域上下文与自定义热词词库")
            .build();

        let enable_ddc_row = adw::SwitchRow::builder()
            .title("云端语义顺滑（去除口水词）")
            .subtitle("开启豆包 2.0 enable_ddc，自动去除「嗯、啊、那个」等语气词与口吃重复")
            .build();
        let tidy_text_row = adw::SwitchRow::builder()
            .title("本地句子整洁与术语校正")
            .subtitle("零延迟清理句首残留口水词、修正中英标点空格，并按热词表规范英文大小写")
            .build();
        let recent_context_row = adw::SpinRow::builder()
            .title("上下文记忆轮数（dialog_ctx）")
            .subtitle("自动附带最近 N 条转写作为豆包 2.0 上文，提升连续口述一致性（0=关闭，推荐 5）")
            .adjustment(&gtk4::Adjustment::new(
                5.0,
                0.0,
                f64::from(MAX_RECENT_CONTEXT_TURNS),
                1.0,
                2.0,
                0.0,
            ))
            .digits(0)
            .build();

        accuracy_group.add(&enable_ddc_row);
        accuracy_group.add(&tidy_text_row);
        accuracy_group.add(&recent_context_row);
        content.append(&accuracy_group);

        // Domain context prompt card (Doubao 2.0 dialog_ctx)
        let ctx_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .css_classes(["card"])
            .build();
        let ctx_inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        let ctx_header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let ctx_title = gtk4::Label::builder()
            .label("领域背景提示（豆包 2.0 dialog_ctx）")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let clear_ctx_btn = gtk4::Button::builder()
            .label("清空上文记忆")
            .css_classes(["flat"])
            .build();
        let reset_ctx_btn = gtk4::Button::builder()
            .label("恢复 Vibe Coding 默认")
            .css_classes(["flat"])
            .build();
        ctx_header.append(&ctx_title);
        ctx_header.append(&clear_ctx_btn);
        ctx_header.append(&reset_ctx_btn);
        ctx_inner.append(&ctx_header);

        let context_prompt_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .build();
        let ctx_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(68)
            .max_content_height(110)
            .css_classes(["view"])
            .child(&context_prompt_view)
            .build();
        ctx_inner.append(&ctx_scroller);
        ctx_card.append(&ctx_inner);
        content.append(&ctx_card);

        // Multi-line hotwords dictionary card
        let hw_card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .css_classes(["card"])
            .build();
        let hw_inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        let hw_header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let hw_title = gtk4::Label::builder()
            .label("自定义热词词库（每行一个或逗号分隔，支持 # 注释）")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let hotwords_count_label = gtk4::Label::builder()
            .label(format!("已配置 0 / {MAX_HOTWORDS} 词"))
            .css_classes(["caption", "dim-label", "numeric"])
            .build();
        hw_header.append(&hw_title);
        hw_header.append(&hotwords_count_label);
        hw_inner.append(&hw_header);

        let hw_actions = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let vibe_preset_btn = gtk4::Button::builder()
            .label("+ Vibe Coding 词库")
            .build();
        let import_hw_btn = gtk4::Button::builder().label("导入 .txt").build();
        let export_hw_btn = gtk4::Button::builder().label("导出 .txt").build();
        let normalize_hw_btn = gtk4::Button::builder()
            .label("去重整理")
            .css_classes(["flat"])
            .build();
        hw_actions.append(&vibe_preset_btn);
        hw_actions.append(&import_hw_btn);
        hw_actions.append(&export_hw_btn);
        hw_actions.append(&normalize_hw_btn);
        hw_inner.append(&hw_actions);

        let hotwords_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(6)
            .bottom_margin(6)
            .left_margin(8)
            .right_margin(8)
            .css_classes(["monospace"])
            .build();
        let hw_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(132)
            .max_content_height(220)
            .css_classes(["view"])
            .child(&hotwords_view)
            .build();
        hw_inner.append(&hw_scroller);
        hw_card.append(&hw_inner);
        content.append(&hw_card);

        // ── Doubao Streaming ASR PreferencesGroup ────────────────────────
        let doubao_group = adw::PreferencesGroup::builder()
            .title("豆包流式 ASR")
            .description("火山引擎豆包语音识别（默认 2.0 小时版）。填写 APP ID + Access Token（勿填 Secret Key），或新版单密钥 API Key；保存时自动 AES-256-GCM 加密")
            .build();

        let app_key_row = adw::PasswordEntryRow::builder()
            .title("App Key（火山 APP ID）")
            .build();
        let access_key_row = adw::PasswordEntryRow::builder()
            .title("Access Key（火山 Access Token，勿填 Secret Key）")
            .build();
        let api_key_row = adw::PasswordEntryRow::builder()
            .title("API Key（新版控制台单密钥 X-Api-Key，可选；填此项可留空上方两项）")
            .build();

        let mut preset_labels: Vec<String> = DOUBAO_RESOURCE_PRESETS
            .iter()
            .map(|(id, label)| format!("{label} — {id}"))
            .collect();
        preset_labels.push("自定义 Resource ID".to_string());
        let preset_refs: Vec<&str> = preset_labels.iter().map(String::as_str).collect();
        let resource_preset_row = adw::ComboRow::builder()
            .title("服务版本预设")
            .subtitle("按火山控制台开通的服务选择 2.0 或 1.0，选择后自动填入 Resource ID")
            .model(&gtk4::StringList::new(&preset_refs))
            .build();

        let resource_id_row = adw::EntryRow::builder()
            .title("Resource ID（默认 2.0 小时版 volc.seedasr.sauc.duration）")
            .build();

        doubao_group.add(&app_key_row);
        doubao_group.add(&access_key_row);
        doubao_group.add(&api_key_row);
        doubao_group.add(&resource_preset_row);
        doubao_group.add(&resource_id_row);
        content.append(&doubao_group);

        let test_status_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .visible(false)
            .margin_start(6)
            .margin_end(6)
            .css_classes(["caption", "dim-label"])
            .build();
        content.append(&test_status_label);

        let save_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .halign(gtk4::Align::End)
            .spacing(10)
            .build();
        let test_btn = gtk4::Button::builder()
            .label("测试连接")
            .css_classes(["pill"])
            .build();
        let save_btn = gtk4::Button::builder()
            .label("保存配置")
            .css_classes(["suggested-action", "pill"])
            .build();
        save_row.append(&test_btn);
        save_row.append(&save_btn);
        content.append(&save_row);

        let clamp = adw::Clamp::builder()
            .maximum_size(820)
            .child(&content)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        root.append(&scroller);

        let page = Rc::new(Self {
            root,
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
            enabled_row,
            auto_submit_row,
            capsule_enabled_row,
            capsule_pos_row,
            autostart_row,
            notify_error_row,
            hotkey_value,
            hotkey_label,
            mode_row,
            device_row,
            device_list,
            custom_device_row,
            gain_row,
            stop_delay_row,
            enable_ddc_row,
            tidy_text_row,
            recent_context_row,
            context_prompt_view,
            hotwords_view,
            hotwords_count_label,
            app_key_row,
            access_key_row,
            api_key_row,
            resource_preset_row,
            resource_id_row,
            test_btn,
            test_status_label,
            suppress_signals: Rc::new(Cell::new(false)),
            countdown_deadline: Rc::new(Cell::new(None)),
            countdown_source: Rc::new(RefCell::new(None)),
            state: state.clone(),
            recorder_factory,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        // Populate initial UI from AppState.
        page.apply_config_to_widgets(&state.current_config());
        page.update_status(&state.current_status());
        page.update_partial_text(&state.current_partial_text());
        page.update_stats(*state.stats_rx().borrow());
        page.refresh_devices(false);

        // Save button click handler.
        {
            let p = page.clone();
            save_btn.connect_clicked(move |_| {
                p.persist_form(true);
            });
        }

        // Live hotwords counter on text edits.
        {
            let p = page.clone();
            page.hotwords_view.buffer().connect_changed(move |_| {
                p.refresh_hotwords_count();
            });
        }

        // Clear recent dialog_ctx transcription memory.
        {
            let p = page.clone();
            clear_ctx_btn.connect_clicked(move |_| {
                p.state.clear_recent_transcriptions();
                p.toast_overlay
                    .add_toast(adw::Toast::new("已清空本次对话上文记忆"));
            });
        }

        // Restore default Vibe Coding context prompt and save immediately.
        {
            let p = page.clone();
            reset_ctx_btn.connect_clicked(move |_| {
                p.context_prompt_view
                    .buffer()
                    .set_text(DEFAULT_VIBE_CODING_CONTEXT);
                p.persist_form_with_toast(Some("已恢复 Vibe Coding 默认领域提示并生效".to_string()));
            });
        }

        // One-click merge curated Vibe Coding hotwords pack and save immediately.
        {
            let p = page.clone();
            vibe_preset_btn.connect_clicked(move |_| {
                let current = text_view_content(&p.hotwords_view);
                let (merged, added) = merge_hotwords_text(&current, VIBE_CODING_HOTWORDS);
                let total = parse_hotwords_text(&merged).len();
                p.hotwords_view.buffer().set_text(&merged);
                p.refresh_hotwords_count();
                let toast = if added > 0 {
                    format!("已新增 {added} 个 Vibe Coding 热词（共 {total} 词）并生效")
                } else {
                    format!("Vibe Coding 词库已在当前热词中（共 {total} 词）")
                };
                p.persist_form_with_toast(Some(toast));
            });
        }

        // Normalize / deduplicate hotwords buffer.
        {
            let p = page.clone();
            normalize_hw_btn.connect_clicked(move |_| {
                let words = parse_hotwords_text(&text_view_content(&p.hotwords_view));
                let formatted = format_hotwords_multiline(&words);
                p.hotwords_view.buffer().set_text(&formatted);
                p.refresh_hotwords_count();
                p.persist_form_with_toast(Some(format!(
                    "已去重整理热词词库（共 {} 词）并生效",
                    words.len()
                )));
            });
        }

        // Import hotwords from .txt file (additive merge + immediate save).
        {
            let p = page.clone();
            let win_ref = parent_window.clone();
            import_hw_btn.connect_clicked(move |_| {
                trigger_hotwords_import(&p, &win_ref);
            });
        }

        // Export hotwords to .txt file (one term per line).
        {
            let p = page.clone();
            let win_ref = parent_window.clone();
            export_hw_btn.connect_clicked(move |_| {
                trigger_hotwords_export(&p, &win_ref);
            });
        }

        // Connection test button click handler (tests current form inputs live without requiring save).
        {
            let p = page.clone();
            page.test_btn.connect_clicked(move |_| {
                p.run_connection_test();
            });
        }

        // Doubao Resource ID preset selector <-> text row synchronization.
        {
            let p = page.clone();
            page.resource_preset_row
                .connect_selected_notify(move |combo| {
                    if p.suppress_signals.get() {
                        return;
                    }
                    let idx = combo.selected() as usize;
                    if let Some((preset_id, _)) = DOUBAO_RESOURCE_PRESETS.get(idx) {
                        p.suppress_signals.set(true);
                        p.resource_id_row.set_text(preset_id);
                        p.suppress_signals.set(false);
                    }
                });
        }
        {
            let p = page.clone();
            page.resource_id_row.connect_changed(move |entry| {
                if p.suppress_signals.get() {
                    return;
                }
                let matched = doubao_resource_preset_index(&entry.text());
                if p.resource_preset_row.selected() != matched {
                    p.suppress_signals.set(true);
                    p.resource_preset_row.set_selected(matched);
                    p.suppress_signals.set(false);
                }
            });
        }

        // Quick toggles auto-save (guarded by suppress_signals so external reloads don't loop).
        for switch in [
            &page.enabled_row,
            &page.auto_submit_row,
            &page.capsule_enabled_row,
            &page.autostart_row,
            &page.notify_error_row,
            &page.enable_ddc_row,
            &page.tidy_text_row,
        ] {
            let p = page.clone();
            switch.connect_active_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_form(false);
                }
            });
        }

        {
            let p = page.clone();
            page.capsule_pos_row.connect_selected_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_form(false);
                }
            });
        }

        {
            let p = page.clone();
            page.mode_row.connect_selected_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_form(false);
                }
            });
        }

        // Selecting a detected device populates custom_device_row.
        {
            let p = page.clone();
            page.device_row.connect_selected_notify(move |combo| {
                if p.suppress_signals.get() {
                    return;
                }
                let idx = combo.selected() as usize;
                let dev = p
                    .device_list
                    .borrow()
                    .get(idx)
                    .cloned()
                    .unwrap_or_default();
                p.suppress_signals.set(true);
                p.custom_device_row.set_text(&dev);
                p.suppress_signals.set(false);
            });
        }

        // Refresh devices asynchronously.
        {
            let p = page.clone();
            refresh_dev_btn.connect_clicked(move |_| {
                p.refresh_devices(true);
            });
        }

        // Hotkey capture modal dialog.
        {
            let p = page.clone();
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
        let trimmed = text.trim();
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
        let form = VoiceDoubaoForm::from_config(cfg);
        self.suppress_signals.set(true);

        self.enabled_row.set_active(form.enabled);
        self.auto_submit_row.set_active(form.auto_submit);
        self.capsule_enabled_row.set_active(form.capsule_enabled);
        self.capsule_pos_row
            .set_selected(if form.capsule_position == "top-center" {
                1
            } else {
                0
            });
        self.autostart_row.set_active(form.autostart);
        self.notify_error_row.set_active(form.notify_on_error);

        *self.hotkey_value.borrow_mut() = form.push_to_talk.clone();
        self.hotkey_label.set_text(&form.push_to_talk);

        self.mode_row
            .set_selected(if form.mode == "hold" { 1 } else { 0 });

        let dev_idx = self
            .device_list
            .borrow()
            .iter()
            .position(|d| d == &form.device)
            .unwrap_or(0);
        self.device_row.set_selected(dev_idx as u32);
        self.custom_device_row.set_text(&form.device);

        self.gain_row.set_value(f64::from(form.gain));
        self.stop_delay_row.set_value(f64::from(form.stop_delay_ms));

        self.enable_ddc_row.set_active(form.enable_ddc);
        self.tidy_text_row.set_active(form.tidy_text);
        self.recent_context_row
            .set_value(f64::from(form.recent_context_turns));
        self.context_prompt_view
            .buffer()
            .set_text(&form.context_prompt);
        self.hotwords_view.buffer().set_text(&form.hotwords_text);
        self.refresh_hotwords_count();

        self.app_key_row.set_text(&form.app_key);
        self.access_key_row.set_text(&form.access_key);
        self.api_key_row.set_text(&form.api_key);
        self.resource_id_row.set_text(&form.resource_id);
        self.resource_preset_row
            .set_selected(doubao_resource_preset_index(&form.resource_id));

        self.suppress_signals.set(false);
    }

    fn refresh_hotwords_count(&self) {
        let count = parse_hotwords_text(&text_view_content(&self.hotwords_view)).len();
        self.hotwords_count_label
            .set_text(&format!("已配置 {count} / {MAX_HOTWORDS} 词"));
    }

    fn collect_form(&self) -> VoiceDoubaoForm {
        let capsule_position = if self.capsule_pos_row.selected() == 1 {
            "top-center".to_string()
        } else {
            "bottom-center".to_string()
        };
        let mode = if self.mode_row.selected() == 1 {
            "hold".to_string()
        } else {
            "toggle".to_string()
        };
        let custom_dev = self.custom_device_row.text().to_string();
        let device = if !custom_dev.trim().is_empty() {
            custom_dev
        } else {
            self.device_list
                .borrow()
                .get(self.device_row.selected() as usize)
                .cloned()
                .unwrap_or_default()
        };

        VoiceDoubaoForm {
            enabled: self.enabled_row.is_active(),
            auto_submit: self.auto_submit_row.is_active(),
            push_to_talk: self.hotkey_value.borrow().clone(),
            mode,
            device,
            gain: self.gain_row.value().round() as i32,
            stop_delay_ms: self.stop_delay_row.value().round() as i32,
            hotwords_text: text_view_content(&self.hotwords_view),
            enable_ddc: self.enable_ddc_row.is_active(),
            tidy_text: self.tidy_text_row.is_active(),
            context_prompt: text_view_content(&self.context_prompt_view),
            recent_context_turns: self.recent_context_row.value().round() as i32,
            capsule_enabled: self.capsule_enabled_row.is_active(),
            capsule_position,
            autostart: self.autostart_row.is_active(),
            notify_on_error: self.notify_error_row.is_active(),
            app_key: self.app_key_row.text().to_string(),
            access_key: self.access_key_row.text().to_string(),
            api_key: self.api_key_row.text().to_string(),
            resource_id: self.resource_id_row.text().to_string(),
        }
    }

    fn run_connection_test(&self) {
        let app_key = self.app_key_row.text().to_string();
        let access_key = self.access_key_row.text().to_string();
        let api_key = self.api_key_row.text().to_string();
        let resource_id = self.resource_id_row.text().to_string();

        self.test_btn.set_sensitive(false);
        self.test_btn.set_label("测试中…");
        self.test_status_label.remove_css_class("success");
        self.test_status_label.remove_css_class("error");
        self.test_status_label.add_css_class("dim-label");
        self.test_status_label
            .set_text("正在连接火山引擎豆包流式 ASR 并校验凭据与 Resource ID…");
        self.test_status_label.set_visible(true);

        let (tx, rx) = async_channel::bounded(1);
        self.tokio_handle.spawn(async move {
            let res = test_doubao_connection(&app_key, &access_key, &api_key, &resource_id)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(res).await;
        });

        let test_btn = self.test_btn.clone();
        let status_label = self.test_status_label.clone();
        let toasts = self.toast_overlay.clone();
        glib::MainContext::default().spawn_local(async move {
            let outcome = rx.recv().await;
            test_btn.set_sensitive(true);
            test_btn.set_label("测试连接");
            status_label.remove_css_class("dim-label");
            match outcome {
                Ok(Ok(report)) => {
                    status_label.remove_css_class("error");
                    status_label.add_css_class("success");
                    let log_part = report
                        .log_id
                        .as_deref()
                        .map(|id| format!("，logid={id}"))
                        .unwrap_or_default();
                    status_label.set_text(&format!(
                        "✅ 连接成功（{} ms，鉴权={}，Resource ID={}{}）",
                        report.latency_ms, report.auth_mode, report.resource_id, log_part
                    ));
                    status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new(&format!(
                        "豆包流式 ASR 连接成功（{} ms，{}）",
                        report.latency_ms, report.auth_mode
                    )));
                }
                Ok(Err(err)) => {
                    status_label.remove_css_class("success");
                    status_label.add_css_class("error");
                    status_label.set_text(&format!("❌ 连接失败：{err}"));
                    status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new("豆包连接测试失败，请查看下方诊断信息"));
                }
                Err(_) => {
                    status_label.remove_css_class("success");
                    status_label.add_css_class("error");
                    status_label.set_text("❌ 连接测试异常中止，请查看 /tmp/koe.log 获取详细信息");
                    status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new("豆包连接测试异常中止"));
                }
            }
        });
    }

    fn persist_form(self: &Rc<Self>, show_success_toast: bool) {
        let msg = if show_success_toast {
            Some("配置已加密保存".to_string())
        } else {
            None
        };
        self.persist_form_with_toast(msg);
    }

    fn persist_form_with_toast(self: &Rc<Self>, success_toast: Option<String>) {
        let form = self.collect_form();
        let autostart_enabled = form.autostart;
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
                    apply_voice_and_doubao_form(current, form)
                        .map_err(|e| format!("配置校验失败：{e}"))
                },
                Some(autostart_enabled),
            )
            .await;
            let _ = tx.send(res).await;
        });

        let toasts = self.toast_overlay.clone();
        let page_ref = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(Some(warning_msg)) => {
                        toasts.add_toast(adw::Toast::new(&warning_msg));
                    }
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

    fn refresh_devices(&self, show_toast: bool) {
        let factory = self.recorder_factory.clone();
        let (tx, rx) = async_channel::bounded(1);
        self.tokio_handle.spawn_blocking(move || {
            let res = factory.list_devices().map_err(|e| e.to_string());
            let _ = tx.send_blocking(res);
        });

        let device_list = self.device_list.clone();
        let device_row = self.device_row.clone();
        let custom_device_row = self.custom_device_row.clone();
        let suppress = self.suppress_signals.clone();
        let toasts = self.toast_overlay.clone();

        glib::MainContext::default().spawn_local(async move {
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(devs) => {
                        let current = custom_device_row.text().to_string();
                        let mut internal = vec![String::new()];
                        let mut labels = vec!["系统默认".to_string()];
                        for d in devs {
                            if !d.trim().is_empty() && !internal.contains(&d) {
                                internal.push(d.clone());
                                labels.push(d);
                            }
                        }
                        let selected_idx = internal
                            .iter()
                            .position(|d| d == &current)
                            .unwrap_or(0);
                        *device_list.borrow_mut() = internal;

                        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                        suppress.set(true);
                        device_row.set_model(Some(&gtk4::StringList::new(&label_refs)));
                        device_row.set_selected(selected_idx as u32);
                        suppress.set(false);

                        if show_toast {
                            toasts.add_toast(adw::Toast::new(&format!(
                                "已发现 {} 个音频输入设备",
                                labels.len().saturating_sub(1)
                            )));
                        }
                    }
                    Err(err) => {
                        if show_toast {
                            toasts.add_toast(adw::Toast::new(&format!("刷新设备失败：{err}")));
                        }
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

    // Keep preview, validation feedback, and apply button sensitivity in sync while editing.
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

    // Attach EventControllerKey exclusively to `capture_box` (Capture phase) so typing
    // Shift/letters/+ inside `manual_entry` can never bubble into press-to-capture.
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
                    // Do not clobber `manual_entry` while user is halfway through pressing
                    // a multi-modifier or modifier+key combo (e.g. holding Alt before Super).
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
        let p = page.clone();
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
                    p.persist_form_with_toast(Some(format!("语音热键已切换为 {canonical}")));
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
        let apply = apply_hotkey.clone();
        manual_entry.connect_activate(move |_| apply());
    }

    gtk4::prelude::GtkWindowExt::set_focus(&dialog, Some(&capture_box));
    dialog.present();
}

fn text_view_content(tv: &gtk4::TextView) -> String {
    let buf = tv.buffer();
    buf.text(&buf.start_iter(), &buf.end_iter(), false)
        .to_string()
}

fn trigger_hotwords_import(page: &Rc<VoicePage>, parent: &adw::ApplicationWindow) {
    let dialog = gtk4::FileDialog::builder()
        .title("导入热词词库 (.txt)")
        .build();
    let page_ref = Rc::clone(page);
    let toasts = page.toast_overlay.clone();
    let handle = page.tokio_handle.clone();

    dialog.open(Some(parent), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(path) = file.path() else {
            toasts.add_toast(adw::Toast::new("仅支持从本地文件系统导入热词文件"));
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        let src = path.clone();
        handle.spawn_blocking(move || {
            let read_res = std::fs::read_to_string(&src).map_err(|e| e.to_string());
            let _ = tx.send_blocking(read_res);
        });
        let page_done = Rc::clone(&page_ref);
        let toasts_done = toasts.clone();
        glib::MainContext::default().spawn_local(async move {
            match rx.recv().await {
                Ok(Ok(content)) => {
                    let current = text_view_content(&page_done.hotwords_view);
                    let (merged, added) = merge_hotwords_text(&current, &[content.as_str()]);
                    let total = parse_hotwords_text(&merged).len();
                    page_done.hotwords_view.buffer().set_text(&merged);
                    page_done.refresh_hotwords_count();
                    page_done.persist_form_with_toast(Some(format!(
                        "已导入 {added} 个新热词（共 {total} 词）并生效"
                    )));
                }
                Ok(Err(err)) => {
                    toasts_done.add_toast(adw::Toast::new(&format!("导入热词失败：{err}")));
                }
                Err(_) => {
                    toasts_done.add_toast(adw::Toast::new("导入热词任务异常中止"));
                }
            }
        });
    });
}

fn trigger_hotwords_export(page: &Rc<VoicePage>, parent: &adw::ApplicationWindow) {
    let dialog = gtk4::FileDialog::builder()
        .title("导出热词词库 (.txt)")
        .initial_name("koe-hotwords.txt")
        .build();
    let words = parse_hotwords_text(&text_view_content(&page.hotwords_view));
    let payload = if words.is_empty() {
        "# Koe hotwords dictionary (one term per line)\n".to_string()
    } else {
        format!(
            "# Koe hotwords dictionary (one term per line)\n{}\n",
            format_hotwords_multiline(&words)
        )
    };
    let toasts = page.toast_overlay.clone();
    let handle = page.tokio_handle.clone();

    dialog.save(Some(parent), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(path) = file.path() else {
            toasts.add_toast(adw::Toast::new("仅支持导出到本地文件系统路径"));
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        let dest = path.clone();
        let data = payload.clone();
        handle.spawn_blocking(move || {
            let write_res = std::fs::write(&dest, data).map_err(|e| e.to_string());
            let _ = tx.send_blocking(write_res);
        });
        let toasts_done = toasts.clone();
        glib::MainContext::default().spawn_local(async move {
            match rx.recv().await {
                Ok(Ok(())) => {
                    toasts_done.add_toast(adw::Toast::new(&format!(
                        "已导出 {} 个热词到 {}",
                        words.len(),
                        path.display()
                    )));
                }
                Ok(Err(err)) => {
                    toasts_done.add_toast(adw::Toast::new(&format!("导出热词失败：{err}")));
                }
                Err(_) => {
                    toasts_done.add_toast(adw::Toast::new("导出热词任务异常中止"));
                }
            }
        });
    });
}
