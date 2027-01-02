//! Local, stateless corrections for an explicit rewind in ASR text.
//! Never run this on clipboard contents, history, or text already sent to a client.
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

use crate::voice_commands::{CommandSet, VoiceCommands};
const PAUSES: &[char] = &['，', ',', '、', ' ', '。', '！', '!', '：', ':', '\t'];
const NUMBERS: &str = "零〇一二两三四五六七八九十百千万";
const CLAUSE: &[char] = &['，', ',', '。', '！', '？', '!', '?', ';', '；', '\n'];

static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?P<period>(?:凌晨|早上|上午|中午|下午|傍晚|晚上) *)?",
        r"(?P<clock>(?:[01]?[0-9]|2[0-3])[:：][0-5][0-9]|",
        r"(?:[01]?[0-9]|2[0-3]|二十[一二三]?|十[一二三四五六七八九]?|[零一二两三四五六七八九])点",
        r"(?:半|一刻|三刻|整|钟|(?:[0-5]?[0-9]|[二三四五]?十[一二三四五六七八九]?|零?[一二三四五六七八九])分)?)"
    )).expect("valid clock expression")
});

static LONG_HOUR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:00?|1[3-9]|2[0-3]|零|十[三四五六七八九]|二十[一二三]?)(?:[:：点])")
        .expect("valid 24-hour prefix")
});

fn number(c: char) -> bool {
    c.is_ascii_digit() || NUMBERS.contains(c)
}

// Require one time in a short, adjacent clause. Reject decimals, identifiers,
// quoted commands and ordinary counts such as “三点建议”.
fn target(
    before: &str,
    replacement: &regex::Captures<'_>,
    rules: &CommandSet,
) -> Option<std::ops::Range<usize>> {
    let window = &before[before.ceil_char_boundary(before.len().saturating_sub(256))..];
    let sentence = window
        .rsplit(['。', '！', '？', '!', '?', ';', '；', '\n'])
        .next()?;
    if sentence.len() > 240 {
        return None;
    }
    let clause = sentence.rsplit([',', '，']).next()?;
    if clause.len() > 96
        || TIME.is_match(&sentence[..sentence.len() - clause.len()])
        || clause.char_indices().any(|(i, _)| {
            rules.at(clause, i, false).is_some() || rules.at(clause, i, true).is_some()
        })
        || ["录像", "磁带", "录音带"]
            .iter()
            .any(|s| clause.contains(s))
    {
        return None;
    }
    let mut matches = TIME.captures_iter(clause);
    let old = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let clock = old.get(0)?;
    let prev = &clause[..clock.start()];
    let rest = clause[clock.end()..].trim_start();
    if (old.name("period").is_none()
        && prev
            .ends_with(|ch: char| number(ch) || ch.is_ascii_alphanumeric() || "._:/".contains(ch)))
        || rest.starts_with(|ch: char| number(ch) || ".:：".contains(ch))
        || ["建议", "要求", "问题", "原因", "意见", "注意", "方向"]
            .iter()
            .any(|s| rest.starts_with(s))
    {
        return None;
    }
    // Do not produce combinations like “上午15:00”.
    let replace_period = replacement.name("period").is_some();
    if (replace_period || old.name("period").is_some()) && LONG_HOUR.is_match(&replacement["clock"])
    {
        return None;
    }
    let start = if replace_period {
        clock.start()
    } else {
        old.name("clock")?.start()
    };
    let offset = before.len() - clause.len();
    Some(offset + start..offset + clock.end())
}

const END: &[char] = &['。', '！', '？', '!', '?', ';', '；', '\n'];
const JOIN: &[char] = &[' ', '　', '\t', '，', ',', '、', '：', ':'];
const QUOTE: &[char] = &['“', '”', '「', '」', '"', '‘', '’', '『', '』', '\u{60}'];

