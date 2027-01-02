use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_asr::doubao::DOUBAO_RESOURCE_PRESETS;
use ata_asr::xfyun::{XFYUN_IAT_DEFAULT_URL, XFYUN_SPARK_DEFAULT_URL};
use ata_asr::{BuiltinAsrRegistry, test_provider_connection};
use ata_core::{AppState, AsrProviderConfig, AsrRegistry, Config, ProviderMeta};
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::viewmodel::{
    ASR_PROVIDER_ORDER, AsrEngineForm, DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS,
    MAX_CUSTOM_COMMAND_TIMEOUT_MS, MIN_CUSTOM_COMMAND_TIMEOUT_MS, apply_asr_provider_patch,
    backup_combo_index, doubao_resource_preset_index, provider_combo_label,
    resolve_backup_provider_for_save,
};
use crate::window::persist_config_mutation_serialized;

const XFYUN_DOMAIN_OPTIONS: &[(&str, &str)] = &[
    ("iat", "日常用语 (iat)"),
    ("medical", "医疗 (medical)"),
    ("gov-seat-assistant", "政务坐席 (gov-seat-assistant)"),
    ("seat-assistant", "金融坐席 (seat-assistant)"),
    ("gov-ansys", "政务分析 (gov-ansys)"),
    ("gov-nav", "政务导航 (gov-nav)"),
    ("fin-nav", "金融导航 (fin-nav)"),
    ("fin-ansys", "金融分析 (fin-ansys)"),
];

fn provider_index_of(provider_type: &str) -> u32 {
    ASR_PROVIDER_ORDER
        .iter()
        .position(|&p| p == provider_type.trim())
        .unwrap_or(0) as u32
}

fn domain_combo_index(domain: &str) -> u32 {
    let trimmed = domain.trim();
    XFYUN_DOMAIN_OPTIONS
        .iter()
        .position(|(code, _)| *code == trimmed)
        .unwrap_or(0) as u32
}

fn text_view_content(tv: &gtk4::TextView) -> String {
    let buf = tv.buffer();
    buf.text(&buf.start_iter(), &buf.end_iter(), false)
        .to_string()
}

pub(crate) struct AsrPage {
    pub nav_page: adw::NavigationPage,
    metas: BTreeMap<String, ProviderMeta>,

    // Group 1: 当前语音引擎
    primary_combo: adw::ComboRow,
    info_row: adw::ActionRow,
    console_btn: gtk4::Button,
    backup_combo: adw::ComboRow,

    // Group 2: 认证与连接
    auth_group: adw::PreferencesGroup,
    // Doubao fields
    doubao_app_key_row: adw::PasswordEntryRow,
    doubao_access_key_row: adw::PasswordEntryRow,
    doubao_api_key_row: adw::PasswordEntryRow,
    doubao_preset_row: adw::ComboRow,
    doubao_resource_id_row: adw::EntryRow,
    // iFlytek fields
    xfyun_app_id_row: adw::EntryRow,
    xfyun_api_key_row: adw::PasswordEntryRow,
    xfyun_api_secret_row: adw::PasswordEntryRow,
    xfyun_domain_row: adw::ComboRow,
    xfyun_accent_row: adw::EntryRow,
    xfyun_dwa_row: adw::ComboRow,
    xfyun_url_row: adw::EntryRow,
    // Custom command plugin fields
    cc_command_row: adw::EntryRow,
    cc_mode_row: adw::ComboRow,
    cc_api_key_row: adw::PasswordEntryRow,
    cc_timeout_row: adw::SpinRow,
    cc_extra_env_row: adw::PreferencesRow,
    cc_extra_env_view: gtk4::TextView,
    cc_doc_row: adw::ActionRow,
    // Token HTTP/WS provider fields
    token_api_key_row: adw::PasswordEntryRow,
    token_model_row: adw::EntryRow,
    token_url_row: adw::EntryRow,
    token_strip_diar_row: adw::SwitchRow,
    token_allow_empty_key_row: adw::SwitchRow,
    token_auth_header_row: adw::EntryRow,
    token_no_auth_prefix_row: adw::SwitchRow,
    token_auth_prefix_row: adw::EntryRow,

    // Actions
    test_btn: gtk4::Button,
    save_btn: gtk4::Button,
    test_status_label: gtk4::Label,

