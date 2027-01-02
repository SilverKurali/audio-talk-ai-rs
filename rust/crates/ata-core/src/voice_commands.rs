//! Local command vocabulary shared by previews, final delivery and settings.
//! These are never added to an ASR provider's hotwords or prompt.
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, sync::LazyLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Fetch,
    Excerpt,
    Hold,
    Insert,
    Selection,
    Rewind,
    Literal,
    Pack,
    Form,
}

impl Action {
    pub const ALL: [Self; 9] = [
        Self::Fetch,
        Self::Excerpt,
        Self::Hold,
        Self::Insert,
        Self::Selection,
        Self::Rewind,
        Self::Literal,
        Self::Pack,
        Self::Form,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Fetch => "叼来剪贴板",
            Self::Excerpt => "带上选区",
            Self::Hold => "暂存纸条",
            Self::Insert => "插入剪贴板",
            Self::Selection => "插入选中内容",
            Self::Rewind => "语音倒带",
            Self::Literal => "原样输入",
            Self::Pack => "打开背包",
            Self::Form => "开始填表",
        }
    }
}

// Empty overrides inherit the defaults. A complete custom phrase is independent
// of the nickname, so changing the name cannot rewrite a user's own words.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceCommands {
    pub nickname: String,
    pub fetch: String,
    pub excerpt: String,
    pub hold: String,
    pub insert: String,
    pub selection: String,
    pub rewind: String,
    pub literal: String,
    pub pack: String,
    pub form: String,
}

impl VoiceCommands {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn name(&self) -> &str {
        let name = self.nickname.trim();
        if name.is_empty() { "猫猫" } else { name }
    }

    pub fn inherited(&self, action: Action) -> String {
        use Action::*;
        match action {
            Fetch => format!("{}，叼过来", self.name()),
            Excerpt => format!("{}，带上这段", self.name()),
            Hold => format!("{}，先帮我拿着", self.name()),
            Insert => "插入刚才那条".into(),
            Selection => "插入选中内容 | 插入选中的内容".into(),
            Rewind => "倒带".into(),
            Literal => "原样输入".into(),
            Pack => format!("{}，打个包", self.name()),
            Form => "提交一个 Bug".into(),
        }
    }

    pub fn custom(&self, action: Action) -> &str {
        use Action::*;
        match action {
            Fetch => &self.fetch,
            Excerpt => &self.excerpt,
            Hold => &self.hold,
            Insert => &self.insert,
            Selection => &self.selection,
            Rewind => &self.rewind,
            Literal => &self.literal,
            Pack => &self.pack,
            Form => &self.form,
        }
    }

    /// The displayed sample follows the first active phrase, including its
    /// user-chosen name. This also avoids advertising a legacy conflict.
    pub fn example(&self, action: Action) -> Option<String> {
        let set = self.active();
        let custom = self.custom(action).trim();
        let aliases = if custom.is_empty() {
            self.inherited(action)
        } else {
            custom.to_owned()
        };
        aliases
            .split(['|', '｜'])
            .map(|p| self.expand(p).into_owned())
            .find(|s| {
                set.at(s, 0, action == Action::Rewind)
                    .is_some_and(|(kind, _)| kind == action)
            })
    }

    // A leading @ opts a full phrase back into nickname changes. An explicit
    // name stays literal, including when it happens to match the current one.
    pub fn expand<'a>(&self, phrase: &'a str) -> Cow<'a, str> {
        let phrase = phrase.trim();
        match phrase.strip_prefix(['@', '＠']) {
            Some(rest) => Cow::Owned(format!("{}{rest}", self.name())),
            None => Cow::Borrowed(phrase),
        }
    }

    pub fn compile(&self) -> Result<CommandSet, String> {
        let mut set = CommandSet::default();
        if self.name().chars().count() > 16
            || !self
                .name()
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '　'))
        {
            return Err("搭档称呼限 16 个字，可用汉字、字母、数字和空格".into());
        }
        for action in Action::ALL {
            let text = self.custom(action).trim();
            let fallback;
            let text = if text.is_empty() {
                fallback = self.inherited(action);
                &fallback
            } else {
                text
            };
            for (index, alias) in text.split(['|', '｜']).enumerate() {
                if index >= 4 {
                    return Err(format!("「{}」最多可填 4 种说法", action.label()));
                }
                let alias = self.expand(alias);
                if matches!(action, Action::Pack | Action::Form)
                    && alias
                        .trim_end_matches(pause)
                        .chars()
                        .any(|c| pause(c) && !soft_pause(c))
                {
                    return Err(format!(
                        "「{}」口令中间只能用空格、逗号或顿号",
                        action.label()
                    ));
                }
                let word: String = alias
                    .chars()
                    .filter(|&c| !pause(c))
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if !(2..=40).contains(&word.chars().count())
                    || alias.len() > 256
                    || !word.chars().all(char::is_alphanumeric)
                {
                    return Err(format!(
                        "「{}」每种说法限 2 到 40 个字，@ 只能放在开头",
                        action.label()
                    ));
                }
                // Never disable an existing user vocabulary after an upgrade.
                // If an old custom phrase already claimed a new default, omit
                // that default. An explicit new override still reports conflicts.
                if matches!(action, Action::Pack | Action::Form)
                    && self.custom(action).trim().is_empty()
                    && set
                        .rules
                        .iter()
                        .any(|(_, prev)| word.contains(prev) || prev.contains(&word))
                {
                    continue;
                }
                for (other, prev) in &set.rules {
                    if word == *prev {
                        return Err(if *other == action {
                            format!("「{}」有重复说法，空格和标点不区分", action.label())
                        } else {
                            format!(
                                "「{}」和「{}」口令相同，请换一种说法",
                                action.label(),
                                other.label()
                            )
                        });
                    }
                    // A shorter trigger inside a longer one could be interpreted by
                    // different processing passes, including literal and rewind.
                    if *other != action && (word.contains(prev) || prev.contains(&word)) {
                        return Err(format!(
                            "「{}」和「{}」口令互相包含，请换一种说法",
                            action.label(),
                            other.label()
                        ));
                    }
                }
                set.rules.push((action, word));
            }
        }
        set.rules
            .sort_by_key(|(_, word)| std::cmp::Reverse(word.len()));
        Ok(set)
    }

    pub fn active(&self) -> Cow<'static, CommandSet> {
        static DEFAULT: LazyLock<CommandSet> = LazyLock::new(|| {
            VoiceCommands::default()
                .compile()
                .expect("valid default commands")
        });
        if self.is_default() {
            Cow::Borrowed(&DEFAULT)
        } else {
            // Invalid hand-edited settings must not activate a different command.
            Cow::Owned(self.compile().unwrap_or_default())
        }
    }
}