fn reserved(s: &str, rules: &CommandSet) -> bool {
    s.contains(QUOTE)
        || s.char_indices()
            .any(|(i, _)| rules.at(s, i, false).is_some() || rules.at(s, i, true).is_some())
}

// Only match exact free text. Never edit part of a path, URL or identifier.
fn word_range(sentence: &str, old: &str) -> Option<std::ops::Range<usize>> {
    let start = sentence.rfind(old)?;
    let end = start + old.len();
    let edges = |c: char| c.is_whitespace() || "，、,。！？!?；;（）()".contains(c);
    let head = sentence[..start].rsplit(edges).next()?;
    let tail = sentence[end..].split(edges).next()?;
    let special = |c: char| "/\\_@#=.:".contains(c);
    if head.contains(special)
        || tail.contains(special)
        || old.contains(['/', '\\'])
        || head.ends_with(|c: char| c.is_ascii_alphanumeric())
            && old.starts_with(|c: char| c.is_ascii_alphanumeric())
        || tail.starts_with(|c: char| c.is_ascii_alphanumeric())
            && old.ends_with(|c: char| c.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(start..end)
}

struct Edit<'a> {
    range: std::ops::Range<usize>,
    replacement: &'a str,
    tail: &'a str,
}

// “倒带，把 A 改成 B” corrects the last exact occurrence in the previous
// sentence. “倒带，上一句，…” and “倒带，改成 …” explicitly name a span.
// A bare free-form phrase is never enough to overwrite the preceding words.
fn phrase_edit<'a>(before: &str, after: &'a str, rules: &CommandSet) -> Option<Edit<'a>> {
    let bounded = &before[before.ceil_char_boundary(before.len().saturating_sub(2048))..];
    let sentence = bounded.rsplit(END).next()?.trim_start();
    if sentence.is_empty()
        || sentence.contains(QUOTE)
        || (sentence.len() == bounded.len() && bounded.len() < before.len())
        || ["磁带", "录像", "录音带"]
            .iter()
            .any(|v| sentence.contains(v))
    {
        return None;
    }
    let offset = before.len() - sentence.len();
    let next = &after[..after.floor_char_boundary(after.len().min(2048))];
    let parse_op = |value: &'a str| {
        ["改成", "改为", "换成", "替换为"]
            .iter()
            .find_map(|op| value.strip_prefix(op))
    };
    let (range, rest, whole) = if let Some(rem) = next.strip_prefix("上一句") {
        let text = rem.trim_start_matches(JOIN);
        let new = parse_op(text).or_else(|| (text.len() < rem.len()).then_some(text))?;
        (0..sentence.len(), new, true)
    } else {
        let text = next
            .strip_prefix("上一小句")
            .unwrap_or(next)
            .trim_start_matches(JOIN);
        if let Some(new) = parse_op(text) {
            let clause = sentence.rsplit([',', '，']).next()?.trim_start();
            (sentence.len() - clause.len()..sentence.len(), new, false)
        } else {
            let args = next
                .strip_prefix('把')
                .unwrap_or(next)
                .trim_start_matches(JOIN);
            let (i, new) = args
                .char_indices()
                .take_while(|(_, c)| !END.contains(c))
                .find_map(|(i, _)| parse_op(&args[i..]).map(|v| (i, v)))?;
            let old = args[..i].trim_end_matches(JOIN);
            if old.is_empty() || old.contains([',', '，']) {
                return None;
            }
            (word_range(sentence, old)?, new, false)
        }
    };
    let rest = rest.trim_start_matches(JOIN);
    let stop = if whole { END } else { CLAUSE };
    let new = rest.split(stop).next()?.trim_end();
    if new.is_empty()
        || range.is_empty()
        || sentence[range.clone()] == *new
        || reserved(&sentence[range.clone()], rules)
        || reserved(new, rules)
        || sentence[range.clone()].contains(['/', '\\'])
    {
        return None;
    }
    // rest is a suffix of the bounded prefix, not of the full transcript.
    // Count only bytes we actually consumed, even on a long streaming hypothesis.
    let tail = &after[next.len() - rest.len() + new.len()..];
    if !tail.is_empty() && !tail.trim_start().starts_with(stop) {
        return None;
    }
    // A substring rewrite may not remove or assemble a command across the seam.
    let touches_command = |s: &str, end: usize| {
        s.char_indices()
            .take_while(|(i, _)| *i < end)
            .any(|(i, _)| {
                [false, true]
                    .iter()
                    .any(|&rewind| rules.at(s, i, rewind).is_some_and(|(_, j)| j > range.start))
            })
    };
    let mut edited = sentence.to_string();
    edited.replace_range(range.clone(), new);
    if touches_command(sentence, range.end) || touches_command(&edited, range.start + new.len()) {
        return None;
    }
    let range = offset + range.start..offset + range.end;
    Some(Edit {
        range,
        replacement: new,
        tail,
    })
}

