//! Built-in vocabulary and delivery receipts for local corrections. Personal
//! pairs are validated and persisted separately from the fixed vocabulary.
use crate::{
    TextReplacement,
    project::{Book, Scope, Word},
};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

pub(crate) const TERMS: &[(&str, &str)] = &[
    ("微蓝", "Wayland"),
    ("威兰", "Wayland"),
    ("维兰", "Wayland"),
    ("派森", "Python"),
    ("道客", "Docker"),
    ("多克", "Docker"),
    ("吉特哈布", "GitHub"),
    ("吉特", "Git"),
    ("拉斯特", "Rust"),
    ("派普外尔", "PipeWire"),
    ("派普威尔", "PipeWire"),
    ("菲多拉", "Fedora"),
    ("费多拉", "Fedora"),
    ("里纳克斯", "Linux"),
    ("扣得克斯", "Codex"),
    ("扣德克斯", "Codex"),
    ("扣衣", "Koe"),
    ("迪普西克", "DeepSeek"),
    ("杰米奈", "Gemini"),
    ("克劳德", "Claude"),
    ("泰普斯克里普特", "TypeScript"),
    ("瑞迪斯", "Redis"),
    ("恩吉欧艾克斯", "Nginx"),
    ("提西皮", "TCP"),
    ("诶皮艾", "API"),
];

pub(crate) const VERBS: &[&str] = &[
    "切换到",
    "切到",
    "换成",
    "换到",
    "安装",
    "卸载",
    "使用",
    "改用",
    "启用",
    "停用",
    "调用",
    "运行",
    "启动",
    "打开",
    "配置",
    "部署",
    "升级",
    "更新",
    "修复",
    "编译",
    "测试",
    "调试",
    "重启",
    "支持",
    "基于",
    "检查",
    "用",
];

// Long forms precede their suffixes. A correction learned with 用 must
// never silently carry over to 使用 or 调用.
pub(crate) fn preceding_verb(head: &str) -> &'static str {
    VERBS
        .iter()
        .copied()
        .find(|verb| head.ends_with(verb))
        .unwrap_or("")
}

// Keep the original span available to apply_text_replacements. ASCII token
// rules also cover different casing. Literal rules can span a whole phrase.
pub(crate) fn manual_match(raw: &str, pos: usize, alias: &str, from: &str) -> bool {
    if from.trim().is_empty() || from.len() > raw.len() {
        return false;
    }
    if from
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return alias.split(han).any(|part| part.eq_ignore_ascii_case(from));
    }
    // A literal can overlap either edge by up to its byte length minus one.
    let margin = from.len() - 1;
    let first = raw.ceil_char_boundary(pos.saturating_sub(margin));
    let last = raw.floor_char_boundary((pos + alias.len() + margin).min(raw.len()));
    raw[first..last].contains(from)
}

static ALIASES: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = TERMS
        .iter()
        .map(|(word, _)| regex::escape(word))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&pattern).expect("fixed resay vocabulary")
});

type Key = (&'static str, &'static str);

/// Coordinates always refer to the initial transcript. A personal spelling
/// may itself sound like another word, but is never corrected a second time.
pub(crate) struct Edit<'a> {
    verb_start: usize,
    start: usize,
    end: usize,
    spelling: Spelling<'a>,
}