    suppress_signals: Cell<bool>,
    test_gen: Cell<u64>,
    backup_combo_changed: Cell<bool>,
    current_provider: RefCell<String>,
    current_console_url: RefCell<String>,
    last_saved_provider: RefCell<AsrProviderConfig>,
    last_saved_backup: RefCell<String>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    parent_window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl AsrPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let metas = BuiltinAsrRegistry::new().all_meta();
        let initial_cfg = state.current_config();
        let initial_provider = initial_cfg
            .resolve_active_asr_provider()
            .map(|p| p.provider_type)
            .filter(|t| ASR_PROVIDER_ORDER.contains(&t.as_str()))
            .unwrap_or_else(|| "doubao".to_string());
        let initial_form = AsrEngineForm::from_config(&initial_cfg, &initial_provider);

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // ── Group 1: 当前语音引擎 ────────────────────────────────────────
        let engine_group = adw::PreferencesGroup::builder()
            .title("当前语音引擎")
            .description("支持 16 种内置引擎（实时流式、国内/国际云端、本地离线与外部插件）")
            .build();

        let provider_labels: Vec<String> = ASR_PROVIDER_ORDER
            .iter()
            .map(|&ptype| {
                metas
                    .get(ptype)
                    .map(provider_combo_label)
                    .unwrap_or_else(|| ptype.to_string())
            })
            .collect();
        let provider_refs: Vec<&str> = provider_labels.iter().map(String::as_str).collect();
        let primary_combo = adw::ComboRow::builder()
            .title("主语音引擎")
            .model(&gtk4::StringList::new(&provider_refs))
            .build();

        let info_row = adw::ActionRow::builder()
            .title("引擎信息")
            .use_markup(false)
            .build();
        let console_btn = gtk4::Button::builder()
            .label("获取密钥")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .tooltip_text("在浏览器中打开该引擎的官方控制台")
            .visible(false)
            .build();
        info_row.add_suffix(&console_btn);

        let mut backup_labels = Vec::with_capacity(provider_labels.len() + 1);
        backup_labels.push("关闭（不启用）".to_string());
        backup_labels.extend(provider_labels.iter().cloned());
        let backup_refs: Vec<&str> = backup_labels.iter().map(String::as_str).collect();
        let backup_combo = adw::ComboRow::builder()
            .title("备用故障转移引擎")
            .subtitle("主引擎断网、超时或报错时，自动用已录音频无缝切换到备用引擎")
            .model(&gtk4::StringList::new(&backup_refs))
            .build();

        engine_group.add(&primary_combo);
        engine_group.add(&info_row);
        engine_group.add(&backup_combo);
        content.append(&engine_group);

        // ── Group 2: 认证与连接 ──────────────────────────────────────────
        let auth_group = adw::PreferencesGroup::builder()
            .title("认证与连接")
            .description("保存时敏感凭据自动使用 AES-256-GCM 加密；切换主引擎不会覆盖其他引擎已保存的密钥")
            .build();

        // Doubao rows
        let doubao_app_key_row = adw::PasswordEntryRow::builder()
            .title("App Key（火山 APP ID）")
            .build();
        let doubao_access_key_row = adw::PasswordEntryRow::builder()
            .title("Access Key（火山 Access Token，勿填 Secret Key）")
            .build();
        let doubao_api_key_row = adw::PasswordEntryRow::builder()
            .title("API Key（新版控制台单密钥 X-Api-Key，可选）")
            .build();
        let mut preset_labels: Vec<String> = DOUBAO_RESOURCE_PRESETS
            .iter()
            .map(|(id, label)| format!("{label} — {id}"))
            .collect();
        preset_labels.push("自定义 Resource ID".to_string());
        let preset_refs: Vec<&str> = preset_labels.iter().map(String::as_str).collect();
        let doubao_preset_row = adw::ComboRow::builder()
            .title("服务版本预设")
            .model(&gtk4::StringList::new(&preset_refs))
            .build();
        let doubao_resource_id_row = adw::EntryRow::builder()
            .title("Resource ID（默认 2.0 小时版 volc.seedasr.sauc.duration）")
            .build();

