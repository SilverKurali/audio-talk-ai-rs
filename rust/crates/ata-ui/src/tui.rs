use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ata_core::{
    AppState, AsrProviderConfig, AsrRegistry, AudioRecorderFactory, Config, FieldDef, FieldType,
    ProviderMeta, VoiceState, VoiceStats, VoiceStatus, parse_hotkey, save_config,
    validate_voice_hotkey,
};
use crossterm::event::{
    Event, EventStream, KeyCode as TermKeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier as StyleModifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

const DEVICE_DEFAULT: &str = "系统默认";
const MAX_LOCAL_LOGS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiExitReason {
    Quit,
    Background,
    Detach,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TuiAction {
    SaveConfig(Box<Config>),
    RefreshDevices,
    Exit(TuiExitReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    Text { value: String, secret: bool },
    Toggle { value: bool },
    Select { options: Vec<String>, idx: usize },
    Separator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormField {
    pub key: String,
    pub label: String,
    pub help: String,
    pub kind: FieldKind,
}

pub struct TuiState {
    config: Config,
    provider_meta: BTreeMap<String, ProviderMeta>,
    provider_types: Vec<String>,
    devices: Vec<String>,
    fields: Vec<FormField>,
    cursor: usize,
    editing: bool,
    capturing_hotkey: bool,
    help_visible: bool,
    log_expanded: bool,
    log_scroll: usize,
    provider_idx: usize,
    last_added_type: String,
    preview_type: Option<String>,
    debug: bool,
    detach_mode: bool,
    local_logs: Vec<String>,
}

impl TuiState {
    pub fn new(
        config: Config,
        provider_meta: BTreeMap<String, ProviderMeta>,
        devices: Vec<String>,
        debug: bool,
        detach_mode: bool,
    ) -> Self {
        let provider_types: Vec<String> = provider_meta.keys().cloned().collect();
        let provider_idx = config
            .asr_providers
            .iter()
            .position(|p| p.default)
            .unwrap_or(0);
        let mut ui = Self {
            config,
            provider_meta,
            provider_types,
            devices,
            fields: Vec::new(),
            cursor: 0,
            editing: false,
            capturing_hotkey: false,
            help_visible: false,
            log_expanded: false,
            log_scroll: 0,
            provider_idx,
            last_added_type: String::new(),
            preview_type: None,
            debug,
            detach_mode,
            local_logs: Vec::new(),
        };
        ui.rebuild_fields();
        ui.clamp_cursor();
        ui
    }

    pub fn fields(&self) -> &[FormField] {
        &self.fields
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    pub fn is_capturing_hotkey(&self) -> bool {
        self.capturing_hotkey
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn local_logs(&self) -> &[String] {
        &self.local_logs
    }

    pub fn drain_local_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.local_logs)
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        if self.local_logs.len() >= MAX_LOCAL_LOGS {
            self.local_logs.remove(0);
        }
        self.local_logs.push(msg.into());
    }

    pub fn set_devices(&mut self, devices: Vec<String>) {
        self.devices = devices;
        let current_device = self.current_device_field_value();
        let updated = self.build_device_field(&current_device);
        if let Some(slot) = self.fields.iter_mut().find(|f| f.key == "device") {
            *slot = updated;
        }
    }

    fn current_device_field_value(&self) -> String {
        let Some(field) = self.fields.iter().find(|f| f.key == "device") else {
            return self.config.voice.device.clone();
        };
        match &field.kind {
            FieldKind::Text { value, .. } => value.trim().to_string(),
            FieldKind::Select { options, idx } => {
                let selected = options.get(*idx).map(String::as_str).unwrap_or("");
                if selected == DEVICE_DEFAULT {
                    String::new()
                } else {
                    selected.to_string()
                }
            }
            _ => self.config.voice.device.clone(),
        }
    }

    pub fn apply_external_config(&mut self, cfg: Config) {
        self.config = cfg;
        self.editing = false;
        self.capturing_hotkey = false;
        self.preview_type = None;
        self.provider_idx = self
            .config
            .asr_providers
            .iter()
            .position(|p| p.default)
            .unwrap_or(0);
        self.rebuild_fields();
        self.clamp_cursor();
        self.push_log("🔄 配置已从外部更新");
    }

    pub fn display_value(&self, idx: usize) -> String {
        let Some(field) = self.fields.get(idx) else {
            return String::new();
        };
        let is_editing_this = self.editing && self.cursor == idx;
        match &field.kind {
            FieldKind::Text { value, secret } => {
                if *secret && !is_editing_this && !value.is_empty() {
                    mask_secret(value)
                } else {
                    value.clone()
                }
            }
            FieldKind::Toggle { value } => {
                if *value {
                    "● 开".to_string()
                } else {
                    "○ 关".to_string()
                }
            }
            FieldKind::Select { options, idx } => options.get(*idx).cloned().unwrap_or_default(),
            FieldKind::Separator => String::new(),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<TuiAction> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if self.capturing_hotkey {
            return self.handle_hotkey_capture(key);
        }
        if self.editing {
            return self.handle_editing_key(key);
        }
        self.handle_navigation_key(key)
    }

    fn handle_hotkey_capture(&mut self, key: KeyEvent) -> Option<TuiAction> {
        if key.code == TermKeyCode::Esc {
            self.capturing_hotkey = false;
            self.push_log("已取消热键捕获");
            return None;
        }

        let Some(raw) = key_event_to_hotkey_str(key) else {
            self.capturing_hotkey = false;
            self.push_log("❌ 无法识别该按键组合，请手动输入或重试");
            return None;
        };

        let combo = match parse_hotkey(&raw) {
            Ok(c) => c,
            Err(err) => {
                self.capturing_hotkey = false;
                self.push_log(format!("❌ 无法识别该组合（{err}）；请手动输入或重试"));
                return None;
            }
        };

        if let Err(err) = validate_voice_hotkey(combo) {
            self.capturing_hotkey = false;
            self.push_log(format!("❌ 不支持普通字符键（{err}）；请用功能键或修饰键组合"));
            return None;
        }

        let normalized = combo.to_string();
        for f in &mut self.fields {
            if f.key == "push_to_talk"
                && let FieldKind::Text { value, .. } = &mut f.kind
            {
                *value = normalized.clone();
                break;
            }
        }
        self.capturing_hotkey = false;
        self.push_log(format!("✓ 已捕获热键：{normalized}"));
        self.commit_fields()
    }

    fn handle_editing_key(&mut self, key: KeyEvent) -> Option<TuiAction> {
        if self.cursor >= self.fields.len() {
            self.editing = false;
            return None;
        }

        match key.code {
            TermKeyCode::Esc => {
                let fkey = self.fields[self.cursor].key.clone();
                self.editing = false;
                if fkey == "add_provider" {
                    self.preview_type = None;
                    self.rebuild_fields();
                    self.clamp_cursor();
                }
                return None;
            }
            TermKeyCode::Enter => {
                let fkey = self.fields[self.cursor].key.clone();
                self.editing = false;
                if fkey == "add_provider" {
                    let selected = self.current_select_value(&fkey);
                    if !selected.is_empty() {
                        self.preview_type = Some(selected);
                        self.rebuild_fields();
                        self.move_cursor_to_key("add_provider");
                    }
                    return None;
                }
                if fkey == "confirm_add" {
                    if let Some(ptype) = self.preview_type.clone() {
                        return self.add_provider(&ptype);
                    }
                    return None;
                }
                if fkey == "del_provider" {
                    let confirm = matches!(
                        self.fields[self.cursor].kind,
                        FieldKind::Select { idx: 1, .. }
                    );
                    if confirm {
                        return self.delete_current_provider();
                    }
                    return None;
                }
                if fkey.starts_with("new_") {
                    return None;
                }
                return self.commit_fields();
            }
            _ => {}
        }

        let fkey = self.fields[self.cursor].key.clone();
        match &mut self.fields[self.cursor].kind {
            FieldKind::Select { options, idx } => {
                if options.is_empty() {
                    return None;
                }
                let old_idx = *idx;
                match key.code {
                    TermKeyCode::Char('j') | TermKeyCode::Down => {
                        *idx = (*idx + 1) % options.len();
                    }
                    TermKeyCode::Char('k') | TermKeyCode::Up => {
                        *idx = if *idx == 0 {
                            options.len() - 1
                        } else {
                            *idx - 1
                        };
                    }
                    TermKeyCode::Char('r') if fkey == "device" => {
                        self.push_log("🔄 正在刷新设备列表...");
                        return Some(TuiAction::RefreshDevices);
                    }
                    _ => return None,
                }
                let new_idx = *idx;
                let selected_val = options[new_idx].clone();
                if fkey == "asr_provider" && new_idx != old_idx {
                    return self.switch_provider(new_idx);
                }
                if fkey == "add_provider" && new_idx != old_idx {
                    self.preview_type = Some(selected_val);
                    self.rebuild_fields();
                    self.move_cursor_to_key("add_provider");
                    self.editing = true;
                }
                None
            }
            FieldKind::Toggle { value } => {
                match key.code {
                    TermKeyCode::Char(' ') => {
                        *value = !*value;
                    }
                    TermKeyCode::Char('j') | TermKeyCode::Down => {
                        self.editing = false;
                        self.move_down();
                    }
                    TermKeyCode::Char('k') | TermKeyCode::Up => {
                        self.editing = false;
                        self.move_up();
                    }
                    _ => {}
                }
                None
            }
            FieldKind::Text { value, .. } => {
                match key.code {
                    TermKeyCode::Backspace => {
                        value.pop();
                    }
                    TermKeyCode::Char(c)
                        if !key.modifiers.contains(KeyModifiers::CONTROL)
                            && !key.modifiers.contains(KeyModifiers::ALT) =>
                    {
                        value.push(c);
                    }
                    _ => {}
                }
                None
            }
            FieldKind::Separator => {
                self.editing = false;
                None
            }
        }
    }

    fn handle_navigation_key(&mut self, key: KeyEvent) -> Option<TuiAction> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == TermKeyCode::Char('c') {
            return Some(TuiAction::Exit(TuiExitReason::Quit));
        }

        match key.code {
            TermKeyCode::Char('q') => Some(TuiAction::Exit(TuiExitReason::Quit)),
            TermKeyCode::Char('b') => {
                let _ = self.commit_fields();
                if self.detach_mode {
                    Some(TuiAction::Exit(TuiExitReason::Detach))
                } else {
                    Some(TuiAction::Exit(TuiExitReason::Background))
                }
            }
            TermKeyCode::Char('s') => self.commit_fields(),
            TermKeyCode::Char('c') => {
                if self
                    .fields
                    .get(self.cursor)
                    .is_some_and(|f| f.key == "push_to_talk")
                {
                    self.capturing_hotkey = true;
                    self.editing = false;
                    self.push_log("🎮 请按下你想要的热键组合（Esc 取消）");
                }
                None
            }
            TermKeyCode::Char('r') => {
                if self
                    .fields
                    .get(self.cursor)
                    .is_some_and(|f| f.key == "device")
                {
                    self.push_log("🔄 正在刷新设备列表...");
                    return Some(TuiAction::RefreshDevices);
                }
                None
            }
            TermKeyCode::Char('e') | TermKeyCode::Char('i') | TermKeyCode::Enter => {
                self.clamp_cursor();
                if let Some(f) = self.fields.get(self.cursor)
                    && f.kind != FieldKind::Separator
                {
                    self.editing = true;
                }
                None
            }
            TermKeyCode::Char('j') | TermKeyCode::Down => {
                self.move_down();
                None
            }
            TermKeyCode::Char('k') | TermKeyCode::Up => {
                self.move_up();
                None
            }
            TermKeyCode::Char('l') => {
                self.log_expanded = !self.log_expanded;
                self.log_scroll = 0;
                None
            }
            TermKeyCode::Char('h') => {
                self.help_visible = !self.help_visible;
                None
            }
            TermKeyCode::PageUp | TermKeyCode::Char('[') => {
                self.log_scroll = self.log_scroll.saturating_add(5);
                None
            }
            TermKeyCode::PageDown | TermKeyCode::Char(']') => {
                self.log_scroll = self.log_scroll.saturating_sub(5);
                None
            }
            _ => None,
        }
    }

    fn move_down(&mut self) {
        if self.fields.is_empty() {
            self.cursor = 0;
            return;
        }
        let mut next = self.cursor + 1;
        while next < self.fields.len() && self.fields[next].kind == FieldKind::Separator {
            next += 1;
        }
        if next < self.fields.len() {
            self.cursor = next;
        }
    }

    fn move_up(&mut self) {
        if self.fields.is_empty() || self.cursor == 0 {
            return;
        }
        let mut prev = self.cursor - 1;
        loop {
            if self.fields[prev].kind != FieldKind::Separator {
                self.cursor = prev;
                return;
            }
            if prev == 0 {
                return;
            }
            prev -= 1;
        }
    }

    fn clamp_cursor(&mut self) {
        if self.fields.is_empty() {
            self.cursor = 0;
            return;
        }
        if self.cursor >= self.fields.len() {
            self.cursor = self.fields.len() - 1;
        }
        if self.fields[self.cursor].kind == FieldKind::Separator {
            for i in self.cursor..self.fields.len() {
                if self.fields[i].kind != FieldKind::Separator {
                    self.cursor = i;
                    return;
                }
            }
            for i in (0..self.cursor).rev() {
                if self.fields[i].kind != FieldKind::Separator {
                    self.cursor = i;
                    return;
                }
            }
        }
    }

    fn move_cursor_to_key(&mut self, key: &str) {
        if let Some(pos) = self.fields.iter().position(|f| f.key == key) {
            self.cursor = pos;
        } else {
            self.clamp_cursor();
        }
    }

    fn current_select_value(&self, key: &str) -> String {
        self.fields
            .iter()
            .find(|f| f.key == key)
            .and_then(|f| match &f.kind {
                FieldKind::Select { options, idx } => options.get(*idx).cloned(),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn field_raw_value(&self, key: &str) -> String {
        self.fields
            .iter()
            .find(|f| f.key == key)
            .map(|f| match &f.kind {
                FieldKind::Text { value, .. } => value.clone(),
                FieldKind::Select { options, idx } => {
                    options.get(*idx).cloned().unwrap_or_default()
                }
                FieldKind::Toggle { value } => value.to_string(),
                FieldKind::Separator => String::new(),
            })
            .unwrap_or_default()
    }

    fn rebuild_fields(&mut self) {
        let vc = self.config.voice.clone();
        let mut fs = vec![
            FormField {
                key: "enabled".to_string(),
                label: "语音输入".to_string(),
                help: "关闭后不注册热键".to_string(),
                kind: FieldKind::Toggle { value: vc.enabled },
            },
            FormField {
                key: "push_to_talk".to_string(),
                label: "热键".to_string(),
                help: "按 c 捕获；例: Alt+Super / F9 / Ctrl+Alt+Tab；不支持普通字符键".to_string(),
                kind: FieldKind::Text {
                    value: vc.push_to_talk.clone(),
                    secret: false,
                },
            },
            FormField {
                key: "mode".to_string(),
                label: "模式".to_string(),
                help: "toggle 切换 / hold 按住".to_string(),
                kind: FieldKind::Select {
                    options: vec!["toggle".to_string(), "hold".to_string()],
                    idx: usize::from(vc.mode == "hold"),
                },
            },
            self.build_device_field(&vc.device),
        ];

        if !self.config.asr_providers.is_empty() {
            if self.provider_idx >= self.config.asr_providers.len() {
                self.provider_idx = 0;
            }
            let names: Vec<String> = self
                .config
                .asr_providers
                .iter()
                .map(|p| p.name.clone())
                .collect();
            fs.push(FormField {
                key: "asr_provider".to_string(),
                label: "ASR 提供商".to_string(),
                help: "选择语音识别服务".to_string(),
                kind: FieldKind::Select {
                    options: names,
                    idx: self.provider_idx,
                },
            });
            fs.extend(self.build_provider_fields());
            fs.push(FormField {
                key: "sep_add".to_string(),
                label: "── 添加新服务商 ──".to_string(),
                help: String::new(),
                kind: FieldKind::Separator,
            });
        }

        if !self.provider_types.is_empty() {
            let selected_add = self
                .preview_type
                .as_deref()
                .unwrap_or(self.last_added_type.as_str());
            let add_idx = self
                .provider_types
                .iter()
                .position(|t| t == selected_add)
                .unwrap_or(0);
            fs.push(FormField {
                key: "add_provider".to_string(),
                label: "添加新服务商".to_string(),
                help: "按 Enter 展开凭据字段，j/k 切换类型".to_string(),
                kind: FieldKind::Select {
                    options: self.provider_types.clone(),
                    idx: add_idx,
                },
            });
        }

        if let Some(ptype) = self.preview_type.clone() {
            fs.extend(self.build_preview_fields(&ptype));
            fs.push(FormField {
                key: "confirm_add".to_string(),
                label: "确认添加".to_string(),
                help: "填写完配置后按 Enter 添加".to_string(),
                kind: FieldKind::Select {
                    options: vec!["→ 按 Enter 添加 →".to_string()],
                    idx: 0,
                },
            });
        }

        if !self.config.asr_providers.is_empty() {
            fs.push(FormField {
                key: "del_provider".to_string(),
                label: "删除当前服务商".to_string(),
                help: "切换为「是」并按 Enter 删除当前选中的服务商".to_string(),
                kind: FieldKind::Select {
                    options: vec!["否".to_string(), "是".to_string()],
                    idx: 0,
                },
            });
        }

        let web_port = if self.config.web.port > 0 {
            self.config.web.port
        } else {
            8391
        };
        fs.extend([
            FormField {
                key: "auto_submit".to_string(),
                label: "自动上屏".to_string(),
                help: "识别后自动粘贴".to_string(),
                kind: FieldKind::Toggle {
                    value: vc.auto_submit,
                },
            },
            FormField {
                key: "stop_delay_ms".to_string(),
                label: "停止延迟(ms)".to_string(),
                help: "松手后补录毫秒".to_string(),
                kind: FieldKind::Text {
                    value: vc.stop_delay_ms.to_string(),
                    secret: false,
                },
            },
            FormField {
                key: "hotwords".to_string(),
                label: "热词".to_string(),
                help: "逗号分隔术语".to_string(),
                kind: FieldKind::Text {
                    value: vc.hotwords.join(", "),
                    secret: false,
                },
            },
            FormField {
                key: "sep_web".to_string(),
                label: "── Web 管理界面 ──".to_string(),
                help: String::new(),
                kind: FieldKind::Separator,
            },
            FormField {
                key: "web_enabled".to_string(),
                label: "WebUI".to_string(),
                help: "开启后可通过浏览器管理".to_string(),
                kind: FieldKind::Toggle {
                    value: self.config.web.enabled,
                },
            },
            FormField {
                key: "web_port".to_string(),
                label: "WebUI 端口".to_string(),
                help: "浏览器访问端口".to_string(),
                kind: FieldKind::Text {
                    value: web_port.to_string(),
                    secret: false,
                },
            },
        ]);

        self.fields = fs;
    }

    fn build_device_field(&self, current_device: &str) -> FormField {
        if self.devices.is_empty() {
            return FormField {
                key: "device".to_string(),
                label: "输入设备".to_string(),
                help: "未能枚举设备，可手动输入；按 r 刷新".to_string(),
                kind: FieldKind::Text {
                    value: current_device.to_string(),
                    secret: false,
                },
            };
        }
        let mut opts = Vec::with_capacity(self.devices.len() + 2);
        opts.push(DEVICE_DEFAULT.to_string());
        opts.extend(self.devices.iter().cloned());
        let current_trimmed = current_device.trim();
        let idx = if current_trimmed.is_empty() || current_trimmed == DEVICE_DEFAULT {
            0
        } else if let Some(pos) = opts.iter().position(|o| o == current_trimmed) {
            pos
        } else {
            opts.push(current_trimmed.to_string());
            opts.len() - 1
        };
        FormField {
            key: "device".to_string(),
            label: "输入设备".to_string(),
            help: "按 r 刷新设备列表".to_string(),
            kind: FieldKind::Select { options: opts, idx },
        }
    }

    fn build_provider_fields(&self) -> Vec<FormField> {
        let Some(provider) = self.config.asr_providers.get(self.provider_idx) else {
            return Vec::new();
        };
        let Some(meta) = self.provider_meta.get(&provider.provider_type) else {
            return Vec::new();
        };
        build_fields_from_meta(&meta.fields, "p_", |fd| {
            let v = provider.get(&fd.key);
            if fd.field_type == FieldType::Select && !fd.labels.is_empty() {
                let raw = if v.is_empty() { &fd.default } else { &v };
                config_to_display(raw, fd)
            } else if v.is_empty() {
                fd.default.clone()
            } else {
                v
            }
        })
    }

    fn build_preview_fields(&self, provider_type: &str) -> Vec<FormField> {
        let Some(meta) = self.provider_meta.get(provider_type) else {
            return Vec::new();
        };
        build_fields_from_meta(&meta.fields, "new_", |fd| {
            if fd.field_type == FieldType::Select && !fd.labels.is_empty() {
                config_to_display(&fd.default, fd)
            } else {
                fd.default.clone()
            }
        })
    }

    fn save_provider_fields_into(&self, cfg: &mut Config, p_idx: usize) {
        let Some(provider) = cfg.asr_providers.get_mut(p_idx) else {
            return;
        };
        let meta = self.provider_meta.get(&provider.provider_type);
        for f in &self.fields {
            let Some(cfg_key) = f.key.strip_prefix("p_") else {
                continue;
            };
            let mut val = match &f.kind {
                FieldKind::Text { value, .. } => value.clone(),
                FieldKind::Select { options, idx } => {
                    options.get(*idx).cloned().unwrap_or_default()
                }
                FieldKind::Toggle { value } => value.to_string(),
                FieldKind::Separator => continue,
            };
            if let Some(m) = meta
                && let Some(fd) = m.fields.iter().find(|fd| fd.key == cfg_key)
                && fd.field_type == FieldType::Select
                && !fd.labels.is_empty()
            {
                val = display_to_config(&val, fd);
            }
            provider.set(cfg_key, val);
        }
    }

    fn switch_provider(&mut self, new_idx: usize) -> Option<TuiAction> {
        if new_idx == self.provider_idx || new_idx >= self.config.asr_providers.len() {
            return None;
        }
        let mut next = self.config.clone();
        self.save_provider_fields_into(&mut next, self.provider_idx);
        let name = next.asr_providers[new_idx].name.clone();
        next.update_asr_default(&name);
        self.config = next;
        self.provider_idx = new_idx;
        self.preview_type = None;
        self.rebuild_fields();
        self.move_cursor_to_key("asr_provider");
        self.push_log(format!("✅ 已切换到服务商: {name}"));
        Some(TuiAction::SaveConfig(Box::new(self.config.clone())))
    }

    fn add_provider(&mut self, provider_type: &str) -> Option<TuiAction> {
        let mut next = self.config.clone();
        self.save_provider_fields_into(&mut next, self.provider_idx);

        let existing: HashSet<String> = next.asr_providers.iter().map(|p| p.name.clone()).collect();
        let name = if !existing.contains(provider_type) {
            provider_type.to_string()
        } else {
            let mut n = 2usize;
            loop {
                let candidate = format!("{provider_type}-{n}");
                if !existing.contains(&candidate) {
                    break candidate;
                }
                n += 1;
            }
        };

        let mut new_provider = AsrProviderConfig {
            name: name.clone(),
            provider_type: provider_type.to_string(),
            default: next.asr_providers.is_empty(),
            ..Default::default()
        };
        if let Some(meta) = self.provider_meta.get(provider_type) {
            for fd in &meta.fields {
                let mut raw = self.field_raw_value(&format!("new_{}", fd.key));
                if fd.field_type == FieldType::Select && !fd.labels.is_empty() {
                    raw = display_to_config(&raw, fd);
                }
                new_provider.set(&fd.key, raw);
            }
        }
        next.asr_providers.push(new_provider);
        self.provider_idx = next.asr_providers.len() - 1;
        self.config = next;
        self.last_added_type = provider_type.to_string();
        self.preview_type = None;
        self.rebuild_fields();
        self.clamp_cursor();
        self.push_log(format!("✅ 已添加服务商: {name} ({provider_type})"));
        Some(TuiAction::SaveConfig(Box::new(self.config.clone())))
    }

    fn delete_current_provider(&mut self) -> Option<TuiAction> {
        if self.provider_idx >= self.config.asr_providers.len() {
            return None;
        }
        let mut next = self.config.clone();
        let removed = next.asr_providers.remove(self.provider_idx);
        if !next.asr_providers.is_empty() && !next.asr_providers.iter().any(|p| p.default) {
            next.asr_providers[0].default = true;
        }
        if self.provider_idx >= next.asr_providers.len() {
            self.provider_idx = next.asr_providers.len().saturating_sub(1);
        }
        self.config = next;
        self.rebuild_fields();
        self.clamp_cursor();
        self.push_log(format!("✅ 已删除服务商: {}", removed.name));
        Some(TuiAction::SaveConfig(Box::new(self.config.clone())))
    }

    fn commit_fields(&mut self) -> Option<TuiAction> {
        let mut next = self.config.clone();
        self.save_provider_fields_into(&mut next, self.provider_idx);

        for f in &self.fields {
            match f.key.as_str() {
                "enabled" => {
                    if let FieldKind::Toggle { value } = f.kind {
                        next.voice.enabled = value;
                    }
                }
                "push_to_talk" => {
                    if let FieldKind::Text { value, .. } = &f.kind {
                        next.voice.push_to_talk = value.trim().to_string();
                    }
                }
                "mode" => {
                    if let FieldKind::Select { options, idx } = &f.kind
                        && let Some(v) = options.get(*idx)
                    {
                        next.voice.mode = v.clone();
                    }
                }
                "device" => match &f.kind {
                    FieldKind::Select { options, idx } => {
                        let v = options.get(*idx).map(String::as_str).unwrap_or("");
                        next.voice.device = if v == DEVICE_DEFAULT {
                            String::new()
                        } else {
                            v.to_string()
                        };
                    }
                    FieldKind::Text { value, .. } => {
                        next.voice.device = value.trim().to_string();
                    }
                    _ => {}
                },
                "asr_provider" => {
                    if let FieldKind::Select { options, idx } = &f.kind
                        && let Some(name) = options.get(*idx)
                    {
                        next.update_asr_default(name);
                    }
                }
                "auto_submit" => {
                    if let FieldKind::Toggle { value } = f.kind {
                        next.voice.auto_submit = value;
                    }
                }
                "stop_delay_ms" => {
                    if let FieldKind::Text { value, .. } = &f.kind
                        && let Ok(ms) = value.trim().parse::<i32>()
                    {
                        next.voice.stop_delay_ms = ms.max(0);
                    }
                }
                "hotwords" => {
                    if let FieldKind::Text { value, .. } = &f.kind {
                        next.voice.hotwords = split_hotwords(value);
                    }
                }
                "web_enabled" => {
                    if let FieldKind::Toggle { value } = f.kind {
                        next.web.enabled = value;
                    }
                }
                "web_port" => {
                    if let FieldKind::Text { value, .. } = &f.kind
                        && let Ok(port) = value.trim().parse::<u16>()
                        && port > 0
                    {
                        next.web.port = port;
                    }
                }
                _ => {}
            }
        }

        match parse_hotkey(&next.voice.push_to_talk) {
            Ok(combo) => {
                if let Err(err) = validate_voice_hotkey(combo) {
                    self.push_log(format!("❌ 热键不支持普通字符键: {err}"));
                    self.restore_push_to_talk_field();
                    return None;
                }
                next.voice.push_to_talk = combo.to_string();
            }
            Err(err) => {
                self.push_log(format!("❌ 热键格式错误: {err}"));
                self.restore_push_to_talk_field();
                return None;
            }
        }

        self.config = next;
        Some(TuiAction::SaveConfig(Box::new(self.config.clone())))
    }

    fn restore_push_to_talk_field(&mut self) {
        let valid = parse_hotkey(&self.config.voice.push_to_talk)
            .ok()
            .filter(|c| validate_voice_hotkey(*c).is_ok())
            .map(|c| c.to_string())
            .unwrap_or_else(|| Config::default().voice.push_to_talk);
        for f in &mut self.fields {
            if f.key == "push_to_talk"
                && let FieldKind::Text { value, .. } = &mut f.kind
            {
                *value = valid.clone();
                break;
            }
        }
        self.push_log(format!("↩ 热键已恢复为 {valid}"));
    }

    pub fn render(
        &self,
        frame: &mut Frame<'_>,
        status: &VoiceStatus,
        stats: VoiceStats,
        shared_logs: &[String],
    ) {
        let log_height = if self.log_expanded { 14 } else { 7 };
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(5),
                Constraint::Min(8),
                Constraint::Length(3),
                Constraint::Length(log_height),
                Constraint::Length(2),
            ])
            .split(frame.area());

        // 1. Header + stats
        let cpm = if stats.audio_duration_ms > 0 {
            (stats.chars as f64) / (stats.audio_duration_ms as f64 / 60_000.0)
        } else {
            0.0
        };
        let last_cpm = if stats.last_audio_duration_ms > 0 {
            (stats.last_text_chars as f64) / (stats.last_audio_duration_ms as f64 / 60_000.0)
        } else {
            0.0
        };
        let header_lines = vec![
            Line::from(vec![
                Span::styled(
                    "Audio Talk AI",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(StyleModifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    "[linux/wayland | evdev]",
                    Style::default().fg(Color::DarkGray),
                ),
            ]),
            Line::from(vec![
                Span::styled("历史 ", Style::default().fg(Color::DarkGray)),
                Span::styled(stats.sessions.to_string(), Style::default().fg(Color::Green)),
                Span::styled(" 次  |  总字数 ", Style::default().fg(Color::DarkGray)),
                Span::styled(stats.chars.to_string(), Style::default().fg(Color::Green)),
                Span::styled("  |  平均速度 ", Style::default().fg(Color::DarkGray)),
                Span::styled(format!("{cpm:.0}"), Style::default().fg(Color::Yellow)),
                Span::styled(" 字/分钟  |  最近 ", Style::default().fg(Color::DarkGray)),
                Span::styled(format!("{last_cpm:.0}"), Style::default().fg(Color::Yellow)),
                Span::styled(" 字/分钟", Style::default().fg(Color::DarkGray)),
            ]),
        ];
        let header = Paragraph::new(header_lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" 🎙 语音输入 (Fedora Wayland) "),
        );
        frame.render_widget(header, chunks[0]);

        // 2. Interactive config form
        let form_title = if self.capturing_hotkey {
            " 🎮 热键捕获中：请按下组合键（Esc 取消） "
        } else {
            " 配置 (e 编辑, c 捕获热键, s 保存, h 帮助, j/k 导航) "
        };
        let visible_rows = chunks[1].height.saturating_sub(2) as usize;
        let scroll_offset = if visible_rows > 0 && self.cursor >= visible_rows {
            self.cursor + 1 - visible_rows
        } else {
            0
        };
        let form_lines: Vec<Line<'_>> = self
            .fields
            .iter()
            .enumerate()
            .skip(scroll_offset)
            .map(|(i, f)| {
                if f.kind == FieldKind::Separator {
                    return Line::from(Span::styled(
                        format!("  {}", f.label),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                let marker = if i == self.cursor {
                    if self.editing { "▶ " } else { "▸ " }
                } else {
                    "  "
                };
                let mut spans = vec![
                    Span::styled(
                        marker,
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(StyleModifier::BOLD),
                    ),
                    Span::styled(format!("{}: ", f.label), Style::default().fg(Color::Yellow)),
                ];
                let display = self.display_value(i);
                let val_style = if self.editing && i == self.cursor {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(StyleModifier::BOLD)
                } else {
                    Style::default().fg(Color::White)
                };
                match &f.kind {
                    FieldKind::Select { .. } if self.editing && i == self.cursor => {
                        spans.push(Span::styled(format!("[{display} ▲▼]"), val_style));
                    }
                    FieldKind::Text { .. } if self.editing && i == self.cursor => {
                        spans.push(Span::styled(format!("{display}_"), val_style));
                    }
                    _ => {
                        spans.push(Span::styled(display, val_style));
                    }
                }
                if self.help_visible && !f.help.is_empty() {
                    spans.push(Span::styled(
                        format!(" ({})", f.help),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                Line::from(spans)
            })
            .collect();
        let form = Paragraph::new(form_lines)
            .block(Block::default().borders(Borders::ALL).title(form_title));
        frame.render_widget(form, chunks[1]);

        // 3. Live voice status badge
        let (state_label, state_color) = match status.state {
            VoiceState::Idle => ("待机", Color::DarkGray),
            VoiceState::Connecting => ("连接中", Color::Yellow),
            VoiceState::Recording => ("录音中", Color::Green),
            VoiceState::StoppingDelayed => ("延迟停止", Color::Yellow),
            VoiceState::Stopping => ("停止中", Color::Yellow),
            VoiceState::Error => ("错误", Color::Red),
        };
        let mut status_spans = vec![Span::styled(
            format!(" {state_label} "),
            Style::default()
                .fg(state_color)
                .add_modifier(StyleModifier::BOLD),
        )];
        if !status.detail.is_empty() {
            status_spans.push(Span::raw(" "));
            status_spans.push(Span::raw(status.detail.clone()));
        }
        if let Some(stop_at) = status.stop_at {
            let rem = stop_at.saturating_duration_since(Instant::now()).as_millis();
            status_spans.push(Span::styled(
                format!("  剩余 {rem}ms"),
                Style::default().fg(Color::Yellow),
            ));
        }
        if status.state == VoiceState::Error
            && let Some(until) = status.error_until
        {
            let rem = until.saturating_duration_since(Instant::now()).as_secs();
            status_spans.push(Span::styled(
                format!("  保留 {rem}s (按 R 重试)"),
                Style::default().fg(Color::Red),
            ));
        }
        if status.pending_finishes > 0 {
            status_spans.push(Span::styled(
                format!("  后台收尾 {}", status.pending_finishes),
                Style::default().fg(Color::Cyan),
            ));
        }
        if self.debug && status.session_id > 0 {
            status_spans.push(Span::styled(
                format!("  #{}", status.session_id),
                Style::default().fg(Color::DarkGray),
            ));
        }
        let status_widget = Paragraph::new(Line::from(status_spans)).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" 录音状态 "),
        );
        frame.render_widget(status_widget, chunks[2]);

        // 4. Scrollable logs (shared AppState logs + local TUI logs)
        let mut combined: Vec<&str> = shared_logs.iter().map(String::as_str).collect();
        combined.extend(self.local_logs.iter().map(String::as_str));
        let inner_log_lines = chunks[3].height.saturating_sub(2) as usize;
        let max_scroll = combined.len().saturating_sub(inner_log_lines);
        let eff_scroll = self.log_scroll.min(max_scroll);
        let end = combined.len().saturating_sub(eff_scroll);
        let start = end.saturating_sub(inner_log_lines);
        let log_lines: Vec<Line<'_>> = combined[start..end]
            .iter()
            .map(|l| Line::from(Span::styled(*l, Style::default().fg(Color::DarkGray))))
            .collect();
        let logs_widget = Paragraph::new(log_lines)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" 日志 (l 展开, [/] 滚动) "),
            );
        frame.render_widget(logs_widget, chunks[3]);

        // 5. Footer hint + WebUI URL
        let b_hint = if self.detach_mode {
            "b 断开"
        } else {
            "b 后台运行"
        };
        let mut footer_lines = vec![Line::from(Span::styled(
            format!(" j/k 导航 | e 编辑 | c 捕获热键 | s 保存 | h 帮助 | {b_hint} | q 退出"),
            Style::default().fg(Color::DarkGray),
        ))];
        if self.config.web.enabled && self.config.web.port > 0 {
            footer_lines.push(Line::from(Span::styled(
                format!(" WebUI: http://127.0.0.1:{}", self.config.web.port),
                Style::default().fg(Color::Cyan),
            )));
        }
        frame.render_widget(Paragraph::new(footer_lines), chunks[4]);
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
}

fn flush_local_logs(
    ui: &mut TuiState,
    state: &AppState,
    log_rx: &mut broadcast::Receiver<String>,
    shared_logs: &mut Vec<String>,
) {
    for line in ui.drain_local_logs() {
        state.push_log(line);
    }
    loop {
        match log_rx.try_recv() {
            Ok(line) => {
                if shared_logs.len() >= MAX_LOCAL_LOGS {
                    shared_logs.remove(0);
                }
                shared_logs.push(line);
            }
            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                *shared_logs = state.recent_logs();
            }
            Err(
                broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed,
            ) => break,
        }
    }
}

fn persist_tui_exit_config(state: &AppState, ui: &mut TuiState, config_path: Option<&Path>) {
    let cfg = ui.config().clone();
    match save_config(&cfg, config_path, None) {
        Ok(()) => {
            if cfg != state.current_config() {
                state.publish_config(cfg);
            }
        }
        Err(err) => {
            ui.push_log(format!("❌ 保存失败: {err}"));
        }
    }
}

pub async fn run_tui(
    state: Arc<AppState>,
    asr_registry: Arc<dyn AsrRegistry>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
    debug: bool,
    detach_mode: bool,
    config_path: Option<PathBuf>,
) -> io::Result<TuiExitReason> {
    run_tui_with_shutdown(
        state,
        asr_registry,
        recorder_factory,
        debug,
        detach_mode,
        config_path,
        CancellationToken::new(),
    )
    .await
}

pub async fn run_tui_with_shutdown(
    state: Arc<AppState>,
    asr_registry: Arc<dyn AsrRegistry>,
    recorder_factory: Arc<dyn AudioRecorderFactory>,
    debug: bool,
    detach_mode: bool,
    config_path: Option<PathBuf>,
    shutdown: CancellationToken,
) -> io::Result<TuiExitReason> {
    if shutdown.is_cancelled() {
        return Ok(TuiExitReason::Quit);
    }

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut ui = TuiState::new(
        state.current_config(),
        asr_registry.all_meta(),
        Vec::new(),
        debug,
        detach_mode,
    );

    let (dev_tx, mut dev_rx) = mpsc::channel::<Result<Vec<String>, String>>(4);
    spawn_device_fetch(Arc::clone(&recorder_factory), dev_tx.clone());

    let mut status_rx = state.status_rx();
    let mut stats_rx = state.stats_rx();
    let mut config_rx = state.config_rx();
    let mut log_rx = state.log_rx();
    let mut shared_logs = state.recent_logs();
    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));

    let exit_reason = loop {
        flush_local_logs(&mut ui, &state, &mut log_rx, &mut shared_logs);
        let status_snapshot = state.current_status();
        let stats_snapshot = *stats_rx.borrow();
        terminal.draw(|frame| ui.render(frame, &status_snapshot, stats_snapshot, &shared_logs))?;

        tokio::select! {
            _ = shutdown.cancelled() => {
                break TuiExitReason::Quit;
            }
            _ = tick.tick() => {}
            _ = status_rx.changed() => {}
            _ = stats_rx.changed() => {}
            changed = config_rx.changed() => {
                if changed.is_ok() {
                    let latest = config_rx.borrow().clone();
                    if &latest != ui.config() {
                        ui.apply_external_config(latest);
                    }
                }
            }
            log_res = log_rx.recv() => {
                match log_res {
                    Ok(line) => {
                        if shared_logs.len() >= MAX_LOCAL_LOGS {
                            shared_logs.remove(0);
                        }
                        shared_logs.push(line);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        shared_logs = state.recent_logs();
                    }
                    Err(broadcast::error::RecvError::Closed) => {}
                }
            }
            Some(dev_res) = dev_rx.recv() => {
                match dev_res {
                    Ok(devs) => ui.set_devices(devs),
                    Err(err) => {
                        ui.set_devices(Vec::new());
                        ui.push_log(format!("⚠ 设备枚举失败: {err} — 可手输设备名"));
                    }
                }
            }
            maybe_ev = term_events.next() => {
                let Some(Ok(ev)) = maybe_ev else {
                    break TuiExitReason::Quit;
                };
                if let Event::Key(key) = ev
                    && let Some(action) = ui.handle_key(key)
                {
                    match action {
                        TuiAction::SaveConfig(cfg) => {
                            let cfg = *cfg;
                            match save_config(&cfg, config_path.as_deref(), None) {
                                Ok(()) => {
                                    state.publish_config(cfg.clone());
                                    ui.push_log(format!(
                                        "✅ 配置已保存 (push_to_talk={})",
                                        cfg.voice.push_to_talk
                                    ));
                                }
                                Err(err) => {
                                    ui.push_log(format!("❌ 保存失败: {err}"));
                                }
                            }
                        }
                        TuiAction::RefreshDevices => {
                            spawn_device_fetch(Arc::clone(&recorder_factory), dev_tx.clone());
                        }
                        TuiAction::Exit(reason) => {
                            if matches!(reason, TuiExitReason::Background | TuiExitReason::Detach) {
                                persist_tui_exit_config(&state, &mut ui, config_path.as_deref());
                            }
                            flush_local_logs(&mut ui, &state, &mut log_rx, &mut shared_logs);
                            if reason == TuiExitReason::Quit
                                && detach_mode
                                && let Ok(sock) = std::env::var("AUDIO_TALK_SOCK")
                                && !sock.is_empty()
                            {
                                let _ = std::fs::remove_file(sock);
                            }
                            break reason;
                        }
                    }
                }
            }
        }
    };

    Ok(exit_reason)
}

fn spawn_device_fetch(
    factory: Arc<dyn AudioRecorderFactory>,
    tx: mpsc::Sender<Result<Vec<String>, String>>,
) {
    tokio::task::spawn_blocking(move || {
        let res = factory.list_devices().map_err(|e| e.to_string());
        let _ = tx.blocking_send(res);
    });
}

fn build_fields_from_meta(
    defs: &[FieldDef],
    prefix: &str,
    value_fn: impl Fn(&FieldDef) -> String,
) -> Vec<FormField> {
    defs.iter()
        .map(|fd| {
            let val = value_fn(fd);
            let kind = match fd.field_type {
                FieldType::Select => {
                    let opts = if !fd.labels.is_empty() {
                        fd.labels.clone()
                    } else {
                        fd.options.clone()
                    };
                    let idx = opts.iter().position(|o| o == &val).unwrap_or(0);
                    FieldKind::Select { options: opts, idx }
                }
                FieldType::Secret => FieldKind::Text {
                    value: val,
                    secret: true,
                },
                FieldType::Text => FieldKind::Text {
                    value: val,
                    secret: fd.secret,
                },
            };
            FormField {
                key: format!("{prefix}{}", fd.key),
                label: fd.label.clone(),
                help: fd.help.clone(),
                kind,
            }
        })
        .collect()
}

fn config_to_display(val: &str, fd: &FieldDef) -> String {
    for (i, opt) in fd.options.iter().enumerate() {
        if opt == val
            && let Some(label) = fd.labels.get(i)
        {
            return label.clone();
        }
    }
    val.to_string()
}

fn display_to_config(display: &str, fd: &FieldDef) -> String {
    for (i, label) in fd.labels.iter().enumerate() {
        if label == display
            && let Some(opt) = fd.options.get(i)
        {
            return opt.clone();
        }
    }
    display.to_string()
}

fn mask_secret(s: &str) -> String {
    let char_count = s.chars().count();
    if char_count <= 6 {
        "***".to_string()
    } else {
        let prefix: String = s.chars().take(4).collect();
        format!("{prefix}***")
    }
}

fn split_hotwords(s: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in s.split([',', '，', '\n']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn key_event_to_hotkey_str(key: KeyEvent) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("Ctrl".to_string());
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        parts.push("Alt".to_string());
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) && !matches!(key.code, TermKeyCode::Char(_)) {
        parts.push("Shift".to_string());
    }
    if key.modifiers.contains(KeyModifiers::SUPER) || key.modifiers.contains(KeyModifiers::META) {
        parts.push("Super".to_string());
    }

    let key_part = match key.code {
        TermKeyCode::F(n) if (1..=24).contains(&n) => format!("F{n}"),
        TermKeyCode::Enter => "Enter".to_string(),
        TermKeyCode::Tab => "Tab".to_string(),
        TermKeyCode::BackTab => {
            if !parts.iter().any(|p| p == "Shift") {
                parts.push("Shift".to_string());
            }
            "Tab".to_string()
        }
        TermKeyCode::Backspace => "Backspace".to_string(),
        TermKeyCode::Up => "Up".to_string(),
        TermKeyCode::Down => "Down".to_string(),
        TermKeyCode::Left => "Left".to_string(),
        TermKeyCode::Right => "Right".to_string(),
        TermKeyCode::Home => "Home".to_string(),
        TermKeyCode::End => "End".to_string(),
        TermKeyCode::PageUp => "PageUp".to_string(),
        TermKeyCode::PageDown => "PageDown".to_string(),
        TermKeyCode::Insert => "Insert".to_string(),
        TermKeyCode::Delete => "Delete".to_string(),
        TermKeyCode::Char(' ') => "Space".to_string(),
        TermKeyCode::Char(c) => c.to_string(),
        _ => return None,
    };
    parts.push(key_part);
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use ata_asr::BuiltinAsrRegistry;
    use ata_core::{AsrProviderConfig, AsrRegistry, Config};
    use crossterm::event::{KeyCode as TermKeyCode, KeyEvent, KeyModifiers};

    use super::*;

    fn key(code: TermKeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn move_cursor_to(ui: &mut TuiState, target_key: &str) {
        let target_idx = ui
            .fields()
            .iter()
            .position(|f| f.key == target_key)
            .unwrap_or_else(|| panic!("field {target_key} not found"));
        while ui.cursor() < target_idx {
            ui.handle_key(key(TermKeyCode::Char('j')));
        }
        while ui.cursor() > target_idx {
            ui.handle_key(key(TermKeyCode::Char('k')));
        }
        assert_eq!(ui.fields()[ui.cursor()].key, target_key);
    }

    #[test]
    fn tui_builds_dynamic_fields_from_provider_metadata() {
        let registry = BuiltinAsrRegistry::new();
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "my-whisper".to_string(),
            provider_type: "openai-whisper".to_string(),
            default: true,
            api_key: "sk-supersecret123456".to_string(),
            ..Default::default()
        });

        let mut ui = TuiState::new(cfg, registry.all_meta(), vec!["mic-1".into()], false, false);

        // Provider secret field is present and masked when not editing
        let api_idx = ui
            .fields()
            .iter()
            .position(|f| f.key == "p_api_key")
            .expect("p_api_key field missing");
        let displayed = ui.display_value(api_idx);
        assert!(
            !displayed.contains("supersecret123456"),
            "secret should be masked, got: {displayed}"
        );
        assert!(
            displayed.contains("***"),
            "expected mask marker, got: {displayed}"
        );

        // Enter add_provider preview flow
        move_cursor_to(&mut ui, "add_provider");
        ui.handle_key(key(TermKeyCode::Enter)); // enter edit on add_provider
        ui.handle_key(key(TermKeyCode::Enter)); // confirm preview for selected type

        assert!(
            ui.fields().iter().any(|f| f.key.starts_with("new_")),
            "expected preview new_* fields"
        );
        assert!(
            ui.fields().iter().any(|f| f.key == "confirm_add"),
            "expected confirm_add action field"
        );
    }

    #[test]
    fn tui_hotkey_capture_rejects_plain_text_and_accepts_function_key() {
        let registry = BuiltinAsrRegistry::new();
        let mut cfg = Config::default();
        cfg.voice.push_to_talk = "F8".to_string();

        let mut ui = TuiState::new(cfg, registry.all_meta(), vec![], false, false);
        move_cursor_to(&mut ui, "push_to_talk");

        // Enter hotkey capture mode and press plain text key 'A'
        ui.handle_key(key(TermKeyCode::Char('c')));
        let act_bad = ui.handle_key(key(TermKeyCode::Char('A')));
        assert!(act_bad.is_none());
        assert_eq!(ui.config().voice.push_to_talk, "F8");
        assert!(
            ui.local_logs()
                .iter()
                .any(|l| l.contains("普通字符") || l.contains("不支持") || l.contains("无效")),
            "expected warning in logs: {:?}",
            ui.local_logs()
        );

        // Enter capture mode again and press F9 -> updates push_to_talk & emits SaveConfig
        ui.handle_key(key(TermKeyCode::Char('c')));
        let act_ok = ui.handle_key(key(TermKeyCode::F(9)));
        match act_ok {
            Some(TuiAction::SaveConfig(saved)) => {
                assert_eq!(saved.voice.push_to_talk, "F9");
            }
            other => panic!("expected SaveConfig(F9), got {other:?}"),
        }
        assert_eq!(ui.config().voice.push_to_talk, "F9");
    }

    #[test]
    fn tui_external_config_reload_updates_fields_cleanly() {
        let registry = BuiltinAsrRegistry::new();
        let mut cfg = Config::default();
        cfg.asr_providers.push(AsrProviderConfig {
            name: "xf".to_string(),
            provider_type: "xfyun-iat".to_string(),
            default: true,
            ..Default::default()
        });

        let mut ui = TuiState::new(cfg, registry.all_meta(), vec![], false, false);
        // Move cursor to the very last field
        for _ in 0..50 {
            ui.handle_key(key(TermKeyCode::Char('j')));
        }
        let old_len = ui.fields().len();

        // Reload with empty providers (shorter field list) and new hotkey
        let mut next = Config::default();
        next.voice.push_to_talk = "F10".to_string();
        next.voice.mode = "hold".to_string();
        ui.apply_external_config(next);

        assert!(ui.fields().len() < old_len);
        assert!(ui.cursor() < ui.fields().len());
        assert_ne!(ui.fields()[ui.cursor()].kind, FieldKind::Separator);
        let ptt = ui
            .fields()
            .iter()
            .find(|f| f.key == "push_to_talk")
            .unwrap();
        assert_eq!(
            ptt.kind,
            FieldKind::Text {
                value: "F10".to_string(),
                secret: false,
            }
        );
    }

    #[test]
    fn tui_b_key_returns_background_or_detach_and_q_returns_quit() {
        let registry = BuiltinAsrRegistry::new();

        let mut normal_ui =
            TuiState::new(Config::default(), registry.all_meta(), vec![], false, false);
        assert_eq!(
            normal_ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Background))
        );
        assert_eq!(
            normal_ui.handle_key(key(TermKeyCode::Char('q'))),
            Some(TuiAction::Exit(TuiExitReason::Quit))
        );

        let mut detach_ui =
            TuiState::new(Config::default(), registry.all_meta(), vec![], false, true);
        assert_eq!(
            detach_ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Detach))
        );
        assert_eq!(
            detach_ui.handle_key(key(TermKeyCode::Char('q'))),
            Some(TuiAction::Exit(TuiExitReason::Quit))
        );
    }

    #[test]
    fn tui_b_key_commits_uncommitted_edits_for_background_and_detach() {
        let registry = BuiltinAsrRegistry::new();

        // Background mode (detach_mode = false)
        let mut cfg = Config::default();
        cfg.voice.auto_submit = false;
        cfg.voice.hotwords = vec![];
        let mut ui = TuiState::new(cfg, registry.all_meta(), vec![], false, false);

        // Edit hotwords then exit edit mode with Esc (uncommitted!)
        move_cursor_to(&mut ui, "hotwords");
        ui.handle_key(key(TermKeyCode::Char('e')));
        for c in "Wayland, Fedora".chars() {
            ui.handle_key(key(TermKeyCode::Char(c)));
        }
        ui.handle_key(key(TermKeyCode::Esc));

        // Toggle auto_submit then move down with j (uncommitted!)
        move_cursor_to(&mut ui, "auto_submit");
        ui.handle_key(key(TermKeyCode::Char('e')));
        ui.handle_key(key(TermKeyCode::Char(' ')));
        ui.handle_key(key(TermKeyCode::Char('j')));

        assert_eq!(
            ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Background))
        );
        assert_eq!(ui.config().voice.hotwords, vec!["Wayland", "Fedora"]);
        assert!(ui.config().voice.auto_submit);

        // Detach mode (detach_mode = true) also commits uncommitted edits before returning Detach
        let mut cfg2 = Config::default();
        cfg2.voice.stop_delay_ms = 200;
        let mut detach_ui = TuiState::new(cfg2, registry.all_meta(), vec![], false, true);
        move_cursor_to(&mut detach_ui, "stop_delay_ms");
        detach_ui.handle_key(key(TermKeyCode::Char('e')));
        for _ in 0..3 {
            detach_ui.handle_key(key(TermKeyCode::Backspace));
        }
        for c in "450".chars() {
            detach_ui.handle_key(key(TermKeyCode::Char(c)));
        }
        detach_ui.handle_key(key(TermKeyCode::Esc));

        assert_eq!(
            detach_ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Detach))
        );
        assert_eq!(detach_ui.config().voice.stop_delay_ms, 450);

        // Invalid uncommitted hotkey must NOT corrupt ui.config() on 'b'
        let mut cfg3 = Config::default();
        cfg3.voice.push_to_talk = "F8".to_string();
        let mut bad_ui = TuiState::new(cfg3, registry.all_meta(), vec![], false, false);
        move_cursor_to(&mut bad_ui, "push_to_talk");
        bad_ui.handle_key(key(TermKeyCode::Char('e')));
        for _ in 0..2 {
            bad_ui.handle_key(key(TermKeyCode::Backspace));
        }
        bad_ui.handle_key(key(TermKeyCode::Char('A')));
        bad_ui.handle_key(key(TermKeyCode::Esc));

        assert_eq!(
            bad_ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Background))
        );
        assert_eq!(bad_ui.config().voice.push_to_talk, "F8");
    }

    #[test]
    fn tui_set_devices_updates_only_device_field_and_preserves_edits_and_unknown_device() {
        let registry = BuiltinAsrRegistry::new();
        let mut cfg = Config::default();
        cfg.voice.device = "alsa_input.usb-CustomMic".to_string();
        let mut ui = TuiState::new(cfg, registry.all_meta(), vec![], false, false);

        // Open add_provider preview fields
        move_cursor_to(&mut ui, "add_provider");
        ui.handle_key(key(TermKeyCode::Enter));
        ui.handle_key(key(TermKeyCode::Enter));
        assert!(ui.fields().iter().any(|f| f.key.starts_with("new_")));

        // Start actively editing hotwords (do not commit yet)
        move_cursor_to(&mut ui, "hotwords");
        ui.handle_key(key(TermKeyCode::Char('e')));
        for c in "PipeWire".chars() {
            ui.handle_key(key(TermKeyCode::Char(c)));
        }
        assert!(ui.is_editing());

        // Async device enumeration completes with devices that do NOT contain the custom device
        ui.set_devices(vec!["pw-mic-1".to_string(), "pw-mic-2".to_string()]);

        // Active edit and preview fields must remain intact
        assert!(ui.is_editing());
        assert!(ui.fields().iter().any(|f| f.key.starts_with("new_")));
        assert!(ui.fields().iter().any(|f| f.key == "confirm_add"));
        let hotwords_field = ui.fields().iter().find(|f| f.key == "hotwords").unwrap();
        assert_eq!(
            hotwords_field.kind,
            FieldKind::Text {
                value: "PipeWire".to_string(),
                secret: false,
            }
        );

        // Device field switched to Select and preserves the unknown custom device
        let dev_field = ui.fields().iter().find(|f| f.key == "device").unwrap();
        match &dev_field.kind {
            FieldKind::Select { options, idx } => {
                assert_eq!(options[*idx], "alsa_input.usb-CustomMic");
                assert!(options.iter().any(|o| o == "pw-mic-1"));
                assert!(options.iter().any(|o| o == "pw-mic-2"));
            }
            other => panic!("expected Select for device, got {other:?}"),
        }

        // Saving unrelated edit must NOT clobber the custom voice.device
        let act = ui.handle_key(key(TermKeyCode::Enter));
        match act {
            Some(TuiAction::SaveConfig(saved)) => {
                assert_eq!(saved.voice.hotwords, vec!["PipeWire"]);
                assert_eq!(saved.voice.device, "alsa_input.usb-CustomMic");
            }
            other => panic!("expected SaveConfig, got {other:?}"),
        }
    }

    #[test]
    fn tui_local_logs_drained_to_state_do_not_hide_subsequent_live_logs() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let mut log_rx = state.log_rx();
        let mut shared_logs = state.recent_logs();
        let registry = BuiltinAsrRegistry::new();
        let mut ui = TuiState::new(Config::default(), registry.all_meta(), vec![], false, false);

        // Emit 6 local TUI logs (more than the default 5-line log panel height).
        for i in 1..=6 {
            ui.push_log(format!("local-action-{i}"));
        }
        flush_local_logs(&mut ui, &state, &mut log_rx, &mut shared_logs);
        assert!(ui.local_logs().is_empty());

        // Emit a live AppState voice/ASR log afterwards.
        state.push_log("LIVE_VOICE_EVENT_42".to_string());
        flush_local_logs(&mut ui, &state, &mut log_rx, &mut shared_logs);

        // Render into a TestBackend (default log panel has 5 inner lines).
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let status = state.current_status();
        let stats = *state.stats_rx().borrow();
        terminal
            .draw(|frame| ui.render(frame, &status, stats, &shared_logs))
            .unwrap();

        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }
        assert!(
            rendered.contains("LIVE_VOICE_EVENT_42"),
            "live AppState log must be visible in log panel after 6 local TUI logs; rendered:\n{rendered}"
        );
        let pos_local6 = rendered
            .find("local-action-6")
            .expect("expected local-action-6 before live log");
        let pos_live = rendered.find("LIVE_VOICE_EVENT_42").unwrap();
        assert!(
            pos_local6 < pos_live,
            "logs must remain in chronological order"
        );
    }

    #[tokio::test]
    async fn tui_exit_persist_saves_committed_edits_and_publishes_to_state() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let mut cfg_rx = state.config_rx();
        let registry = BuiltinAsrRegistry::new();
        let mut ui = TuiState::new(state.current_config(), registry.all_meta(), vec![], false, false);

        move_cursor_to(&mut ui, "hotwords");
        ui.handle_key(key(TermKeyCode::Char('e')));
        for c in "Hyprland".chars() {
            ui.handle_key(key(TermKeyCode::Char(c)));
        }
        ui.handle_key(key(TermKeyCode::Esc));

        assert_eq!(
            ui.handle_key(key(TermKeyCode::Char('b'))),
            Some(TuiAction::Exit(TuiExitReason::Background))
        );
        persist_tui_exit_config(&state, &mut ui, Some(&cfg_path));

        cfg_rx.changed().await.unwrap();
        assert_eq!(state.current_config().voice.hotwords, vec!["Hyprland"]);
        let on_disk = ata_core::load_config(Some(&cfg_path), None).unwrap();
        assert_eq!(on_disk.voice.hotwords, vec!["Hyprland"]);
    }

    #[tokio::test]
    async fn run_tui_with_shutdown_returns_quit_when_cancelled() {
        struct StubFactory;
        impl AudioRecorderFactory for StubFactory {
            fn start(
                &self,
                _device: Option<&str>,
                _gain: i32,
            ) -> std::io::Result<Box<dyn ata_core::AudioRecorder>> {
                Err(std::io::Error::other("stub"))
            }
            fn list_devices(&self) -> std::io::Result<Vec<String>> {
                Ok(Vec::new())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Config::default(), dir.path().join("stats.json"));
        let shutdown = CancellationToken::new();
        shutdown.cancel();

        let res = run_tui_with_shutdown(
            state,
            Arc::new(BuiltinAsrRegistry::new()),
            Arc::new(StubFactory),
            false,
            false,
            None,
            shutdown,
        )
        .await
        .unwrap();
        assert_eq!(res, TuiExitReason::Quit);
    }
}