fn soft_pause(c: char) -> bool {
    c.is_whitespace() || "，、,".contains(c)
}

fn pause(c: char) -> bool {
    c.is_whitespace() || "，、,。.!！?？；;：:".contains(c)
}

fn boundary(c: char) -> bool {
    !c.is_ascii_alphanumeric() && !matches!(c, '_' | '/' | '\\' | '-' | '@' | '#')
}

#[derive(Debug, Default, Clone)]
pub struct CommandSet {
    rules: Vec<(Action, String)>,
}

impl CommandSet {
    pub fn enabled(&self, action: Action) -> bool {
        self.rules.iter().any(|(kind, _)| *kind == action)
    }

    pub(crate) fn at(&self, text: &str, pos: usize, rewind: bool) -> Option<(Action, usize)> {
        let rest = &text[pos..];
        let first = rest.chars().next()?.to_ascii_lowercase();
        if !first.is_alphanumeric() || text[..pos].ends_with(['/', '\\', '_', '@', '#']) {
            return None;
        }
        for (action, word) in &self.rules {
            if *action == Action::Literal
                || (*action == Action::Rewind) != rewind
                || !word.starts_with(first)
            {
                continue;
            }
            if first.is_ascii()
                && text[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| !boundary(ch))
            {
                continue;
            }
            let mut tail = rest;
            // New desktop actions are whole requests. A filename, URL or
            // sentence break inside the phrase must not become a request.
            let separator = if matches!(action, Action::Pack | Action::Form) {
                soft_pause
            } else {
                pause
            };
            if !word.chars().all(|expected| {
                tail = tail.trim_start_matches(separator);
                let Some(actual) = tail.chars().next() else {
                    return false;
                };
                tail = &tail[actual.len_utf8()..];
                actual.eq_ignore_ascii_case(&expected)
            }) {
                continue;
            }
            if tail.starts_with(['/', '\\', '_', '@', '#'])
                || tail
                    .strip_prefix('.')
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_alphanumeric()))
                || word.ends_with(|ch: char| ch.is_ascii())
                    && tail.chars().next().is_some_and(|ch| !boundary(ch))
            {
                continue;
            }
            return Some((*action, text.len() - tail.len()));
        }
        None
    }

    pub(crate) fn same_controls(&self, first: &str, second: &str) -> bool {
        fn controls<'a>(
            set: &'a CommandSet,
            text: &'a str,
        ) -> impl Iterator<Item = (Action, &'a str, bool)> {
            text.char_indices().filter_map(move |(pos, _)| {
                let (action, end) = set
                    .at(text, pos, false)
                    .or_else(|| set.at(text, pos, true))?;
                let escaped = set.strip_literal(&text[..pos]).is_some();
                Some((action, &text[pos..end], escaped))
            })
        }
        let mut original = controls(self, first).peekable();
        let has_command = original.peek().is_some();
        if !original.eq(controls(self, second)) {
            return false;
        }
        if !has_command {
            return true;
        }
        // Matching the same trigger words is insufficient. Rewriting a
        // literal marker or a narrated prefix can turn a mention into an action.
        let effect = |raw: &str| {
            let (spoken, rewind) = crate::rewind::correct_times_with(raw, self);
            let draft = crate::voice_clip::Draft::parse_with(&spoken, |_| String::new(), self);
            (rewind.is_some(), draft.hold, draft.task, draft.commands)
        };
        effect(first) == effect(second)
    }

    pub(crate) fn answer<'a>(&self, raw: &'a str) -> (&'a str, bool) {
        // Only an initial literal marker is special inside an answer. A mention
        // of the normal clipboard or bag command must stay ordinary text.
        for (pos, _) in raw.char_indices().take(256).skip(1) {
            if raw[..pos].ends_with(|c: char| c.is_ascii_alphanumeric())
                && raw[pos..].chars().next().is_some_and(|ch| !boundary(ch))
            {
                continue;
            }
            if self
                .strip_literal(&raw[..pos])
                .is_some_and(|p| p.trim().is_empty())
            {
                if raw[pos..]
                    .strip_prefix('.')
                    .is_some_and(|suffix| suffix.starts_with(char::is_alphanumeric))
                {
                    return (raw, false);
                }
                let literal = raw[pos..].trim_start_matches(pause);
                if !literal.is_empty() {
                    return (literal, true);
                }
            }
        }
        (raw, false)
    }

    pub(crate) fn strip_literal<'a>(&self, before: &'a str) -> Option<&'a str> {
        for (action, word) in &self.rules {
            if *action != Action::Literal {
                continue;
            }
            let mut head = before.trim_end_matches(pause);
            if word.chars().rev().all(|expected| {
                head = head.trim_end_matches(pause);
                let Some(actual) = head.chars().next_back() else {
                    return false;
                };
                head = &head[..head.len() - actual.len_utf8()];
                actual.eq_ignore_ascii_case(&expected)
            }) && (!word.starts_with(|ch: char| ch.is_ascii())
                || head.chars().next_back().is_none_or(boundary))
            {
                return Some(head);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_prefix_tracks_nickname_but_unprefixed_aliases_stay_literal() {
        let mut cfg = VoiceCommands {
            excerpt: "@，帮我带上 | ＠帮我戴上 | 选区过来".into(),
            ..Default::default()
        };
        for name in ["猫猫", "小鲸鱼", "Hey Koe"] {
            cfg.nickname = name.to_owned();
            let rules = cfg.compile().unwrap();
            for trigger in [
                format!("{name}帮我带上"),
                format!("{name}，帮我戴上"),
                "选区过来".into(),
            ] {
                let raw = format!("{trigger}，看一下。");
                let draft = crate::voice_clip::Draft::parse_with(&raw, str::to_owned, &rules);
                assert!(draft.needs_selection() && draft.summons_companion());
                assert_eq!(draft.history(), "看一下。\n〔选中内容〕");
            }
        }
        let rules = cfg.compile().unwrap();
        assert!(
            !crate::voice_clip::Draft::parse_with("猫猫帮我戴上", str::to_owned, &rules)
                .requires_shell()
        );
        for bad in [
            "@，叼过来",
            "嘿@小白",
            "@@帮我戴上",
            "@帮我拿着 | Hey Koe 帮我拿着",
        ] {
            cfg.excerpt = bad.into();
            assert!(cfg.compile().is_err(), "{bad}");
        }
    }

    #[test]
    fn command_conflicts_ignore_case_spaces_and_pauses() {
        assert!(VoiceCommands::default().compile().is_ok());
        for s in [
            "插入 刚才，那条",
            "先|重复",
            "……",
            "复制|复 制",
            "fetch|FETCH",
            "ok|go|do|up|we",
            "小白倒带",
            "复制|",
            "值=1",
        ] {
            let cfg = VoiceCommands {
                fetch: s.into(),
                ..Default::default()
            };
            assert!(cfg.compile().is_err(), "{s}");
            assert!(cfg.active().rules.is_empty());
        }
        assert!(
            VoiceCommands {
                nickname: "猫|鱼".into(),
                ..Default::default()
            }
            .compile()
            .is_err()
        );
    }

    #[test]
    fn command_accepts_spaced_english_names_and_leaves_filenames_intact() {
        let settings = VoiceCommands {
            nickname: "Hey Koe".into(),
            fetch: "给我这条".into(),
            ..Default::default()
        };
        let commands = settings.compile().unwrap();
        let parse = |raw: &str| crate::voice_clip::Draft::parse_with(raw, str::to_owned, &commands);
        assert!(parse("HEY KOE，先帮我拿着。").requires_shell());
        for text in [
            "/home/给我这条.md",
            "https://example.test/给我这条",
            "D:\\文件\\给我这条",
            "xHEYKOE带上这段",
        ] {
            assert!(!parse(text).requires_shell(), "{text}");
        }
    }

    #[test]
    fn commands_round_trip_and_old_settings_inherit_original_phrases() {
        let mut cfg: crate::Config = toml::from_str("[voice]\nenabled = true\n").unwrap();
        assert!(cfg.voice.commands.is_default());
        cfg.voice.commands.nickname = "小鲸鱼".into();
        cfg.voice.commands.excerpt = "把这段给我".into();
        let text = toml::to_string(&cfg).unwrap();
        let restored: crate::Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg.voice.commands, restored.voice.commands);
        assert_eq!(
            restored.voice.commands.inherited(Action::Fetch),
            "小鲸鱼，叼过来"
        );
    }
}
