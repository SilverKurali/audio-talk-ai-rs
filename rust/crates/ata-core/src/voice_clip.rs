//! Only final ASR output passes through this parser. Clipboard data never enters it.
use crate::forms::{Target, Task};
use crate::voice_commands::{Action, CommandSet, VoiceCommands};
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Clipboard,
    Selection,
}

#[derive(Default, Serialize)]
pub struct Draft {
    pub parts: Vec<String>,
    pub commands: Vec<String>,
    sources: Vec<Source>,
    animated: Vec<bool>,
    pub hold: bool,
    #[serde(skip)]
    pub task: Option<Task>,
    #[serde(skip)]
    pub(crate) target: Target,
}

#[derive(Serialize)]
pub struct PreviewOptions {
    pub stopped_us: u64,
    pub auto_submit: bool,
    pub history_enabled: bool,
    pub top: bool,
}

fn pause(c: char) -> bool {
    c.is_whitespace() || matches!(c, '，' | ',' | '、')
}

// Guard common ways of quoting a voice command when ASR omits quotes.
// Check only the words immediately before the command, so an actual note
// about e.g. a file can still be packed.
fn narrates_command(before: &str) -> bool {
    let before = before.trim_end_matches(|c| pause(c) || "。！!；;：:".contains(c));
    let lead = ["一遍", "一下", "叫做", "叫", "为", "是"]
        .iter()
        .find_map(|ending| before.strip_suffix(ending))
        .unwrap_or(before)
        .trim_end();
    [
        "口令",
        "命令",
        "指令",
        "触发词",
        "文件名",
        "文件名称",
        "文件叫",
        "名字",
        "介绍",
        "解释",
        "演示",
        "例如",
        "比如",
        "别",
        "不要",
        "这句",
        "这句话",
        "原话",
        "说",
        "重复",
        "复述",
        "念",
        "读作",
        "写作",
        "输入这句",
    ]
    .iter()
    .any(|suffix| lead.ends_with(suffix))
}

impl Draft {
    pub(crate) fn answer(text: &str, literal: bool, target: Target) -> Self {
        Self {
            parts: vec![text.to_owned()],
            task: Some(Task::Answer { literal }),
            target,
            ..Self::default()
        }
    }

    pub fn summons_companion(&self) -> bool {
        self.animated.contains(&true) || self.hold
    }

    pub fn parse(raw: &str, format: impl Fn(&str) -> String) -> Self {
        Self::parse_with(raw, format, &VoiceCommands::default().active())
    }