enum Spelling<'a> {
    Literal,
    Personal(&'a str, Option<Word>),
    Builtin(&'static str, Option<Key>),
}

impl<'a> Edit<'a> {
    pub(crate) fn personal(
        verb_start: usize,
        start: usize,
        end: usize,
        term: &'a str,
        sample: Option<Word>,
    ) -> Self {
        Self {
            verb_start,
            start,
            end,
            spelling: Spelling::Personal(term, sample),
        }
    }
}

#[derive(Default)]
pub(crate) struct Memory {
    generation: u64,
    counts: HashMap<Key, u8>,
    pub(crate) book: Book,
}

#[derive(Default)]
pub(crate) struct Evidence {
    generation: u64,
    keys: HashSet<Key>,
    samples: Vec<Word>,
    private: bool,
}

impl Evidence {
    pub(crate) fn local_only(&self) -> bool {
        self.private
    }

    pub(crate) fn restrict(&mut self, scope: &Scope, allow_learning: bool) {
        self.private |= !scope.name.is_empty();
        if !allow_learning || self.generation != scope.epoch {
            self.keys.clear();
            self.samples.clear();
        }
    }

    /// If a rewind or a manual rule removed an occurrence, an unrelated
    /// earlier mention of the same word must not count as confirmation.
    pub(crate) fn retain_delivered(&mut self, before: &str, after: &str) {
        let retained = |verb: &str, term: &str| {
            let count = |text: &str| {
                text.match_indices(verb)
                    .filter(|&(start, _)| {
                        text[start + verb.len()..]
                            .trim_start_matches(horizontal)
                            .strip_prefix(term)
                            .is_some_and(boundary)
                    })
                    .count()
            };
            let n = count(after);
            n > 0 && n >= count(before)
        };
        self.samples.retain(|word| retained(&word.verb, &word.term));
        self.keys.retain(|&(verb, alias)| {
            TERMS
                .iter()
                .find(|(key, _)| *key == alias)
                .is_some_and(|(_, term)| retained(verb, term))
        });
    }
}

pub struct Retake<'a> {
    pub text: Cow<'a, str>,
    pub term: Option<&'static str>,
    local_term: Option<String>,
    pub(crate) evidence: Evidence,
}

impl<'a> Retake<'a> {
    pub fn hint(&self) -> Option<&str> {
        self.local_term.as_deref().or(self.term)
    }

    pub(crate) fn unchanged(raw: &'a str) -> Self {
        Self {
            text: Cow::Borrowed(raw),
            term: None,
            local_term: None,
            evidence: Evidence::default(),
        }
    }
}

pub(crate) fn horizontal(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '　')
}

fn pause(ch: char) -> bool {
    horizontal(ch) || matches!(ch, '，' | ',')
}

pub(crate) fn han(ch: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&ch)
}

// Do not consume part of a filename, URL, command line option or identifier.
pub(crate) fn boundary(s: &str) -> bool {
    let Some(c) = s.chars().next() else {
        return true;
    };
    c.is_whitespace()
        || han(c)
        || "，。！？；：,!?;、".contains(c)
        || (c == '.' && s[1..].chars().next().is_none_or(char::is_whitespace))
}

fn repeated<'a>(tail: &'a str, verb: &str, term: &str) -> Option<&'a str> {
    let mut rest = tail.trim_start_matches(pause);
    let standalone = verb.is_empty() && !rest.starts_with("不对");
    if let Some(after) = rest.strip_prefix("不对") {
        rest = after.trim_start_matches(pause);
        if let Some(after) = rest.strip_prefix('是') {
            rest = after.trim_start_matches(pause);
        }
    } else if verb.is_empty() && rest.len() == tail.len() {
        // Some engines join CJK and Latin words without adding a pause.
        // Require a technical verb before interpreting that as a retake.
        return None;
    }
    if !verb.is_empty()
        && let Some(after) = rest.strip_prefix(verb)
    {
        rest = after.trim_start_matches(horizontal);
    }
    // Accept split syllables and spelled-out acronyms. Preserve trailing space.
    for b in term.bytes() {
        rest = rest.trim_start_matches(horizontal);
        if !rest.as_bytes().first()?.eq_ignore_ascii_case(&b) {
            return None;
        }
        rest = &rest[1..];
    }
    if standalone
        && !rest
            .trim_matches([' ', '。', '！', '？', '!', '?', '.'])
            .is_empty()
    {
        return None;
    }
    boundary(rest).then_some(rest)
}