        // iFlytek rows
        let xfyun_app_id_row = adw::EntryRow::builder().title("App ID").build();
        let xfyun_api_key_row = adw::PasswordEntryRow::builder().title("API Key").build();
        let xfyun_api_secret_row = adw::PasswordEntryRow::builder()
            .title("API Secret（用于 HMAC-SHA256 签名）")
            .build();
        let domain_labels: Vec<&str> = XFYUN_DOMAIN_OPTIONS.iter().map(|(_, l)| *l).collect();
        let xfyun_domain_row = adw::ComboRow::builder()
            .title("应用领域（domain）")
            .model(&gtk4::StringList::new(&domain_labels))
            .build();
        let xfyun_accent_row = adw::EntryRow::builder()
            .title("方言（accent，默认 mandarin）")
            .build();
        let xfyun_dwa_row = adw::ComboRow::builder()
            .title("动态修正（dwa）")
            .model(&gtk4::StringList::new(&["关闭", "wpgs 开启"]))
            .build();
        let xfyun_url_row = adw::EntryRow::builder()
            .title("自定义 WebSocket 地址（可选，留空使用官方默认）")
            .build();

        // Custom command plugin rows
        let cc_command_row = adw::EntryRow::builder()
            .title("执行命令（支持引号与 {wav} 占位符，直接 exec 不经 shell）")
            .build();
        let cc_mode_row = adw::ComboRow::builder()
            .title("运行模式")
            .model(&gtk4::StringList::new(&[
                "WAV 文件模式（简单）",
                "实时 PCM 流模式",
            ]))
            .build();
        let cc_api_key_row = adw::PasswordEntryRow::builder()
            .title("插件 API Key（可选，通过 KOE_ASR_API_KEY 传入）")
            .build();
        let cc_timeout_row = adw::SpinRow::builder()
            .title("超时时间（ms）")
            .subtitle("允许范围 3000–120000，默认 30000")
            .adjustment(&gtk4::Adjustment::new(
                DEFAULT_CUSTOM_COMMAND_TIMEOUT_MS as f64,
                MIN_CUSTOM_COMMAND_TIMEOUT_MS as f64,
                MAX_CUSTOM_COMMAND_TIMEOUT_MS as f64,
                1000.0,
                5000.0,
                0.0,
            ))
            .digits(0)
            .build();