    pub fn parse_with(raw: &str, format: impl Fn(&str) -> String, rules: &CommandSet) -> Self {
        // The ordinary tidy pass discards a sentence-initial comma. A segment
        // following an insertion is still in the middle of the same sentence.
        let segment = |text: &str, after_slot: bool| {
            if after_slot
                && let Some(mark @ ('，' | ',' | '、' | '；')) = text.trim_start().chars().next()
            {
                let rest = text.trim_start_matches(|c| pause(c) || c == '；');
                let cleaned = format(rest);
                if cleaned.is_empty() || cleaned.starts_with(['。', '！', '？']) {
                    return cleaned;
                }
                return format!("{mark}{cleaned}");
            }
            format(text)
        };
        let mut result = Self::default();
        let mut spoken = String::new();
        let mut start = 0;
        for (i, _) in raw.char_indices() {
            if i < start {
                continue;
            }
            let Some((action, end)) = rules.at(raw, i, false) else {
                continue;
            };
            if matches!(action, Action::Hold | Action::Pack | Action::Form)
                && !raw[end..]
                    .chars()
                    .all(|ch| pause(ch) || matches!(ch, '。' | '！' | '!' | '.'))
            {
                continue;
            }
            let before = raw[start..i].trim_end_matches(pause);
            let command = &raw[i..end];
            if before.ends_with(['“', '‘', '"', '「', '『', '`'])
                && raw[end..]
                    .trim_start()
                    .starts_with(['”', '’', '"', '」', '』', '`'])
            {
                continue;
            }
            let escape_prefix = before.trim_end_matches(|c: char| {
                pause(c) || c.is_ascii_punctuation() || "。！？：；".contains(c)
            });
            if let Some(prefix) = rules.strip_literal(escape_prefix) {
                spoken.push_str(&segment(prefix, start > 0));
                spoken.push_str(command);
            } else if matches!(action, Action::Pack | Action::Form) {
                let prefix = &raw[..i];
                // Form creation is a whole utterance. A voice note for the bag
                // requires a clear pause and no other clipboard instructions.
                if start != 0
                    || !result.commands.is_empty()
                    || (action == Action::Form && !before.is_empty())
                    || (!before.is_empty()
                        && !prefix.ends_with(|c: char| pause(c) || "。！!；;".contains(c)))
                    || narrates_command(before)
                {
                    continue;
                }
                result.task = Some(if action == Action::Pack {
                    Task::Pack
                } else {
                    Task::StartReport
                });
                spoken.push_str(&format(before));
                start = raw.len();
                break;
            } else if action == Action::Hold {
                spoken.push_str(&segment(before, start > 0));
                result.hold = true;
                start = raw.len();
                break;
            } else {
                spoken.push_str(&segment(before, start > 0));
                result.parts.push(std::mem::take(&mut spoken));
                result.commands.push(command.to_owned());
                result
                    .animated
                    .push(matches!(action, Action::Fetch | Action::Excerpt));
                result
                    .sources
                    .push(if matches!(action, Action::Selection | Action::Excerpt) {
                        Source::Selection
                    } else {
                        Source::Clipboard
                    });
            }
            start = end;
        }
        spoken.push_str(&segment(&raw[start..], start > 0));
        result.parts.push(spoken);
        if result.sources == [Source::Selection] && result.animated[0] {
            result.arrange_excerpt();
        }
        result
    }

    // For “猫猫带上这段” at either end, put the request above the untouched
    // excerpt. ASR's final period belongs to the request, never to the code.
    fn arrange_excerpt(&mut self) {
        let [before, after] = self.parts.as_mut_slice() else {
            return;
        };
        let stop = |c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?');
        let rest = after.trim_start_matches(|c| pause(c) || stop(c));
        if before.trim().is_empty() {
            *before = rest.to_owned();
        } else if !rest.is_empty() {
            return;
        } else if !before.ends_with(stop)
            && let Some(mark) = after.chars().find(|&c| stop(c))
        {
            before.push(mark);
        }
        after.clear();
        if !before.is_empty() {
            before.push('\n');
        }
    }

    pub fn history(&self) -> String {
        let mut text = String::new();
        for (i, part) in self.parts.iter().enumerate() {
            text.push_str(part);
            if let Some(source) = self.sources.get(i) {
                text.push_str(match source {
                    Source::Clipboard => "〔剪贴板内容〕",
                    Source::Selection => "〔选中内容〕",
                });
            }
        }
        text
    }

    pub fn needs_selection(&self) -> bool {
        self.sources.contains(&Source::Selection)
    }

    pub fn needs_clipboard(&self) -> bool {
        self.sources.contains(&Source::Clipboard)
    }