// An incomplete or conflicting second attempt must never be "fixed" by
// a previous success. Also exclude technical-looking filename prefixes.
pub(crate) fn technical_end(tail: &str, alias: &str) -> bool {
    let tail = tail.trim_start_matches(horizontal);
    if tail.starts_with(['，', ',']) {
        let next = tail.trim_start_matches(pause);
        return next.starts_with(han) && !next.starts_with("不对") && !next.starts_with(alias);
    }
    if tail.is_empty() || tail.starts_with(['。', '？', '！', '；', '?', '!', ';', '\n']) {
        return true;
    }
    [
        "会话", "服务", "环境", "版本", "项目", "接口", "桌面", "窗口", "协议", "配置", "脚本",
        "应用",
    ]
    .iter()
    .any(|s| tail.strip_prefix(s).is_some_and(boundary))
}

// Use the literal names of the fixed entries instead of positional indices.
// A new version may reorder or drop terms. Never accept arbitrary replacements.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u8,
    pairs: Vec<(String, String, u8)>,
}

impl Memory {
    pub(crate) fn load(path: &Path) -> Self {
        let read = || -> Option<Self> {
            let meta = fs::symlink_metadata(path).ok()?;
            if !meta.is_file() || meta.len() > 65_536 {
                return None;
            }
            let saved: Saved = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
            if saved.version != 1 || saved.pairs.len() > TERMS.len() * VERBS.len() {
                return None;
            }
            let mut memory = Self::default();
            for (verb, alias, n) in saved.pairs {
                let verb = VERBS.iter().copied().find(|&word| word == verb)?;
                let (alias, _) = TERMS.iter().copied().find(|(word, _)| *word == alias)?;
                if !(1..=2).contains(&n) || memory.counts.insert((verb, alias), n).is_some() {
                    return None;
                }
            }
            Some(memory)
        };
        read().unwrap_or_default()
    }

    pub(crate) fn encoded(&self) -> Option<Vec<u8>> {
        if self.counts.is_empty() {
            return None;
        }
        let mut pairs: Vec<_> = self
            .counts
            .iter()
            .map(|(&(verb, alias), &n)| (verb.to_owned(), alias.to_owned(), n))
            .collect();
        pairs.sort_unstable();
        Some(serde_json::to_vec(&Saved { version: 1, pairs }).expect("built-in resay vocabulary"))
    }

    pub(crate) fn forget_file(path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.generation
    }

    pub(crate) fn invalidate_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn clear(&mut self) {
        self.invalidate_pending();
        self.counts.clear();
        self.book = Book::default();
    }

    pub(crate) fn accept(&mut self, evidence: Evidence) -> bool {
        // An output operation may still be in flight when the user clears memory.
        if self.generation != evidence.generation {
            return false;
        }
        let mut changed = self.book.learn(evidence.samples);
        for key in evidence.keys {
            let n = self.counts.entry(key).or_default();
            changed |= *n < 2;
            *n = (*n + 1).min(2);
        }
        changed
    }

