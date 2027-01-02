use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, AudioRecorderFactory, Config};
use gtk4::{glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::BackendCommand;
use crate::viewmodel::apply_audio_patch;
use crate::window::persist_config_mutation_serialized;

pub(crate) fn resolve_explicit_custom_device_input(raw: &str) -> String {
    raw.trim().to_string()
}

pub(crate) fn should_sync_custom_device_entry(
    last_saved: &str,
    next_cfg_device: &str,
    force_revert: bool,
) -> bool {
    force_revert || last_saved != next_cfg_device
}

pub(crate) fn build_audio_device_choices(
    probed: &[String],
    current_device: &str,
) -> (Vec<String>, Vec<String>, u32) {
    let mut vals = vec![String::new()];
    let mut labels = vec!["系统默认".to_string()];
    for dev in probed {
        let trimmed = dev.trim();
        if !trimmed.is_empty() && !vals.iter().any(|v| v == trimmed) {
            vals.push(trimmed.to_string());
            labels.push(trimmed.to_string());
        }
    }
    let current = current_device.trim();
    if !current.is_empty() && !vals.iter().any(|v| v == current) {
        vals.push(current.to_string());
        labels.push(format!("自定义：{current}"));
    }
    let selected = vals.iter().position(|v| v == current).unwrap_or(0) as u32;
    (vals, labels, selected)
}

const CHECK_PROMPT: &str = "用平常的音量说话。只在本机测音量，不保存或发送录音。";

#[derive(Default)]
struct LevelCheck {
    samples: u32,
    peak: u16,
    clipped: u32,
    amplified: u32,
}

impl LevelCheck {
    fn add(&mut self, block: &[u8], gain: i32) {
        // Capture before gain to distinguish a hot device from software clipping.
        for bytes in block.chunks_exact(2) {
            let level = i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs();
            self.samples += 1;
            self.peak = self.peak.max(level);
            self.clipped += u32::from(level >= 32767);
            self.amplified += u32::from(u32::from(level) * gain.clamp(1, 10) as u32 >= 32767);
        }
    }

    fn advice(&self) -> &'static str {
        if self.peak == 0 {
            "没有声音，请检查设备和静音开关"
        } else if self.clipped > 0 {
            "原声已到上限，建议调低系统输入音量"
        } else if self.amplified > 0 {
            "放大后会触顶，建议调低软件增益"
        } else if self.peak < 330 {
            "原声偏小，请靠近麦克风再试"
        } else {
            "音量正常，没有检测到削波"
        }
    }

    fn report(&self) -> String {
        if self.peak == 0 {
            return self.advice().into();
        }
        let db = 20.0 * (f64::from(self.peak) / 32768.0).log10();
        format!("{} · 原声峰值 {db:.1} dBFS", self.advice())
    }
}

async fn check_levels(
    factory: &dyn AudioRecorderFactory,
    state: &AppState,
    cancel: &CancellationToken,
) -> String {
    let voice = state.current_config().voice;
    let device = (!voice.device.trim().is_empty()).then_some(voice.device.as_str());
    if cancel.is_cancelled() || state.current_status().state != ata_core::VoiceState::Idle {
        return "请先结束当前语音输入".into();
    }
    let Ok(mut recorder) = factory.start(device, 1) else {
        return "无法打开麦克风，请检查输入设备".into();
    };
    let mut check = LevelCheck::default();
    let capture = async {
        let mut block = [0u8; 640];
        while check.samples < 32_000 {
            if state.current_status().state != ata_core::VoiceState::Idle {
                return "语音输入已开始，试音已停止".into();
            }
            let Ok(size @ 1..) = recorder.read_chunk(&mut block).await else {
                return "未收到音频，请检查设备后再试".into();
            };
            check.add(&block[..size], voice.gain);
        }
        check.report()
    };
    let message = tokio::select! {
        _ = cancel.cancelled() => CHECK_PROMPT.to_owned(),
        _ = tokio::time::sleep(Duration::from_secs(4)) => "试音超时，请检查设备后再试".into(),
        message = capture => message,
    };
    drop(recorder.stop().await);
    message
}

pub(crate) struct AudioPage {
    pub nav_page: adw::NavigationPage,
    device_row: adw::ComboRow,
    probed_devices: Rc<RefCell<Vec<String>>>,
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