    pub fn requires_shell(&self) -> bool {
        self.hold || !self.commands.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.task.is_none()
            && self.commands.is_empty()
            && self.parts.iter().all(|part| part.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_nickname_changes_all_buddy_actions_without_changing_plain_insert() {
        let settings = VoiceCommands {
            nickname: "小鲸鱼".into(),
            ..Default::default()
        };
        let rules = settings.compile().unwrap();
        let parse = |s: &str| Draft::parse_with(s, str::to_owned, &rules);
        let pair = parse("比较，插入刚才那条，和，小 鲸鱼，叼，过来。");
        assert_eq!(pair.history(), "比较〔剪贴板内容〕，和〔剪贴板内容〕。");
        assert_eq!(pair.animated, [false, true]);
        assert_eq!(
            parse("小鲸鱼带上这段，检查锁。").history(),
            "检查锁。\n〔选中内容〕"
        );
        assert!(parse("明天，小鲸鱼，先帮我拿着").hold);
        for s in [
            "猫猫叼过来",
            "猫猫，带上这段",
            "猫猫先帮我拿着",
            "小鲸鱼先帮我拿着这本书",
        ] {
            assert_eq!(parse(s).history(), s);
            assert!(!parse(s).requires_shell());
        }
        assert_eq!(
            parse("原样输入，小鲸鱼，叼过来。").history(),
            "小鲸鱼，叼过来。"
        );
    }

    #[test]
    fn command_full_override_keeps_actions_and_spoken_text_separate() {
        let settings = VoiceCommands {
            nickname: "小白".into(),
            fetch: "Bring it | 快递到".into(),
            insert: "猫猫安静贴".into(),
            excerpt: "帮我带上这段｜帮我戴上这段".into(),
            selection: "手里这条".into(),
            hold: "先放口袋".into(),
            literal: "照着写".into(),
            ..Default::default()
        };
        let rules = settings.compile().unwrap();
        let parse = |s: &str| Draft::parse_with(s, str::to_owned, &rules);
        let pair = parse("猫猫安静贴，和，BRING IT。");
        assert_eq!(pair.animated, [false, true]);
        assert_eq!(serde_json::to_value(&pair).unwrap()["animated"][1], true);
        assert_eq!(parse("快，递到").commands, ["快，递到"]);
        assert!(parse("想法，先放口袋。").hold);
        assert!(parse("插在手里这条后面").needs_selection());
        for s in ["帮我带上这段", "帮我，戴上这段"] {
            let excerpt = parse(&format!("检查锁，{s}。"));
            assert_eq!(excerpt.history(), "检查锁。\n〔选中内容〕");
            assert_eq!(excerpt.animated, [true]);
        }
        for s in [
            "小白叼过来",
            "猫猫叼过来",
            "插入选中内容",
            "bring items",
            "xbringit",
            "介绍「快递到」",
            "src/bringit.rs",
        ] {
            assert!(!parse(s).requires_shell(), "{s}");
        }
        let escaped = parse("照 着写：帮我，戴上这段。");
        assert_eq!(escaped.history(), "帮我，戴上这段。");
        assert!(!escaped.requires_shell());
        assert!(!parse("照着写，先放口袋。").hold);
    }

    #[test]
    fn selection_is_distinct_from_clipboard_and_never_enters_the_history() {
        for text in [
            "猫猫，带上这段，检查并发问题。",
            "检查并发问题，猫猫，带上这段。",
            "检查并发问题。猫猫带上这段！",
        ] {
            let draft = Draft::parse(text, str::to_owned);
            assert_eq!(draft.parts, ["检查并发问题。\n", ""], "{text}");
            assert_eq!(draft.history(), "检查并发问题。\n〔选中内容〕");
            assert!(draft.needs_selection());
            assert!(!draft.needs_clipboard());
            assert!(draft.requires_shell());
            assert_eq!(
                serde_json::to_value(&draft).unwrap()["sources"][0],
                "selection"
            );
        }
        let standalone = Draft::parse("猫猫带上这段。", str::to_owned);
        assert_eq!(standalone.parts, ["", ""]);
        assert!(!standalone.is_empty());
        let both = Draft::parse("比较，插入选中的内容，和，猫猫叼过来。", str::to_owned);
        assert!(both.needs_selection() && both.needs_clipboard());
        assert_eq!(both.history(), "比较〔选中内容〕，和〔剪贴板内容〕。");
        let held = Draft::parse("示例，插入，选中内容，猫猫先帮我拿着。", str::to_owned);
        assert!(held.hold && held.needs_selection());
        assert_eq!(held.history(), "示例〔选中内容〕");
    }

    #[test]
    fn selection_requires_an_explicit_unescaped_command() {
        for plain in [
            "选中内容",
            "带上这段",
            "猫猫带上这",
            "插入选中",
            "介绍“猫猫，带上这段”",
        ] {
            let d = Draft::parse(plain, str::to_owned);
            assert!(!d.requires_shell(), "{plain}");
            assert_eq!(d.history(), plain);
        }
        for cmd in ["猫猫，带上这段", "插入选中内容", "插入选中的内容"] {
            let draft = Draft::parse(&format!("原样输入，{cmd}"), str::to_owned);
            assert!(!draft.requires_shell());
            assert_eq!(draft.history(), cmd);
        }
    }

    #[test]
    fn notes_only_activate_as_an_unescaped_suffix() {
        for raw in ["明天补测试，猫猫，先帮我拿着。", "明天补测试猫猫先帮我拿着"]
        {
            let draft = Draft::parse(raw, str::to_owned);
            assert_eq!(draft.parts, ["明天补测试"]);
            assert!(draft.commands.is_empty());
            assert!(draft.requires_shell());
            assert!(draft.hold);
        }
        let mixed = Draft::parse("路径，猫猫叼过来，猫猫，先帮我拿着！", str::to_owned);
        assert!(mixed.hold);
        assert_eq!(mixed.parts, ["路径", ""]);
        assert_eq!(mixed.commands, ["猫猫叼过来"]);
        let literal = Draft::parse("原样输入：猫猫，先帮我拿着。", str::to_owned);
        assert!(!literal.requires_shell());
        assert_eq!(literal.history(), "猫猫，先帮我拿着。");
        for text in [
            "猫猫先帮我拿着这本书",
            "介绍“猫猫，先帮我拿着”",
            "先帮我拿着",
        ] {
            let draft = Draft::parse(text, str::to_owned);
            assert!(!draft.requires_shell());
            assert_eq!(draft.history(), text);
        }
        assert!(Draft::parse("猫猫，先帮我拿着", str::to_owned).is_empty());
    }

    #[test]
    fn voice_clip_separates_commands_before_correction() {
        let draft = Draft::parse(
            "交接文挡放在，猫猫，叼过来，里面有下一步计划。",
            |s| s.replace("文挡", "文档").replace("猫猫", "不可替换"),
        );
        assert_eq!(draft.parts, ["交接文档放在", "，里面有下一步计划。"]);
        assert_eq!(draft.commands, ["猫猫，叼过来"]);
        assert_eq!(
            draft.history(),
            "交接文档放在〔剪贴板内容〕，里面有下一步计划。"
        );
    }

    #[test]
    fn voice_clip_escaped_command_accepts_asr_punctuation() {
        for command in ["插入刚才那条", "猫猫，叼过来"] {
            for separator in ["：", "。", "！", "，", " ", ": ", "？"] {
                let text = format!("原样输入{separator}{command}");
                let draft = Draft::parse(&text, str::to_owned);
                assert!(draft.commands.is_empty(), "{text}");
                assert_eq!(draft.history(), command);
            }
        }
    }

    #[test]
    fn voice_clip_ordinary_escaped_and_repeated() {
        for ordinary in ["猫猫，叼", "插入刚才那", "原样输入别的词", "  保持原文  "]
        {
            assert_eq!(Draft::parse(ordinary, str::to_owned).history(), ordinary);
        }
        let draft = Draft::parse("请说，原样输入，猫猫，叼过来。", str::to_owned);
        assert!(draft.commands.is_empty());
        assert_eq!(draft.history(), "请说，猫猫，叼过来。");
        let draft = Draft::parse("比较，插入 刚才那条，和，猫猫叼过来", str::to_owned);
        assert_eq!(draft.commands, ["插入 刚才那条", "猫猫叼过来"]);
        assert_eq!(draft.parts, ["比较", "，和", ""]);
    }
}