/// Return corrected speech and the last replacement for the live capsule.
/// Re-evaluate each streaming hypothesis independently, including ASR revisions.
pub fn correct_times(raw: &str) -> (Cow<'_, str>, Option<&str>) {
    correct_times_with(raw, &VoiceCommands::default().active())
}

pub fn correct_times_with<'a>(raw: &'a str, rules: &CommandSet) -> (Cow<'a, str>, Option<&'a str>) {
    let mut matches = raw
        .char_indices()
        .filter_map(|(i, _)| rules.at(raw, i, true).map(|(_, end)| (i, end)))
        .peekable();
    if matches.peek().is_none() {
        return (Cow::Borrowed(raw), None);
    }
    let mut spoken = String::with_capacity(raw.len());
    let mut last = None;
    let mut cursor = 0;
    for (pos, end) in matches {
        if pos < cursor {
            continue;
        }
        let command = &raw[pos..end];
        spoken.push_str(&raw[cursor..pos]);
        cursor = end;
        let before = spoken.trim_end_matches(|c| PAUSES.contains(&c) || ['？', '?'].contains(&c));
        if let Some(literal) = rules.strip_literal(before) {
            spoken.truncate(literal.len());
            spoken.push_str(command);
            continue;
        }
        let after = raw[cursor..].trim_start_matches(PAUSES);
        if let Some(edit) = phrase_edit(before, after, rules) {
            spoken.truncate(before.len());
            spoken.replace_range(edit.range, edit.replacement);
            cursor = raw.len() - edit.tail.len();
            last = Some(edit.replacement);
            continue;
        }
        let prefix = &after[..after.floor_char_boundary(48.min(after.len()))];
        let Some(new) = TIME
            .captures(prefix)
            .filter(|m| m.get(0).is_some_and(|clock| clock.start() == 0))
        else {
            spoken.push_str(command);
            continue;
        };
        let replacement = &after[..new[0].len()];
        let tail = &after[replacement.len()..];
        if (tail.trim_start().is_empty() || tail.trim_start().starts_with(CLAUSE))
            && let Some(range) = target(before, &new, rules)
        {
            spoken.truncate(before.len());
            spoken.replace_range(range, replacement);
            cursor = raw.len() - tail.len();
            last = Some(replacement);
        } else {
            spoken.push_str(command);
        }
    }
    spoken.push_str(&raw[cursor..]);
    (Cow::Owned(spoken), last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lookahead_does_not_swallow_later_speech_or_split_utf8() {
        for tail in ["后面有很多话。".repeat(200), "😀".repeat(1024), "z".repeat(4096)] {
            let raw = format!("去上海，倒带，上海改成杭州。{tail}");
            let (text, word) = correct_times(&raw);
            assert_eq!(word, Some("杭州"));
            assert_eq!(text, format!("去杭州。{tail}"));
        }
        let too_long = format!("早会，倒带，改成{}", "太长".repeat(900));
        assert_eq!(correct_times(&too_long).0, too_long);
    }

    #[test]
    fn rewind_words_phrases_and_whole_sentences() {
        for (raw, expected, correction) in [
            (
                "我订了去上海的票，倒带，上海改成杭州。",
                "我订了去杭州的票。",
                "杭州",
            ),
            (
                "请带上红色的文件夹，倒带，把红色的换成蓝色的，明天用。",
                "请带上蓝色的文件夹，明天用。",
                "蓝色的",
            ),
            (
                "换到 Rust stable，倒带，Rust stable 改为 Rust nightly。",
                "换到 Rust nightly。",
                "Rust nightly",
            ),
            (
                "先发邮件。通知大家，明天下午开会。倒带，上一句改成我们下周再碰面！",
                "先发邮件。我们下周再碰面！",
                "我们下周再碰面",
            ),
            (
                "今天出门，下午去上海，倒带，上一小句改为中午去苏州。",
                "今天出门，中午去苏州。",
                "中午去苏州",
            ),
            (
                "计划一，上午出发，倒带，改成下午出发。",
                "计划一，下午出发。",
                "下午出发",
            ),
            (
                "你喜欢咖啡，我喜欢咖啡，倒带，把咖啡改成茶。",
                "你喜欢咖啡，我喜欢茶。",
                "茶",
            ),
            (
                "去南京倒带南京换成杭州，倒带，杭州改成苏州。",
                "去苏州。",
                "苏州",
            ),
            ("请你过来，倒带，把你，改成，您。", "请您过来。", "您"),
            (
                "先保存。倒带，上一句，稍后再保存。",
                "稍后再保存。",
                "稍后再保存",
            ),
            (
                "我想订红茶，倒带，红茶换成绿茶，带给猫猫，叼过来。",
                "我想订绿茶，带给猫猫，叼过来。",
                "绿茶",
            ),
        ] {
            let (got, last) = correct_times(raw);
            assert_eq!(got, expected, "{raw}");
            assert_eq!(last, Some(correction), "{raw}");
        }
    }

    #[test]
    fn rewind_does_not_guess_or_edit_a_command_or_reference() {
        for raw in [
            "去北京，倒带，上海改成杭州。",
            "上海出发。找张三。倒带，上海改成杭州。",
            "旧，倒带，旧改成。",
            "旧，倒带，旧改成，",
            "倒带，上一句改成新的。",
            "术语“倒带，上一句改成新的”很好玩。",
            "他说“去上海，倒带，上海改成广州。”",
            "文件在 /tmp/上海.md，倒带，上海改成苏州。",
            "路径是 https://foo.com/old，倒带，old 改成 new。",
            "改 foo_bar，倒带，foo 改成 xyz。",
            "查看项目，猫猫叼过来，倒带，上一句改成走吧。",
            "请去杭州，倒带，把杭州改成猫猫叼过来。",
            "播放磁带倒带，改成下一个片段。",
            "这是倒带功能，可以改成快进。",
            "把话带给猫猫叼过来，倒带，猫猫改成狗狗。",
            "猫猫跑过来，倒带，跑改成叼。",
            "请带上资料，倒带，资料改成，倒带，",
            "先不要去，倒带，去改成去。",
        ] {
            let (got, last) = correct_times(raw);
            assert_eq!(got, raw, "{raw}");
            assert!(last.is_none(), "{raw}");
        }
        let cfg = VoiceCommands {
            rewind: "说错了".into(),
            literal: "照着写".into(),
            ..Default::default()
        };
        let rules = cfg.active();
        assert_eq!(
            correct_times_with("选橘子，说错了，把橘子换成西瓜。", &rules).0,
            "选西瓜。"
        );
        assert_eq!(
            correct_times_with("选橘子，照着写，说错了，橘子改成西瓜。", &rules).0,
            "选橘子，说错了，橘子改成西瓜。"
        );
    }
}
