use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_asr::doubao::{DOUBAO_RESOURCE_PRESETS, test_doubao_connection};
use ata_core::{AppState, Config};
use gtk4::{glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::viewmodel::{VoiceDoubaoForm, apply_doubao_patch, doubao_resource_preset_index};
use crate::window::persist_config_mutation_serialized;

type DoubaoSnapshot = (String, String, String, String);

pub(crate) struct DoubaoPage {
    pub nav_page: adw::NavigationPage,
    app_key_row: adw::PasswordEntryRow,
    access_key_row: adw::PasswordEntryRow,
    api_key_row: adw::PasswordEntryRow,
    resource_preset_row: adw::ComboRow,
    resource_id_row: adw::EntryRow,
    test_btn: gtk4::Button,
    test_status_label: gtk4::Label,
    suppress_signals: Cell<bool>,
    last_saved: RefCell<DoubaoSnapshot>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl DoubaoPage {
    pub fn new(
        state: Arc<AppState>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let initial_cfg = state.current_config();
        let initial_form = VoiceDoubaoForm::from_config(&initial_cfg);

        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // ── Credentials PreferencesGroup ─────────────────────────────────
        let auth_group = adw::PreferencesGroup::builder()
            .title("火山引擎认证")
            .description("填写 APP ID + Access Token（勿填 Secret Key），或新版单密钥 API Key；保存时自动 AES-256-GCM 加密")
            .build();

        let app_key_row = adw::PasswordEntryRow::builder()
            .title("App Key（火山 APP ID）")
            .build();
        let access_key_row = adw::PasswordEntryRow::builder()
            .title("Access Key（火山 Access Token，勿填 Secret Key）")
            .build();
        let api_key_row = adw::PasswordEntryRow::builder()
            .title("API Key（新版控制台单密钥 X-Api-Key，可选）")
            .build();

        auth_group.add(&app_key_row);
        auth_group.add(&access_key_row);
        auth_group.add(&api_key_row);
        content.append(&auth_group);

        // ── Model & Connection PreferencesGroup ──────────────────────────
        let model_group = adw::PreferencesGroup::builder()
            .title("模型与连接")
            .description("按火山控制台开通的服务选择 2.0 或 1.0，选择预设后自动填入 Resource ID")
            .build();

        let mut preset_labels: Vec<String> = DOUBAO_RESOURCE_PRESETS
            .iter()
            .map(|(id, label)| format!("{label} — {id}"))
            .collect();
        preset_labels.push("自定义 Resource ID".to_string());
        let preset_refs: Vec<&str> = preset_labels.iter().map(String::as_str).collect();
        let resource_preset_row = adw::ComboRow::builder()
            .title("服务版本预设")
            .model(&gtk4::StringList::new(&preset_refs))
            .build();

        let resource_id_row = adw::EntryRow::builder()
            .title("Resource ID（默认 2.0 小时版 volc.seedasr.sauc.duration）")
            .build();

        model_group.add(&resource_preset_row);
        model_group.add(&resource_id_row);
        content.append(&model_group);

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
            .label("保存配置")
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
            .title("豆包 ASR")
            .child(&toolbar)
            .build();

        let initial_snap = (
            initial_form.app_key.clone(),
            initial_form.access_key.clone(),
            initial_form.api_key.clone(),
            initial_form.resource_id.clone(),
        );

        let page = Rc::new(Self {
            nav_page,
            app_key_row,
            access_key_row,
            api_key_row,
            resource_preset_row,
            resource_id_row,
            test_btn,
            test_status_label,
            suppress_signals: Cell::new(false),
            last_saved: RefCell::new(initial_snap),
            state,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        page.force_apply_widgets(&initial_form);

        // Doubao Resource ID preset selector <-> text row synchronization.
        {
            let p = Rc::clone(&page);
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
            let p = Rc::clone(&page);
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

        {
            let p = Rc::clone(&page);
            page.test_btn.connect_clicked(move |_| {
                p.run_connection_test();
            });
        }
        {
            let p = Rc::clone(&page);
            save_btn.connect_clicked(move |_| {
                p.persist_doubao();
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        let form = VoiceDoubaoForm::from_config(cfg);
        let next_snap = (
            form.app_key.clone(),
            form.access_key.clone(),
            form.api_key.clone(),
            form.resource_id.clone(),
        );
        // Skip overwriting credentials when unrelated pages broadcast a config update.
        if *self.last_saved.borrow() == next_snap {
            return;
        }
        *self.last_saved.borrow_mut() = next_snap;
        self.force_apply_widgets(&form);
    }

    fn force_apply_widgets(&self, form: &VoiceDoubaoForm) {
        self.suppress_signals.set(true);
        self.app_key_row.set_text(&form.app_key);
        self.access_key_row.set_text(&form.access_key);
        self.api_key_row.set_text(&form.api_key);
        self.resource_id_row.set_text(&form.resource_id);
        self.resource_preset_row
            .set_selected(doubao_resource_preset_index(&form.resource_id));
        self.suppress_signals.set(false);
    }

    fn persist_doubao(self: &Rc<Self>) {
        let app_key = self.app_key_row.text().to_string();
        let access_key = self.access_key_row.text().to_string();
        let api_key = self.api_key_row.text().to_string();
        let resource_id = self.resource_id_row.text().to_string();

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
                    Ok(apply_doubao_patch(
                        current,
                        &app_key,
                        &access_key,
                        &api_key,
                        &resource_id,
                    ))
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
                    Ok(None) => toasts.add_toast(adw::Toast::new("豆包 ASR 配置已加密保存")),
                    Err(err) => {
                        let form = VoiceDoubaoForm::from_config(&page_ref.state.current_config());
                        page_ref.force_apply_widgets(&form);
                        toasts.add_toast(adw::Toast::new(&err));
                    }
                }
            }
        });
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
                        "连接成功（{} ms，鉴权={}，Resource ID={}{}）",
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
                    status_label.set_text(&format!("连接失败：{err}"));
                    status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new("豆包连接测试失败，请查看下方诊断信息"));
                }
                Err(_) => {
                    status_label.remove_css_class("success");
                    status_label.add_css_class("error");
                    status_label.set_text("连接测试异常中止，请查看 /tmp/koe.log 获取详细信息");
                    status_label.set_visible(true);
                    toasts.add_toast(adw::Toast::new("豆包连接测试异常中止"));
                }
            }
        });
    }
}
