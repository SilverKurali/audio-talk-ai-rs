//! Local, stateless corrections for an explicit "倒带，四点" in ASR text.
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
        let before = spoken.trim_end_matches(PAUSES);
        if let Some(literal) = rules.strip_literal(before) {
            spoken.truncate(literal.len());
            spoken.push_str(command);
            continue;
        }
        let after = raw[cursor..].trim_start_matches(PAUSES);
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
