use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, AudioRecorderFactory, Config};
use gtk4::{glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc;

use crate::BackendCommand;
use crate::viewmodel::apply_audio_patch;
use crate::window::persist_config_mutation_serialized;

pub(crate) struct AudioPage {
    pub nav_page: adw::NavigationPage,
    device_row: adw::ComboRow,
    device_list: Rc<RefCell<Vec<String>>>,
    custom_device_row: adw::EntryRow,
    gain_row: adw::SpinRow,
    stop_delay_row: adw::SpinRow,
    suppress_signals: Rc<Cell<bool>>,
    last_saved_device: RefCell<String>,

    state: Arc<AppState>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
    _backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
}

impl AudioPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        recorder_factory: Arc<dyn AudioRecorderFactory>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        backend_cmd_tx: mpsc::UnboundedSender<BackendCommand>,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        // ── Input Source PreferencesGroup ────────────────────────────────
        let source_group = adw::PreferencesGroup::builder()
            .title("输入源")
            .description("选择 PipeWire / ALSA 录音麦克风，留空则自动跟随系统默认输入设备")
            .build();

        let device_list = Rc::new(RefCell::new(vec![String::new()]));
        let device_row = adw::ComboRow::builder()
            .title("输入设备")
            .subtitle("异步探测系统可用麦克风源")
            .model(&gtk4::StringList::new(&["系统默认"]))
            .build();
        let refresh_dev_btn = gtk4::Button::builder()
            .icon_name("view-refresh-symbolic")
            .valign(gtk4::Align::Center)
            .tooltip_text("刷新音频输入设备")
            .css_classes(["flat"])
            .build();
        device_row.add_suffix(&refresh_dev_btn);

        let custom_device_row = adw::EntryRow::builder()
            .title("自定义设备名称（留空使用系统默认）")
            .show_apply_button(true)
            .build();

        source_group.add(&device_row);
        source_group.add(&custom_device_row);
        content.append(&source_group);

        // ── Capture Tuning PreferencesGroup ──────────────────────────────
        let tuning_group = adw::PreferencesGroup::builder()
            .title("采集调节")
            .description("调整软件放大增益与松开热键后的尾音缓冲时长，改动即时生效")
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

        tuning_group.add(&gain_row);
        tuning_group.add(&stop_delay_row);
        content.append(&tuning_group);

        let clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&content)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();

        let header = adw::HeaderBar::new();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scroller));

        let nav_page = adw::NavigationPage::builder()
            .tag("audio")
            .title("音频采集")
            .child(&toolbar)
            .build();

        let initial_cfg = state.current_config();
        let page = Rc::new(Self {
            nav_page,
            device_row,
            device_list,
            custom_device_row,
            gain_row,
            stop_delay_row,
            suppress_signals: Rc::new(Cell::new(false)),
            last_saved_device: RefCell::new(initial_cfg.voice.device.clone()),
            state,
            recorder_factory,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
            _backend_cmd_tx: backend_cmd_tx,
        });

        page.apply_config_to_widgets(&initial_cfg);
        page.refresh_devices(false);

        // Selecting a detected device updates custom_device_row and persists immediately.
        {
            let p = Rc::clone(&page);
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
                p.persist_audio(None);
            });
        }

        // Custom device explicit apply button / Enter.
        {
            let p = Rc::clone(&page);
            page.custom_device_row.connect_apply(move |_| {
                if p.suppress_signals.get() {
                    return;
                }
                p.persist_audio(Some("音频输入设备已保存并生效".to_string()));
            });
        }

        // Refresh PipeWire / ALSA devices asynchronously.
        {
            let p = Rc::clone(&page);
            refresh_dev_btn.connect_clicked(move |_| {
                p.refresh_devices(true);
            });
        }

        // Gain & stop delay auto-save on value change.
        {
            let p = Rc::clone(&page);
            page.gain_row.connect_value_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_audio(None);
                }
            });
        }
        {
            let p = Rc::clone(&page);
            page.stop_delay_row.connect_value_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_audio(None);
                }
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.suppress_signals.set(true);

        let dev_idx = self
            .device_list
            .borrow()
            .iter()
            .position(|d| d == &cfg.voice.device)
            .unwrap_or(0);
        self.device_row.set_selected(dev_idx as u32);

        if *self.last_saved_device.borrow() != cfg.voice.device
            || self.custom_device_row.text().is_empty() && !cfg.voice.device.is_empty()
        {
            self.custom_device_row.set_text(&cfg.voice.device);
            *self.last_saved_device.borrow_mut() = cfg.voice.device.clone();
        } else if self.custom_device_row.text().as_str() != cfg.voice.device
            && *self.last_saved_device.borrow() == cfg.voice.device
        {
            // Preserve unsaved text the user is currently typing in custom_device_row.
        } else {
            self.custom_device_row.set_text(&cfg.voice.device);
        }

        let gain = f64::from(cfg.voice.gain.clamp(0, 10));
        if (self.gain_row.value() - gain).abs() > f64::EPSILON {
            self.gain_row.set_value(gain);
        }
        let delay = f64::from(cfg.voice.stop_delay_ms.clamp(0, 5000));
        if (self.stop_delay_row.value() - delay).abs() > f64::EPSILON {
            self.stop_delay_row.set_value(delay);
        }

        self.suppress_signals.set(false);
    }

    fn persist_audio(self: &Rc<Self>, success_toast: Option<String>) {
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
        let gain = self.gain_row.value().round() as i32;
        let stop_delay_ms = self.stop_delay_row.value().round() as i32;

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
                move |current| Ok(apply_audio_patch(current, &device, gain, stop_delay_ms)),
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
}
