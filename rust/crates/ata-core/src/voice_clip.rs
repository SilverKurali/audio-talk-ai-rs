//! Only final ASR output passes through this parser. Clipboard data never enters it.
use serde::Serialize;

#[derive(Default, Serialize)]
pub struct Draft {
    pub parts: Vec<String>,
    pub commands: Vec<String>,
    #[serde(skip)]
    pub hold: bool,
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

/// Returns the byte offset after the match, allowing ASR pauses between syllables.
fn phrase(s: &str, words: &str) -> Option<usize> {
    let mut tail = s;
    for c in words.chars() {
        tail = tail
            .trim_start_matches(|p| pause(p) || matches!(p, '。' | '！' | '!'))
            .strip_prefix(c)?;
    }
    Some(s.len() - tail.len())
}

impl Draft {
    pub fn parse(raw: &str, format: impl Fn(&str) -> String) -> Self {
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
        for (i, c) in raw.char_indices() {
            if i < start || !matches!(c, '猫' | '插') {
                continue;
            }
            let tail = &raw[i..];
            let hold = phrase(tail, "猫猫先帮我拿着").filter(|&n| {
                tail[n..]
                    .chars()
                    .all(|ch| pause(ch) || matches!(ch, '。' | '！' | '!' | '.'))
            });
            let words = if c == '猫' {
                "猫猫叼过来"
            } else {
                "插入刚才那条"
            };
            let Some(len) = hold.or_else(|| phrase(tail, words)) else {
                continue;
            };
            let before = raw[start..i].trim_end_matches(pause);
            let command = &raw[i..i + len];
            let escape_prefix = before.trim_end_matches(|c: char| {
                pause(c) || c.is_ascii_punctuation() || "。！？：；".contains(c)
            });
            if let Some(prefix) = escape_prefix.strip_suffix("原样输入") {
                spoken.push_str(&segment(prefix, start > 0));
                spoken.push_str(command);
            } else if hold.is_some() {
                spoken.push_str(&segment(before, start > 0));
                result.hold = true;
                start = raw.len();
                break;
            } else {
                spoken.push_str(&segment(before, start > 0));
                result.parts.push(std::mem::take(&mut spoken));
                result.commands.push(command.to_owned());
            }
            start = i + len;
        }
        spoken.push_str(&segment(&raw[start..], start > 0));
        result.parts.push(spoken);
        result
    }

    pub fn history(&self) -> String {
        self.parts.join("〔剪贴板内容〕")
    }

    pub fn requires_shell(&self) -> bool {
        self.hold || !self.commands.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.parts.iter().all(|part| part.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
