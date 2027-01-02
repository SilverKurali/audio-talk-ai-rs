//! One source of truth for the voice page's next action.
use std::cell::Cell;
use std::rc::Rc;

use ata_core::{Config, VoiceState, VoiceStatus};
use gtk4::{pango, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Doctor,
    Engine,
    Commands,
    None,
}

struct Hint {
    badge: &'static str,
    headline: String,
    detail: String,
    action: Action,
}

fn hint_for(cfg: &Config, status: &VoiceStatus, healthy: bool) -> Hint {
    let key = match cfg.voice.push_to_talk.trim() {
        "" => "F9",
        name => name,
    };
    let hold = cfg.voice.mode == "hold";
    let stop = if hold {
        format!("松开 {key} 停止")
    } else {
        format!("再按 {key} 停止")
    };
    let idle = status.state == VoiceState::Idle;
    let (badge, headline, detail, action) = if idle && !healthy {
        (
            "热键已暂停",
            "检查输入环境".into(),
            "有必需项尚未就绪，修复后可在诊断页重新检查。".into(),
            Action::Doctor,
        )
    } else if idle && !cfg.voice.enabled {
        (
            "已暂停",
            "语音输入已关闭".into(),
            "打开下方的语音输入开关，即可恢复热键。".into(),
            Action::Commands,
        )
    } else if idle && cfg.resolve_active_asr_provider().is_none() {
        (
            "首次设置",
            "选择语音引擎".into(),
            "配置好识别服务，就可以在任意输入框里说话。".into(),
            Action::Engine,
        )
    } else {
        match status.state {
            VoiceState::Idle => {
                let verb = if hold { "按住" } else { "按下" };
                let destination = if cfg.voice.auto_submit {
                    "文字自动填入当前输入框"
                } else {
                    "文字会复制到剪贴板"
                };
                (
                    "已就绪",
                    format!("{verb} {key}，开始说话"),
                    format!("{stop}，{destination}。"),
                    Action::Commands,
                )
            }
            VoiceState::Connecting => (
                "正在连接",
                "正在准备麦克风".into(),
                status.detail.clone(),
                Action::None,
            ),
            VoiceState::Recording => (
                "录音中",
                "正在听你说".into(),
                format!("{stop}，按 Esc 取消。"),
                Action::None,
            ),
            VoiceState::StoppingDelayed => (
                "即将停止",
                "正在收录尾音".into(),
                status.detail.clone(),
                Action::None,
            ),
            VoiceState::Stopping => (
                "识别中",
                "正在整理文字".into(),
                status.detail.clone(),
                Action::None,
            ),
            VoiceState::Error => (
                "需要处理",
                "识别遇到问题".into(),
                status.detail.clone(),
                Action::None,
            ),
        }
    };
    Hint {
        badge,
        headline,
        detail,
        action,
    }
}

pub(crate) struct VoiceHome {
    pub card: gtk4::Box,
    pub controls: gtk4::Box,
    badge: gtk4::Label,
    heading: gtk4::Label,
    detail: gtk4::Label,
    action: Rc<Cell<Action>>,
    next: gtk4::Button,
}

impl VoiceHome {
    pub fn new(doctor: Rc<dyn Fn()>, engine: Rc<dyn Fn()>, commands: Rc<dyn Fn()>) -> Self {
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .css_classes(["koe-hero"])
            .build();
        let copy = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::Center)
            .spacing(5)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(22)
            .hexpand(true)
            .build();
        let badge = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .css_classes(["koe-state"])
            .build();
        let heading = gtk4::Label::builder()
            .xalign(0.)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["koe-headline"])
            .build();
        let detail = gtk4::Label::builder()
            .xalign(0.)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["koe-detail"])
            .build();
        let controls = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .margin_top(6)
            .build();
        let action = Rc::new(Cell::new(Action::None));
        let next = gtk4::Button::builder().css_classes(["koe-next"]).build();
        let choice = action.clone();
        next.connect_clicked(move |_| match choice.get() {
            Action::Doctor => doctor(),
            Action::Engine => engine(),
            Action::Commands => commands(),
            Action::None => {}
        });
        controls.append(&next);
        copy.append(&badge);
        copy.append(&heading);
        copy.append(&detail);
        copy.append(&controls);
        card.append(&copy);
        card.append(&crate::companions::picker());
        Self {
            card,
            controls,
            badge,
            heading,
            detail,
            action,
            next,
        }
    }

    pub fn sync(&self, cfg: &Config, status: &VoiceStatus, healthy: bool) {
        let hint = hint_for(cfg, status, healthy);
        self.badge.set_text(hint.badge);
        self.heading.set_text(&hint.headline);
        self.detail.set_text(&hint.detail);
        self.action.set(hint.action);
        self.next.set_visible(hint.action != Action::None);
        self.next.set_label(match hint.action {
            Action::Doctor => "查看诊断",
            Action::Engine => "配置引擎",
            Action::Commands => "自定义口令",
            Action::None => "",
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_shows_the_effective_trigger_and_destination() {
        let mut cfg = Config::default();
        let status = VoiceStatus::default();
        let hint = hint_for(&cfg, &status, false);
        assert_eq!(hint.action, Action::Doctor);
        let hint = hint_for(&cfg, &status, true);
        assert_eq!(hint.action, Action::Engine);
        cfg.voice.app_key = "demo".into();
        cfg.voice.access_key = "demo".into();
        cfg.voice.push_to_talk = "Alt+F8".into();
        cfg.voice.mode = "hold".into();
        cfg.voice.auto_submit = false;
        let hint = hint_for(&cfg, &status, true);
        assert_eq!(hint.action, Action::Commands);
        assert!(hint.headline.contains("按住 Alt+F8"));
        assert!(hint.detail.contains("剪贴板"));
        cfg.voice.mode = "toggle".into();
        cfg.voice.push_to_talk.clear();
        let hint = hint_for(&cfg, &status, true);
        assert!(hint.headline.contains("按下 F9"));
        cfg.voice.enabled = false;
        let hint = hint_for(&cfg, &status, true);
        assert!(!hint.headline.contains("F9"));
    }

    #[test]
    fn home_never_shows_launch_instructions_during_recording_or_retry() {
        let cfg = Config::default();
        let mut status = VoiceStatus {
            state: VoiceState::Recording,
            ..Default::default()
        };
        let hint = hint_for(&cfg, &status, true);
        assert_eq!(hint.action, Action::None);
        assert!(hint.detail.contains("停止"));
        status.state = VoiceState::Error;
        status.detail = "重连超时".into();
        let hint = hint_for(&cfg, &status, true);
        assert_eq!(hint.action, Action::None);
        assert_eq!(hint.detail, "重连超时");
    }
}
