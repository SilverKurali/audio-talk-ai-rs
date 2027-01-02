use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use ata_core::{
    voice_clip::Draft,
    voice_commands::{Action, CommandSet, VoiceCommands},
};
use gtk4::prelude::*;
use libadwaita as adw;

pub(crate) struct CommandEditor {
    pub page: adw::NavigationPage,
    pub save: gtk4::Button,
    nickname: gtk4::Entry,
    phrases: [(Action, gtk4::Entry); Action::ALL.len()],
    sample: gtk4::Entry,
    output: gtk4::Label,
    error: gtk4::Label,
    saved: RefCell<VoiceCommands>,
    updating: Cell<bool>,
}

// Only the text matcher runs here. No microphone, clipboard, history or network.
fn try_phrase(text: &str, rules: &CommandSet) -> String {
    let (spoken, change) = ata_core::rewind::correct_times_with(text, rules);
    let mut draft = Draft::parse_with(&spoken, str::to_owned, rules);
    // The Shell drops an ASR stop after a standalone insertion, while
    // retaining it on a sentence or an escaped command.
    if let [before, after] = draft.parts.as_mut_slice()
        && before.trim().is_empty()
        && after
            .chars()
            .all(|ch| ch.is_whitespace() || "。！？.!?".contains(ch))
    {
        before.clear();
        after.clear();
    }
    let output = draft.history();
    match draft.task {
        Some(ata_core::forms::Task::Pack) if output.trim().is_empty() => {
            return "打开猫猫背包".into();
        }
        Some(ata_core::forms::Task::Pack) => return format!("放进背包 · {output}"),
        Some(ata_core::forms::Task::StartReport) => return "开始填表 · 问题报告".into(),
        _ => {}
    }
    let kind = if draft.hold {
        "暂存纸条"
    } else if draft.summons_companion() {
        "搭档递送"
    } else if draft.requires_shell() {
        "直接预览"
    } else if change.is_some() {
        "语音倒带"
    } else if output != text {
        "原样输入"
    } else {
        "普通听写"
    };
    format!("{kind} · {output}")
}

fn inherited_hint(settings: &VoiceCommands, action: Action, rules: Option<&CommandSet>) -> String {
    if rules.is_some_and(|set| !set.enabled(action)) {
        "与已有口令冲突，请填新说法".into()
    } else {
        settings.inherited(action)
    }
}

fn field(group: &adw::PreferencesGroup, name: &str, max_length: i32) -> gtk4::Entry {
    let line = gtk4::Box::builder()
        .spacing(12)
        .margin_start(14)
        .margin_end(12)
        .margin_top(4)
        .margin_bottom(4)
        .build();
    let caption = gtk4::Label::builder()
        .label(name)
        .xalign(0.0)
        .width_chars(15)
        .build();
    let row = adw::PreferencesRow::builder()
        .child(&line)
        .activatable(false)
        .build();
    let entry = gtk4::Entry::builder()
        .valign(gtk4::Align::Center)
        .width_chars(12)
        .max_length(max_length)
        .hexpand(true)
        .build();
    entry.set_tooltip_text(Some(name));
    entry.connect_icon_press(|entry, position| {
        if position == gtk4::EntryIconPosition::Secondary {
            entry.set_text("");
            entry.grab_focus();
        }
    });
    caption.set_mnemonic_widget(Some(&entry));
    line.append(&caption);
    line.append(&entry);
    group.add(&row);
    entry
}