        let check_row = adw::ActionRow::builder()
            .title("本机试音")
            .subtitle(CHECK_PROMPT)
            .build();
        let check_button = gtk4::Button::builder()
            .label("试音 2 秒")
            .valign(gtk4::Align::Center)
            .css_classes(["pill"])
            .build();
        check_row.add_prefix(&gtk4::Image::from_icon_name(
            "audio-input-microphone-symbolic",
        ));
        check_row.add_suffix(&check_button);
        check_row.set_activatable_widget(Some(&check_button));
        tuning_group.add(&check_row);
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
            probed_devices: Rc::new(RefCell::new(Vec::new())),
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

        page.apply_config_to_widgets_inner(&initial_cfg, true);
        page.refresh_devices(false);

        let task = Rc::new(RefCell::new(None::<CancellationToken>));
        let reset = {
            let task = task.clone();
            let row = check_row.downgrade();
            move || {
                if let Some(cancel) = task.borrow().as_ref() {
                    cancel.cancel();
                }
                if let Some(row) = row.upgrade() {
                    row.set_subtitle(CHECK_PROMPT);
                }
            }
        };
        let unmap = reset.clone();
        check_row.connect_unmap(move |_| unmap());
        let gain_changed = reset.clone();
        page.gain_row.connect_value_notify(move |_| gain_changed());
        page.device_row.connect_selected_notify(move |_| reset());
        let weak = Rc::downgrade(&page);
        let check_row = check_row.downgrade();
        check_button.connect_clicked(move |button| {
            let Some(check_row) = check_row.upgrade() else {
                return;
            };
            if let Some(cancel) = task.borrow().as_ref() {
                cancel.cancel();
                return;
            }
            let Some(page) = weak.upgrade() else {
                return;
            };
            let cancel = CancellationToken::new();
            task.replace(Some(cancel.clone()));
            check_row.set_subtitle("正在试音，请说一句话…");
            button.set_label("停止");
            let (tx, rx) = async_channel::bounded(1);
            let factory = page.recorder_factory.clone();
            let state = page.state.clone();
            page.tokio_handle.spawn(async move {
                let _ = tx
                    .send(check_levels(factory.as_ref(), &state, &cancel).await)
                    .await;
            });
            let row = check_row;
            let button = button.clone();
            let task = task.clone();
            glib::MainContext::default().spawn_local(async move {
                let result = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| "试音中断，请重试".into());
                let cancelled = task.take().is_some_and(|token| token.is_cancelled());
                row.set_subtitle(if cancelled { CHECK_PROMPT } else { &result });
                button.set_label("试音 2 秒");
            });
        });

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
                p.persist_device(dev, None);
            });
        }

        // Custom device explicit apply button / Enter (clearing saves "" -> system default).
        {
            let p = Rc::clone(&page);
            page.custom_device_row.connect_apply(move |row| {
                if p.suppress_signals.get() {
                    return;
                }
                let dev = resolve_explicit_custom_device_input(&row.text());
                p.persist_device(dev, Some("音频输入设备已保存并生效".to_string()));
            });
        }

        // Refresh PipeWire / ALSA devices asynchronously.
        {
            let p = Rc::clone(&page);
            refresh_dev_btn.connect_clicked(move |_| {
                p.refresh_devices(true);
            });
        }

        // Gain & stop delay auto-save tuning only (never commits unapplied custom device text).
        {
            let p = Rc::clone(&page);
            page.gain_row.connect_value_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_tuning();
                }
            });
        }
        {
            let p = Rc::clone(&page);
            page.stop_delay_row.connect_value_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_tuning();
                }
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.apply_config_to_widgets_inner(cfg, false);
    }

    fn apply_config_to_widgets_inner(&self, cfg: &Config, force_revert: bool) {
        self.suppress_signals.set(true);

        let (vals, labels, selected_idx) =
            build_audio_device_choices(&self.probed_devices.borrow(), &cfg.voice.device);
        if *self.device_list.borrow() != vals {
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            *self.device_list.borrow_mut() = vals;
            self.device_row
                .set_model(Some(&gtk4::StringList::new(&label_refs)));
        }
        if self.device_row.selected() != selected_idx {
            self.device_row.set_selected(selected_idx);
        }

        if should_sync_custom_device_entry(
            &self.last_saved_device.borrow(),
            &cfg.voice.device,
            force_revert,
        ) {
            if self.custom_device_row.text().as_str() != cfg.voice.device {
                self.custom_device_row.set_text(&cfg.voice.device);
            }
            *self.last_saved_device.borrow_mut() = cfg.voice.device.clone();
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

    fn persist_device(self: &Rc<Self>, device: String, success_toast: Option<String>) {
        let gain = self.gain_row.value().round() as i32;
        let stop_delay_ms = self.stop_delay_row.value().round() as i32;
        self.persist_audio_values(device, gain, stop_delay_ms, success_toast);
    }

    fn persist_tuning(self: &Rc<Self>) {
        let device = self.state.current_config().voice.device;
        let gain = self.gain_row.value().round() as i32;
        let stop_delay_ms = self.stop_delay_row.value().round() as i32;
        self.persist_audio_values(device, gain, stop_delay_ms, None);
    }

    fn persist_audio_values(
        self: &Rc<Self>,
        device: String,
        gain: i32,
        stop_delay_ms: i32,
        success_toast: Option<String>,
    ) {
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
                        page_ref.apply_config_to_widgets_inner(
                            &page_ref.state.current_config(),
                            true,
                        );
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

        let state = Arc::clone(&self.state);
        let probed_devices = self.probed_devices.clone();
        let device_list = self.device_list.clone();
        let device_row = self.device_row.clone();
        let suppress = self.suppress_signals.clone();
        let toasts = self.toast_overlay.clone();

        glib::MainContext::default().spawn_local(async move {
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(devs) => {
                        let discovered_count = devs
                            .iter()
                            .filter(|d| !d.trim().is_empty())
                            .count();
                        *probed_devices.borrow_mut() = devs.clone();
                        let current_saved = state.current_config().voice.device;
                        let (vals, labels, selected_idx) =
                            build_audio_device_choices(&devs, &current_saved);
                        *device_list.borrow_mut() = vals;

                        let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                        suppress.set(true);
                        device_row.set_model(Some(&gtk4::StringList::new(&label_refs)));
                        device_row.set_selected(selected_idx);
                        suppress.set(false);

                        if show_toast {
                            toasts.add_toast(adw::Toast::new(&format!(
                                "已发现 {} 个音频输入设备",
                                discovered_count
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_probe_separates_silence_hardware_and_software_clipping() {
        let mut check = LevelCheck::default();
        check.add(&[0; 320], 4);
        assert_eq!(check.advice(), "没有声音，请检查设备和静音开关");
        let mut loud = LevelCheck::default();
        for sample in [12000_i16, -12000] {
            loud.add(&sample.to_le_bytes(), 4);
        }
        assert!(loud.advice().contains("软件增益"));
        assert_eq!(loud.clipped, 0);
        assert_eq!(loud.amplified, 2);
        let mut raw = LevelCheck::default();
        for sample in [i16::MIN, i16::MAX] {
            raw.add(&sample.to_le_bytes(), 1);
        }
        assert_eq!(raw.clipped, 2);
        assert!(raw.advice().contains("系统输入音量"));
        let mut clear = LevelCheck::default();
        clear.add(&[1, 32, 0, 12], 0);
        assert!(clear.advice().contains("正常"));
    }

    #[test]
    fn audio_device_choices_preserve_unknown_custom_device_and_select_default_when_empty() {
        let probed = vec!["pipewire:mic1".to_string(), "alsa:hw:1,0".to_string()];

        // Empty current device selects "系统默认" at index 0.
        let (vals, labels, sel) = build_audio_device_choices(&probed, "");
        assert_eq!(vals, vec!["", "pipewire:mic1", "alsa:hw:1,0"]);
        assert_eq!(labels[0], "系统默认");
        assert_eq!(sel, 0);

        // Unknown custom device is appended as a distinct choice so "系统默认" remains selectable.
        let (vals2, labels2, sel2) = build_audio_device_choices(&probed, "custom_usb_mic");
        assert_eq!(vals2.last().map(String::as_str), Some("custom_usb_mic"));
        assert_eq!(labels2.last().map(String::as_str), Some("自定义：custom_usb_mic"));
        assert_eq!(sel2, 3);

        // Clearing custom_device_row (empty or whitespace) explicitly resolves to "" (system default).
        assert_eq!(resolve_explicit_custom_device_input("   "), "");
        assert_eq!(resolve_explicit_custom_device_input("  usb-mic  "), "usb-mic");
    }

    #[test]
    fn custom_device_sync_guard_preserves_unapplied_clear_unless_forced_or_config_changed() {
        // Unrelated config echo (saved device unchanged): do NOT overwrite user's in-progress clear.
        assert!(!should_sync_custom_device_entry("usb-mic", "usb-mic", false));
        // Actual config change: sync entry to new saved device.
        assert!(should_sync_custom_device_entry("usb-mic", "", false));
        // Save error rollback: force revert even when saved device did not change.
        assert!(should_sync_custom_device_entry("usb-mic", "usb-mic", true));
    }
}