        let cc_extra_env_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::None)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .css_classes(["monospace"])
            .build();
        let cc_extra_env_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .min_content_height(92)
            .max_content_height(180)
            .css_classes(["card"])
            .child(&cc_extra_env_view)
            .build();
        let cc_extra_env_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        cc_extra_env_box.append(
            &gtk4::Label::builder()
                .label("附加环境变量（KEY=VALUE，每行一条，支持 # 注释，保存时加密）")
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
        cc_extra_env_box.append(&cc_extra_env_scroll);
        let cc_extra_env_row = adw::PreferencesRow::builder()
            .activatable(false)
            .focusable(false)
            .child(&cc_extra_env_box)
            .build();

        let cc_doc_row = adw::ActionRow::builder()
            .title("协议规范：Koe External ASR Protocol v1")
            .subtitle("详见 docs/CUSTOM_ASR_PROTOCOL.md（含 Python 3 与 Bash 最小插件模板）")
            .use_markup(false)
            .build();

        // Token HTTP/WS provider rows
        let token_api_key_row = adw::PasswordEntryRow::builder().title("API Key").build();
        let token_model_row = adw::EntryRow::builder().title("模型名").build();
        let token_url_row = adw::EntryRow::builder()
            .title("接口地址（Base URL）")
            .build();
        let token_strip_diar_row = adw::SwitchRow::builder()
            .title("自动清理说话人与时间戳标记")
            .subtitle("去除 [S01]、[0.11] 等转写标记，保留代码方括号")
            .build();
        let token_allow_empty_key_row = adw::SwitchRow::builder()
            .title("允许非回环地址留空 API Key")
            .subtitle("仅在无鉴权的内网兼容网关下开启")
            .build();
        let token_auth_header_row = adw::EntryRow::builder()
            .title("自定义认证头（可选，留空使用 Authorization）")
            .build();
        let token_no_auth_prefix_row = adw::SwitchRow::builder()
            .title("认证头无前缀（纯密钥）")
            .subtitle("开启后直接发送原始 API Key，不附加 Bearer ")
            .build();
        let token_auth_prefix_row = adw::EntryRow::builder()
            .title("认证头前缀（留空使用默认 Bearer ）")
            .build();

        // Add all rows once and toggle visibility per active provider type.
        for widget in [
            doubao_app_key_row.upcast_ref::<gtk4::Widget>(),
            doubao_access_key_row.upcast_ref(),
            doubao_api_key_row.upcast_ref(),
            doubao_preset_row.upcast_ref(),
            doubao_resource_id_row.upcast_ref(),
            xfyun_app_id_row.upcast_ref(),
            xfyun_api_key_row.upcast_ref(),
            xfyun_api_secret_row.upcast_ref(),
            xfyun_domain_row.upcast_ref(),
            xfyun_accent_row.upcast_ref(),
            xfyun_dwa_row.upcast_ref(),
            xfyun_url_row.upcast_ref(),
            cc_command_row.upcast_ref(),
            cc_mode_row.upcast_ref(),
            cc_api_key_row.upcast_ref(),
            cc_timeout_row.upcast_ref(),
            cc_extra_env_row.upcast_ref(),
            cc_doc_row.upcast_ref(),
            token_api_key_row.upcast_ref(),
            token_model_row.upcast_ref(),
            token_url_row.upcast_ref(),
            token_strip_diar_row.upcast_ref(),
            token_allow_empty_key_row.upcast_ref(),
            token_auth_header_row.upcast_ref(),
            token_no_auth_prefix_row.upcast_ref(),
            token_auth_prefix_row.upcast_ref(),
        ] {
            auth_group.add(widget);
        }
        content.append(&auth_group);

        // ── Bottom Status & Actions ──────────────────────────────────────
        let test_status_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .visible(false)
            .margin_start(4)
            .margin_end(4)
            .css_classes(["caption", "dim-label"])
            .build();
        content.append(&test_status_label);

        let action_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .halign(gtk4::Align::End)
            .spacing(10)
            .build();
        let test_btn = gtk4::Button::builder()
            .label("测试连接")
            .css_classes(["pill"])
            .build();
        let save_btn = gtk4::Button::builder()
            .label("保存并设为当前引擎")
            .css_classes(["suggested-action", "pill"])
            .build();
        action_row.append(&test_btn);
        action_row.append(&save_btn);
        content.append(&action_row);

        let clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&content)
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
            .tag("doubao")
            .title("语音引擎")
            .child(&toolbar)
            .build();

        let page = Rc::new(Self {
            nav_page,
            metas,
            primary_combo,
            info_row,
            console_btn,
            backup_combo,
            auth_group,
            doubao_app_key_row,
            doubao_access_key_row,
            doubao_api_key_row,
            doubao_preset_row,
            doubao_resource_id_row,
            xfyun_app_id_row,
            xfyun_api_key_row,
            xfyun_api_secret_row,
            xfyun_domain_row,
            xfyun_accent_row,
            xfyun_dwa_row,
            xfyun_url_row,
            cc_command_row,
            cc_mode_row,
            cc_api_key_row,
            cc_timeout_row,
            cc_extra_env_row,
            cc_extra_env_view,
            cc_doc_row,
            token_api_key_row,
            token_model_row,
            token_url_row,
            token_strip_diar_row,
            token_allow_empty_key_row,
            token_auth_header_row,
            token_no_auth_prefix_row,
            token_auth_prefix_row,
            test_btn,
            save_btn,
            test_status_label,
            suppress_signals: Cell::new(false),
            test_gen: Cell::new(0),
            backup_combo_changed: Cell::new(false),
            current_provider: RefCell::new(initial_provider.clone()),
            current_console_url: RefCell::new(String::new()),
            last_saved_provider: RefCell::new(initial_form.to_provider_config()),
            last_saved_backup: RefCell::new(initial_form.backup_provider.clone()),
            state,
            config_path,
            key_path,
            config_save_lock,
            parent_window,
            toast_overlay,
            tokio_handle,
        });

        page.suppress_signals.set(true);
        page.primary_combo
            .set_selected(provider_index_of(&initial_provider));
        page.backup_combo
            .set_selected(backup_combo_index(&initial_cfg, &initial_form.backup_provider));
        page.suppress_signals.set(false);
        page.hydrate_provider_form(&initial_form);

        {
            let p = Rc::clone(&page);
            page.backup_combo.connect_selected_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.backup_combo_changed.set(true);
                }
            });
        }

        // Switching primary engine hydrates that provider's saved secrets without wiping others.
        {
            let p = Rc::clone(&page);
            page.primary_combo.connect_selected_notify(move |combo| {
                if p.suppress_signals.get() {
                    return;
                }
                let selected_type = ASR_PROVIDER_ORDER
                    .get(combo.selected() as usize)
                    .copied()
                    .unwrap_or("doubao");
                let form = AsrEngineForm::from_config(&p.state.current_config(), selected_type);
                *p.current_provider.borrow_mut() = selected_type.to_string();
                *p.last_saved_provider.borrow_mut() = form.to_provider_config();
                p.test_gen.set(p.test_gen.get().wrapping_add(1));
                p.test_btn.set_sensitive(true);
                p.test_btn.set_label("测试连接");
                p.test_status_label.set_visible(false);
                p.hydrate_provider_form(&form);
            });
        }

        // Open provider console URL via UriLauncher.
        {
            let p = Rc::clone(&page);
            page.console_btn.connect_clicked(move |_| {
                let url = p.current_console_url.borrow().clone();
                if url.starts_with("https://") {
                    let launcher = gtk4::UriLauncher::new(&url);
                    launcher.launch(Some(&p.parent_window), gio::Cancellable::NONE, |_| {});
                }
            });
        }

        // Doubao Resource ID preset selector <-> text row sync.
        {
            let p = Rc::clone(&page);
            page.doubao_preset_row
                .connect_selected_notify(move |combo| {
                    if p.suppress_signals.get() {
                        return;
                    }
                    let idx = combo.selected() as usize;
                    if let Some((preset_id, _)) = DOUBAO_RESOURCE_PRESETS.get(idx) {
                        p.suppress_signals.set(true);
                        p.doubao_resource_id_row.set_text(preset_id);
                        p.suppress_signals.set(false);
                    }
                });
        }
        {
            let p = Rc::clone(&page);
            page.doubao_resource_id_row.connect_changed(move |entry| {
                if p.suppress_signals.get() {
                    return;
                }
                let matched = doubao_resource_preset_index(&entry.text());
                if p.doubao_preset_row.selected() != matched {
                    p.suppress_signals.set(true);
                    p.doubao_preset_row.set_selected(matched);
                    p.suppress_signals.set(false);
                }
            });
        }

        // Keep auth_prefix entry sensitivity synced with the "no prefix" switch.
        {
            let p = Rc::clone(&page);
            page.token_no_auth_prefix_row
                .connect_active_notify(move |row| {
                    p.token_auth_prefix_row.set_sensitive(!row.is_active());
                });
        }

        {
            let p = Rc::clone(&page);
            page.test_btn.connect_clicked(move |_| {
                p.run_connection_test();
            });
        }
        {
            let p = Rc::clone(&page);
            page.save_btn.connect_clicked(move |_| {
                p.persist_asr();
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        let selected_type = self.current_provider.borrow().clone();
        let form = AsrEngineForm::from_config(cfg, &selected_type);

        if *self.last_saved_backup.borrow() != form.backup_provider {
            *self.last_saved_backup.borrow_mut() = form.backup_provider.clone();
            self.backup_combo_changed.set(false);
            self.suppress_signals.set(true);
            self.backup_combo
                .set_selected(backup_combo_index(cfg, &form.backup_provider));
            self.suppress_signals.set(false);
        }

        let next_snap = form.to_provider_config();
        // Skip overwriting unsaved form edits when unrelated pages broadcast config updates.
        if *self.last_saved_provider.borrow() == next_snap {
            return;
        }
        *self.last_saved_provider.borrow_mut() = next_snap;
        self.hydrate_provider_form(&form);
    }

    fn hydrate_provider_form(&self, form: &AsrEngineForm) {
        let ptype = form.provider_type.as_str();
        let meta = self.metas.get(ptype);

        // Update header info row & console URL button.
        if let Some(m) = meta {
            let badge = if m.verification_badge.trim().is_empty() {
                m.display_name.as_str()
            } else {
                m.verification_badge.as_str()
            };
            self.info_row.set_title(badge);
            let mode_desc = if m.is_streaming {
                "实时流式输出，录音过程中可在原生 GNOME 胶囊中实时预览出字"
            } else {
                "录完转写（暂不支持边说边出字），结果完整稳定，支持自动故障转移"
            };
            self.info_row.set_subtitle(mode_desc);
            let url = m.console_url.trim().to_string();
            let has_url = !url.is_empty();
            *self.current_console_url.borrow_mut() = url;
            self.console_btn.set_visible(has_url);
        } else {
            self.info_row.set_title(ptype);
            self.info_row.set_subtitle("内置语音引擎");
            self.current_console_url.borrow_mut().clear();
            self.console_btn.set_visible(false);
        }

        let is_doubao = ptype == "doubao";
        let is_xfyun = matches!(ptype, "xfyun-spark" | "xfyun-iat");
        let is_xfyun_iat = ptype == "xfyun-iat";
        let is_cc = ptype == "custom-command";
        let is_token = !is_doubao && !is_xfyun && !is_cc;
        let show_strip_diar = matches!(ptype, "moss" | "openai-whisper" | "local-whisper");
        let show_custom_auth = matches!(ptype, "openai-whisper" | "local-whisper");

        let group_desc = if is_doubao {
            "填写 APP ID + Access Token（勿填 Secret Key），或新版单密钥 API Key；保存时自动 AES-256-GCM 加密"
        } else if is_xfyun {
            "填写讯飞开放平台 App ID、API Key 与 API Secret；保存时自动 AES-256-GCM 加密"
        } else if is_cc {
            "通过本地可执行文件接入任意私有或实验性语音引擎；API Key 与附加环境变量保存时加密"
        } else if ptype == "local-whisper" {
            "连接本地 whisper.cpp / faster-whisper-server / Speaches / vLLM 兼容服务；回环地址可留空 API Key"
        } else {
            "填写 API Key 并按需调整模型与接口地址；回环地址（localhost / 127.0.0.1 / [::1]）可留空 API Key"
        };
        self.auth_group.set_description(Some(group_desc));

        self.doubao_app_key_row.set_visible(is_doubao);
        self.doubao_access_key_row.set_visible(is_doubao);
        self.doubao_api_key_row.set_visible(is_doubao);
        self.doubao_preset_row.set_visible(is_doubao);
        self.doubao_resource_id_row.set_visible(is_doubao);

        self.xfyun_app_id_row.set_visible(is_xfyun);
        self.xfyun_api_key_row.set_visible(is_xfyun);
        self.xfyun_api_secret_row.set_visible(is_xfyun);
        self.xfyun_domain_row.set_visible(is_xfyun_iat);
        self.xfyun_accent_row.set_visible(is_xfyun_iat);
        self.xfyun_dwa_row.set_visible(is_xfyun);
        self.xfyun_url_row.set_visible(is_xfyun);

        self.cc_command_row.set_visible(is_cc);
        self.cc_mode_row.set_visible(is_cc);
        self.cc_api_key_row.set_visible(is_cc);
        self.cc_timeout_row.set_visible(is_cc);
        self.cc_extra_env_row.set_visible(is_cc);
        self.cc_doc_row.set_visible(is_cc);

        self.token_api_key_row.set_visible(is_token);
        self.token_model_row.set_visible(is_token);
        self.token_url_row.set_visible(is_token);
        self.token_strip_diar_row
            .set_visible(is_token && show_strip_diar);
        self.token_allow_empty_key_row
            .set_visible(is_token && show_custom_auth);
        self.token_auth_header_row
            .set_visible(is_token && show_custom_auth);
        self.token_no_auth_prefix_row
            .set_visible(is_token && show_custom_auth);
        self.token_auth_prefix_row
            .set_visible(is_token && show_custom_auth);

        self.suppress_signals.set(true);
        if is_doubao {
            self.doubao_app_key_row.set_text(&form.app_key);
            self.doubao_access_key_row.set_text(&form.access_key);
            self.doubao_api_key_row.set_text(&form.api_key);
            self.doubao_resource_id_row.set_text(&form.resource_id);
            self.doubao_preset_row
                .set_selected(doubao_resource_preset_index(&form.resource_id));
        } else if is_xfyun {
            self.xfyun_app_id_row.set_text(&form.app_id);
            self.xfyun_api_key_row.set_text(&form.api_key);
            self.xfyun_api_secret_row.set_text(&form.api_secret);
            self.xfyun_domain_row
                .set_selected(domain_combo_index(&form.domain));
            self.xfyun_accent_row.set_text(&form.accent);
            self.xfyun_dwa_row
                .set_selected(if form.dwa.trim() == "wpgs" { 1 } else { 0 });
            let default_ws = if is_xfyun_iat {
                XFYUN_IAT_DEFAULT_URL
            } else {
                XFYUN_SPARK_DEFAULT_URL
            };
            self.xfyun_url_row.set_title(&format!(
                "自定义 WebSocket 地址（可选，默认 {default_ws}）"
            ));
            self.xfyun_url_row.set_text(&form.base_url);
        } else if is_cc {
            self.cc_command_row.set_text(&form.command);
            self.cc_mode_row
                .set_selected(if form.mode.trim() == "pcm_stream" {
                    1
                } else {
                    0
                });
            self.cc_api_key_row.set_text(&form.api_key);
            self.cc_timeout_row.set_value(form.timeout_ms as f64);
            self.cc_extra_env_view.buffer().set_text(&form.extra_env);
        } else {
            self.token_api_key_row.set_title(if ptype == "local-whisper" {
                "API Key（本地回环可留空）"
            } else {
                "API Key"
            });
            self.token_api_key_row.set_text(&form.api_key);
            self.token_model_row.set_text(&form.model);
            self.token_url_row.set_text(&form.base_url);
            self.token_strip_diar_row
                .set_active(form.strip_diarization_tags);
            self.token_allow_empty_key_row
                .set_active(form.allow_empty_key);
            self.token_auth_header_row.set_text(&form.auth_header);
            match &form.auth_prefix {
                Some(prefix) if prefix.is_empty() => {
                    self.token_no_auth_prefix_row.set_active(true);
                    self.token_auth_prefix_row.set_text("");
                    self.token_auth_prefix_row.set_sensitive(false);
                }
                Some(prefix) => {
                    self.token_no_auth_prefix_row.set_active(false);
                    self.token_auth_prefix_row.set_text(prefix);
                    self.token_auth_prefix_row.set_sensitive(true);
                }
                None => {
                    self.token_no_auth_prefix_row.set_active(false);
                    self.token_auth_prefix_row.set_text("");
                    self.token_auth_prefix_row.set_sensitive(true);
                }
            }
        }
        self.suppress_signals.set(false);
    }

    fn collect_form(&self) -> AsrEngineForm {
        let ptype = self.current_provider.borrow().clone();
        let cfg = self.state.current_config();
        let mut form = AsrEngineForm::from_config(&cfg, &ptype);
        form.backup_provider = resolve_backup_provider_for_save(
            self.backup_combo.selected(),
            &cfg.voice.backup_provider,
            self.backup_combo_changed.get(),
        );

        match ptype.as_str() {
            "doubao" => {
                form.app_key = self.doubao_app_key_row.text().to_string();
                form.access_key = self.doubao_access_key_row.text().to_string();
                form.api_key = self.doubao_api_key_row.text().to_string();
                form.resource_id = self.doubao_resource_id_row.text().to_string();
            }
            "xfyun-spark" | "xfyun-iat" => {
                form.app_id = self.xfyun_app_id_row.text().to_string();
                form.api_key = self.xfyun_api_key_row.text().to_string();
                form.api_secret = self.xfyun_api_secret_row.text().to_string();
                form.dwa = if self.xfyun_dwa_row.selected() == 1 {
                    "wpgs".to_string()
                } else {
                    String::new()
                };
                form.base_url = self.xfyun_url_row.text().to_string();
                if ptype == "xfyun-iat" {
                    let dom_idx = self.xfyun_domain_row.selected() as usize;
                    form.domain = XFYUN_DOMAIN_OPTIONS
                        .get(dom_idx)
                        .map(|(code, _)| (*code).to_string())
                        .unwrap_or_else(|| "iat".to_string());
                    form.accent = self.xfyun_accent_row.text().to_string();
                }
            }
            "custom-command" => {
                form.command = self.cc_command_row.text().to_string();
                form.mode = if self.cc_mode_row.selected() == 1 {
                    "pcm_stream".to_string()
                } else {
                    "wav_file".to_string()
                };
                form.api_key = self.cc_api_key_row.text().to_string();
                form.timeout_ms = self.cc_timeout_row.value().round() as u64;
                form.extra_env = text_view_content(&self.cc_extra_env_view);
            }
            _ => {
                form.api_key = self.token_api_key_row.text().to_string();
                form.model = self.token_model_row.text().to_string();
                form.base_url = self.token_url_row.text().to_string();
                form.strip_diarization_tags = self.token_strip_diar_row.is_active();
                form.allow_empty_key = self.token_allow_empty_key_row.is_active();
                form.auth_header = self.token_auth_header_row.text().to_string();
                form.auth_prefix = if self.token_no_auth_prefix_row.is_active() {
                    Some(String::new())
                } else {
                    let raw = self.token_auth_prefix_row.text().to_string();
                    if raw.is_empty() { None } else { Some(raw) }
                };
            }
        }

        form
    }

    fn persist_asr(self: &Rc<Self>) {
        let form = self.collect_form();
        let saved_provider_type = form.provider_type.clone();
        let backup_cleared =
            !form.backup_provider.is_empty() && form.backup_provider == form.provider_type;
        let display_name = self
            .metas
            .get(&form.provider_type)
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| form.provider_type.clone());

        let state = Arc::clone(&self.state);
        let cfg_path = self.config_path.clone();
        let key_path = self.key_path.clone();
        let save_lock = Arc::clone(&self.config_save_lock);
        let (tx, rx) = async_channel::bounded(1);

        self.save_btn.set_sensitive(false);
        self.tokio_handle.spawn(async move {
            let res = persist_config_mutation_serialized(
                state,
                cfg_path,
                key_path,
                save_lock,
                move |current| apply_asr_provider_patch(current, &form),
                None,
            )
            .await;
            let _ = tx.send(res).await;
        });

        let toasts = self.toast_overlay.clone();
        let page_ref = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            page_ref.save_btn.set_sensitive(true);
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(Some(warning)) => toasts.add_toast(adw::Toast::new(&warning)),
                    Ok(None) => {
                        page_ref.backup_combo_changed.set(false);
                        if backup_cleared {
                            page_ref.suppress_signals.set(true);
                            page_ref.backup_combo.set_selected(0);
                            page_ref.suppress_signals.set(false);
                            toasts.add_toast(adw::Toast::new(&format!(
                                "已切换到 {display_name}（备用引擎与主引擎相同已自动关闭）"
                            )));
                        } else {
                            toasts.add_toast(adw::Toast::new(&format!(
                                "已加密保存并启用：{display_name}"
                            )));
                        }
                    }
                    Err(err) => {
                        let current_type = page_ref.current_provider.borrow().clone();
                        if current_type == saved_provider_type {
                            let fallback = AsrEngineForm::from_config(
                                &page_ref.state.current_config(),
                                &current_type,
                            );
                            page_ref.hydrate_provider_form(&fallback);
                        }
                        toasts.add_toast(adw::Toast::new(&err));
                    }
                }
            }
        });
    }

    fn run_connection_test(self: &Rc<Self>) {
        let form = self.collect_form();
        let provider_cfg = form.to_provider_config();
        let display_name = self
            .metas
            .get(&provider_cfg.provider_type)
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| provider_cfg.provider_type.clone());
        let captured_gen = self.test_gen.get().wrapping_add(1);
        self.test_gen.set(captured_gen);

        self.test_btn.set_sensitive(false);
        self.test_btn.set_label("测试中…");
        self.test_status_label.remove_css_class("success");
        self.test_status_label.remove_css_class("error");
        self.test_status_label.add_css_class("dim-label");
        self.test_status_label
            .set_text(&format!("正在测试 {display_name} 连接与鉴权参数…"));
        self.test_status_label.set_visible(true);

        let (tx, rx) = async_channel::bounded(1);
        self.tokio_handle.spawn(async move {
            let res = test_provider_connection(&provider_cfg)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(res).await;
        });

        let page_ref = Rc::clone(self);
        let toasts = self.toast_overlay.clone();
        glib::MainContext::default().spawn_local(async move {
            let outcome = rx.recv().await;
            if captured_gen != page_ref.test_gen.get() {
                return;
            }
            page_ref.test_btn.set_sensitive(true);
            page_ref.test_btn.set_label("测试连接");
            page_ref.test_status_label.remove_css_class("dim-label");
            match outcome {
                Ok(Ok(message)) => {
                    page_ref.test_status_label.remove_css_class("error");
                    page_ref.test_status_label.add_css_class("success");
                    page_ref.test_status_label.set_text(&message);
                    page_ref.test_status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new(&format!("{display_name}：{message}")));
                }
                Ok(Err(err)) => {
                    page_ref.test_status_label.remove_css_class("success");
                    page_ref.test_status_label.add_css_class("error");
                    page_ref.test_status_label.set_text(&format!("连接失败：{err}"));
                    page_ref.test_status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new(&format!(
                        "{display_name} 连接测试失败，请查看下方诊断信息"
                    )));
                }
                Err(_) => {
                    page_ref.test_status_label.remove_css_class("success");
                    page_ref.test_status_label.add_css_class("error");
                    page_ref
                        .test_status_label
                        .set_text("连接测试异常中止，请查看 /tmp/koe.log 获取详细信息");
                    page_ref.test_status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new("连接测试异常中止"));
                }
            }
        });
    }
}