impl CommandEditor {
    pub fn new(initial: &VoiceCommands) -> Rc<Self> {
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let save = gtk4::Button::builder()
            .label("保存")
            .css_classes(["suggested-action"])
            .build();
        let reset = gtk4::Button::builder()
            .label("恢复默认")
            .css_classes(["flat"])
            .build();
        header.pack_end(&save);
        header.pack_end(&reset);
        toolbar.add_top_bar(&header);
        let error = gtk4::Label::builder()
            .wrap(true)
            .css_classes(["error"])
            .margin_top(6)
            .build();
        toolbar.add_top_bar(&error);
        let content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(10)
            .margin_bottom(8)
            .margin_start(18)
            .margin_end(18)
            .build();
        let buddy = adw::PreferencesGroup::builder()
            .title("搭档口令")
            .description(
                "改称呼，下面四句一起变。自定义整句也可用 @ 代替称呼，例如「@，帮我带上」。",
            )
            .build();
        let plain = adw::PreferencesGroup::builder()
            .title("其他口令")
            .description("每项最多 4 种说法，用 | 分开。")
            .build();
        let nickname = field(&buddy, "搭档称呼", 16);
        nickname.set_placeholder_text(Some("猫猫"));
        let phrases = Action::ALL.map(|kind| {
            let group = match kind {
                Action::Fetch | Action::Hold | Action::Excerpt | Action::Pack => &buddy,
                _ => &plain,
            };
            (kind, field(group, kind.label(), 196))
        });
        let trial = adw::PreferencesGroup::new();
        let sample = field(&trial, "试一句", 240);
        let output = gtk4::Label::builder()
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .xalign(0.0)
            .margin_top(4)
            .css_classes(["dim-label"])
            .build();
        content.append(&buddy);
        content.append(&plain);
        trial.add(&output);
        output.set_lines(3);
        output.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        let clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&content)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        toolbar.set_content(Some(&scroller));
        trial.set_margin_start(18);
        trial.set_margin_end(18);
        let preview = adw::Clamp::builder()
            .maximum_size(760)
            .margin_top(6)
            .margin_bottom(10)
            .child(&trial)
            .build();
        toolbar.add_bottom_bar(&preview);
        let page = adw::NavigationPage::builder()
            .tag("accuracy-commands")
            .title("自定义语音口令")
            .child(&toolbar)
            .build();
        let editor = Rc::new(Self {
            page,
            save,
            nickname,
            phrases,
            sample,
            output,
            error,
            saved: RefCell::new(initial.clone()),
            updating: Cell::new(false),
        });
        for entry in [&editor.nickname, &editor.sample]
            .into_iter()
            .chain(editor.phrases.iter().map(|(_, e)| e))
        {
            let weak = Rc::downgrade(&editor);
            entry.connect_changed(move |e| {
                e.set_icon_from_icon_name(
                    gtk4::EntryIconPosition::Secondary,
                    (!e.text().is_empty()).then_some("edit-clear-symbolic"),
                );
                if let Some(editor) = weak.upgrade() {
                    editor.refresh();
                }
            });
        }
        let weak = Rc::downgrade(&editor);
        reset.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.fill(&VoiceCommands::default());
            }
        });
        let weak = Rc::downgrade(&editor);
        editor.page.connect_hidden(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.sample.set_text("");
            }
        });
        editor.fill(initial);
        editor
    }

    fn fill(&self, cfg: &VoiceCommands) {
        self.updating.set(true);
        self.nickname.set_text(&cfg.nickname);
        for (action, entry) in &self.phrases {
            entry.set_text(cfg.custom(*action));
        }
        self.updating.set(false);
        self.refresh();
    }

    pub fn apply_saved(&self, cfg: &VoiceCommands) {
        if *self.saved.borrow() != *cfg {
            *self.saved.borrow_mut() = cfg.clone();
            self.fill(cfg);
        }
    }

    pub fn values(&self) -> VoiceCommands {
        let [
            fetch,
            excerpt,
            hold,
            insert,
            selection,
            rewind,
            literal,
            pack,
            form,
        ] = self
            .phrases
            .each_ref()
            .map(|(_, e)| e.text().trim().to_owned());
        VoiceCommands {
            nickname: self.nickname.text().trim().to_owned(),
            fetch,
            excerpt,
            hold,
            insert,
            selection,
            rewind,
            literal,
            pack,
            form,
        }
    }

    fn refresh(&self) {
        if self.updating.get() {
            return;
        }
        let settings = self.values();
        let matches = settings.compile();
        for (action, entry) in &self.phrases {
            let hint = inherited_hint(&settings, *action, matches.as_ref().ok());
            entry.set_placeholder_text(Some(&hint));
        }
        self.save
            .set_sensitive(matches.is_ok() && *self.saved.borrow() != settings);
        self.error.set_visible(matches.is_err());
        self.output.set_visible(matches.is_ok());
        match matches {
            Err(message) => self.error.set_text(&message),
            Ok(rules) => {
                let sample = self.sample.text();
                let example = settings
                    .custom(Action::Fetch)
                    .split(['|', '｜'])
                    .next()
                    .unwrap_or_default()
                    .trim();
                let example = if example.is_empty() {
                    settings.inherited(Action::Fetch)
                } else {
                    settings.expand(example).into_owned()
                };
                self.sample
                    .set_placeholder_text(Some(&format!("例如，文档放在，{example}。")));
                if sample.trim().is_empty() {
                    self.output
                        .set_text("输入一句话预览结果，不会打开麦克风或读取剪贴板。");
                } else {
                    self.output.set_text(&try_phrase(sample.trim(), &rules));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_hints_match_the_actual_legacy_vocabulary() {
        let settings = VoiceCommands {
            hold: "@，打个包".into(),
            insert: "提交一个 Bug".into(),
            ..Default::default()
        };
        let compiled = settings.compile().unwrap();
        for action in [Action::Pack, Action::Form] {
            assert!(inherited_hint(&settings, action, Some(&compiled)).contains("冲突"));
        }
        let renamed = VoiceCommands {
            nickname: "星星".into(),
            ..Default::default()
        };
        let compiled = renamed.compile().unwrap();
        assert_eq!(
            inherited_hint(&renamed, Action::Pack, Some(&compiled)),
            "星星，打个包"
        );
        assert_eq!(
            inherited_hint(&renamed, Action::Literal, Some(&compiled)),
            "原样输入"
        );
    }

    #[test]
    fn command_tryout_shows_effects_without_any_real_source() {
        let cfg = VoiceCommands {
            nickname: "小鲸鱼".into(),
            excerpt: "检查这一段 | 看这段代码".into(),
            literal: "原话".into(),
            ..Default::default()
        };
        let rules = cfg.compile().unwrap();
        for (sample, result) in [
            ("小鲸鱼，打个包。", "打开猫猫背包"),
            ("保存失败，小鲸鱼，打个包。", "放进背包 · 保存失败"),
            ("提交一个 Bug。", "开始填表 · 问题报告"),
            ("路径，小鲸鱼，叼过来。", "搭档递送 · 路径〔剪贴板内容〕。"),
            ("小鲸鱼，叼过来。", "搭档递送 · 〔剪贴板内容〕"),
            ("插入刚才那条！", "直接预览 · 〔剪贴板内容〕"),
            (
                "看这段代码，检查死锁。",
                "搭档递送 · 检查死锁。\n〔选中内容〕",
            ),
            ("插入刚才那条", "直接预览 · 〔剪贴板内容〕"),
            ("灵感，小鲸鱼，先帮我拿着", "暂存纸条 · 灵感"),
            ("三点开会，倒带，四点。", "语音倒带 · 四点开会。"),
            ("用草稿，倒带，草稿改成原稿。", "语音倒带 · 用原稿。"),
            ("原话，小鲸鱼，叼过来。", "原样输入 · 小鲸鱼，叼过来。"),
            ("猫猫，叼过来。", "普通听写 · 猫猫，叼过来。"),
        ] {
            assert_eq!(try_phrase(sample, &rules), result);
        }
    }
}