    pub(crate) fn rewrite<'a>(
        &self,
        raw: &'a str,
        manual: &[TextReplacement],
        commands: &crate::voice_commands::CommandSet,
        scope: &Scope,
    ) -> Retake<'a> {
        let mut result = Retake::unchanged(raw);
        result.evidence.private = !scope.name.is_empty();
        if raw.len() > 8192
            || raw.contains([
                '“', '”', '「', '」', '"', '\'', '‘', '’', '『', '』', '\u{60}',
            ])
        {
            return result;
        }
        let mut edits = self.book.edits(raw, scope, manual);
        const PATH_CHARS: [char; 8] = ['/', '\\', '@', '#', '=', '_', ':', '.'];
        let possible_path = raw.contains(PATH_CHARS);
        for m in ALIASES.find_iter(raw) {
            let prefix = raw[..m.start()].trim_end_matches(horizontal);
            let (alias, term) = TERMS
                .iter()
                .copied()
                .find(|(word, _)| *word == m.as_str())
                .unwrap();
            let verb = preceding_verb(prefix);
            let leader = &prefix[..prefix.len() - verb.len()];
            let after = &raw[m.end()..];
            let literal = commands.strip_literal(leader);
            let context = literal.unwrap_or(leader);
            let key = (verb, alias);
            let repeat = repeated(after, verb, term).filter(|_| {
                !verb.is_empty()
                    || context.trim().is_empty()
                    || after.trim_start_matches(pause).starts_with("不对")
            });
            let learned = scope.name.is_empty()
                && self.counts.get(&key) == Some(&2)
                && technical_end(after, alias);
            if repeat.is_none() && !learned {
                continue;
            }
            // Avoid rescanning a long unpunctuated prefix per alias.
            if possible_path
                && context
                    .rsplit(|c: char| c.is_whitespace() || "，。！？,!?；;".contains(c))
                    .next()
                    .is_some_and(|previous| previous.contains(PATH_CHARS))
                || manual.iter().any(|r| {
                    manual_match(raw, m.start(), alias, &r.from)
                        && (r.from != alias || r.to != term)
                })
            {
                continue;
            }
            let retake = (repeat.is_some() && !verb.is_empty()).then_some(key);
            edits.push(Edit {
                verb_start: leader.len(),
                start: m.start(),
                end: raw.len() - repeat.unwrap_or(after).len(),
                spelling: Spelling::Builtin(term, retake),
            });
        }
        if edits.is_empty() {
            return result;
        }

        // Reserve the marker and its target together, before a personal
        // spelling of the marker itself can consume it.
        for edit in &mut edits {
            if let Some(before) = commands.strip_literal(&raw[..edit.verb_start]) {
                edit.start = before.len();
                edit.spelling = Spelling::Literal;
            }
        }
        // Prefer a full retake over a spelling change at the same offset.
        // For equal lengths the user's entry was added first and wins.
        edits.sort_by_key(|edit| (edit.start, std::cmp::Reverse(edit.end)));
        let mut out = String::with_capacity(raw.len());
        let mut cursor = 0;
        for Edit {
            verb_start,
            start,
            end,
            spelling,
        } in edits
        {
            if start < cursor {
                continue;
            }
            let (term, sample) = match spelling {
                Spelling::Literal => {
                    out.push_str(&raw[cursor..start]);
                    out.push_str(&raw[verb_start..end]);
                    cursor = end;
                    continue;
                }
                Spelling::Personal(term, sample) => {
                    result.local_term = Some(term.to_owned());
                    result.evidence.private = true;
                    (term, sample)
                }
                Spelling::Builtin(term, key) => {
                    result.term = Some(term);
                    let sample = key.and_then(|(verb, alias)| {
                        if scope.name.is_empty() {
                            result.evidence.keys.insert((verb, alias));
                            None
                        } else {
                            Some(Word::sample(&scope.name, verb, alias, term))
                        }
                    });
                    (term, sample)
                }
            };
            out.push_str(&raw[cursor..start]);
            if term.is_ascii() && out.ends_with(han) {
                out.push(' ');
            }
            out.push_str(term);
            if term.is_ascii() && raw[end..].starts_with(han) {
                out.push(' ');
            }
            cursor = end;
            if let Some(sample) = sample {
                // A repeated clause in one recording only counts once.
                let samples = &mut result.evidence.samples;
                samples.retain(|w| w.verb != sample.verb || w.alias != sample.alias);
                samples.push(sample);
            }
        }

        out.push_str(&raw[cursor..]);
        // Corrections may coexist with an actual spoken clipboard or rewind
        // command, but must never create, remove, or rewrite one.
        if !commands.same_controls(raw, &out) {
            let mut unchanged = Retake::unchanged(raw);
            unchanged.evidence.private = !scope.name.is_empty();
            return unchanged;
        }
        result.text = Cow::Owned(out);
        result.evidence.generation = self.generation;
        result
    }
}
