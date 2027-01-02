//! Small, offline spelling hints. A scope is copied at mic start and travels
//! with that recording, including when a backup recognizer finishes it.
use crate::{
    TextReplacement, VoiceConfig,
    resay::{
        Edit, TERMS, VERBS, boundary, han, horizontal, manual_match, preceding_verb, technical_end,
    },
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::Path, sync::LazyLock};

const MAX_WORDS: usize = 256;
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
    // Match the Shell's projectHint.js, including markers after a separator.
    Regex::new(concat!(
        r"(?i-u:github_pat_|password|secret|^private|[0-9]{6}|[a-z0-9]{28})|密码|口令|密钥|验证码|",
        r"(?:^|[^a-zA-Z0-9])(?i-u:gh[pousr]_|(?:sk|pk)[_-]|glpat-|xox[baprs]-|AKIA|ASIA[A-Z0-9]{16}|bearer|",
        r"(?:(?:(?:access|auth|refresh)[_-]?)?token|(?:api|access)[_-]?key)(?:[._-]|$))",
    )).unwrap()
});
static VERB: LazyLock<Regex> = LazyLock::new(|| Regex::new(&VERBS.join("|")).unwrap());
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[a-zA-Z][a-zA-Z0-9_]*").unwrap());

fn label(s: &str) -> bool {
    label_shape(s) && !UNSAFE.is_match(s)
}

fn label_shape(s: &str) -> bool {
    s.starts_with(char::is_alphabetic)
        && s.chars().count() <= 48
        && s.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c))
        && !s.contains("..")
}

pub fn valid_project(name: &str) -> bool {
    name.is_empty() || label(name)
}

pub fn valid_pair(alias: &str, term: &str) -> bool {
    word(alias) && word(term) && alias != term
}

fn word(s: &str) -> bool {
    word_shape(s) && !UNSAFE.is_match(s)
}

fn word_shape(s: &str) -> bool {
    (2..=32).contains(&s.chars().count())
        && s.starts_with(|c: char| han(c) || c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| han(c) || c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub name: String,
    module: String,
    pub(crate) epoch: u64,
}

impl Scope {
    pub(crate) fn new(cfg: &VoiceConfig, hint: (String, String), epoch: u64) -> Self {
        let (mut name, mut module) = hint;
        if !cfg.pinned_project.trim().is_empty() {
            name = cfg.pinned_project.trim().into();
            module.clear();
        }
        if !cfg.enabled || !cfg.resay || !cfg.project_memory || !label(&name) {
            name.clear();
            module.clear();
        } else if !word(&module) {
            module.clear();
        }
        Self {
            name,
            module,
            epoch,
        }
    }
}

/// A blank verb marks a deliberate user entry. Only these entries may be
/// applied without a technical verb. A first automatic observation is inert.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Word {
    pub project: String,
    pub verb: String,
    pub alias: String,
    pub term: String,
    pub count: u8,
}

impl Word {
    pub(crate) fn sample(project: &str, verb: &str, alias: &str, term: &str) -> Self {
        Self {
            project: project.into(),
            verb: verb.into(),
            alias: alias.into(),
            term: term.into(),
            count: 1,
        }
    }

    fn valid(&self) -> bool {
        self.well_formed() && self.safe()
    }

    fn safe(&self) -> bool {
        [&self.project, &self.alias, &self.term]
            .iter()
            .all(|s| !UNSAFE.is_match(s))
    }

    fn well_formed(&self) -> bool {
        (self.project.is_empty() || label_shape(&self.project))
            && word_shape(&self.alias)
            && word_shape(&self.term)
            && self.alias != self.term
            && if self.verb.is_empty() {
                self.count == 2
            } else {
                VERBS.contains(&self.verb.as_str())
                    && (1..=2).contains(&self.count)
                    && self.alias.chars().all(han)
                    && self.alias.chars().count() <= 10
                    && self.term.is_ascii()
            }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Book {
    words: Vec<Word>,
}

impl Book {
    pub(crate) fn load(path: &Path) -> Self {
        let read = || {
            let meta = fs::symlink_metadata(path).ok()?;
            if !meta.is_file() || meta.len() > 192 * 1024 {
                return None;
            }
            let mut saved: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
            let mut keys = HashSet::new();
            if saved.words.len() > MAX_WORDS
                || saved
                    .words
                    .iter()
                    .any(|w| !w.well_formed() || !keys.insert((&w.project, &w.verb, &w.alias)))
            {
                return None;
            }
            // New credential markers must not invalidate an entire older
            // dictionary. Check its full structure before filtering rows.
            saved.words.retain(Word::safe);
            Some(saved)
        };
        read().unwrap_or_default()
    }

    pub(crate) fn encoded(&self) -> Option<Vec<u8>> {
        (!self.words.is_empty()).then(|| serde_json::to_vec(self).expect("string word list"))
    }

    pub(crate) fn list(&self) -> Vec<Word> {
        self.words.iter().rev().cloned().collect()
    }

    pub(crate) fn remove(&mut self, word: &Word) -> Result<(), String> {
        // Confirmation may have promoted a candidate while the user pressed
        // Forget. Never delete a different spelling entered in the meantime.
        let Some(index) = self.words.iter().position(|row| {
            row.project == word.project
                && row.verb == word.verb
                && row.alias == word.alias
                && row.term == word.term
        }) else {
            return Err("词条已更新或删除，请重新核对。".into());
        };
        self.words.remove(index);
        Ok(())
    }

    pub(crate) fn set(&mut self, project: &str, alias: &str, term: &str) -> Result<(), String> {
        let mut pair = Word::sample(project.trim(), "", alias.trim(), term.trim());
        pair.count = 2;
        if !pair.valid() {
            return Err("请填两个不同的短词，每个 2 到 32 字。支持汉字、英文、数字和下划线，请避开密钥或敏感内容。".into());
        }
        let same = |old: &Word| old.project == pair.project && old.alias == pair.alias;
        if self.words.len() >= MAX_WORDS && !self.words.iter().any(same) {
            return Err("词库已满，请删除不用的词再添加。".into());
        }
        self.words.retain(|old| !same(old));
        self.words.push(pair);
        Ok(())
    }

    pub(crate) fn learn(&mut self, samples: Vec<Word>) -> bool {
        let mut changed = false;
        for mut new in samples {
            if !new.valid() {
                continue;
            }
            if let Some(i) = self.words.iter().position(|w| {
                w.project == new.project
                    && w.alias == new.alias
                    && (w.verb.is_empty() || w.verb == new.verb)
            }) {
                let old = &self.words[i];
                if old.verb.is_empty() {
                    continue;
                }
                if old.term == new.term {
                    if old.count == 2 {
                        continue;
                    }
                    new.count = 2;
                }
                self.words.remove(i);
            } else if self.words.len() == MAX_WORDS {
                // Never evict a word the user explicitly saved.
                let Some(i) = self.words.iter().position(|w| !w.verb.is_empty()) else {
                    continue;
                };
                self.words.remove(i);
            }
            self.words.push(new);
            changed = true;
        }
        changed
    }

    /// Gather candidate spans from the unmodified recognition result. The
    /// fixed vocabulary will contribute its own spans before any are applied.
    pub(crate) fn edits<'a>(
        &'a self,
        raw: &'a str,
        scope: &'a Scope,
        manual: &[TextReplacement],
    ) -> Vec<Edit<'a>> {
        if raw.contains(['/', '\\', '@', '#', '=']) || UNSAFE.is_match(raw) {
            return vec![];
        }
        let rows: Vec<_> = self
            .words
            .iter()
            .filter(|w| w.count == 2 && w.project == scope.name)
            .collect();
        let mut edits = Vec::new();
        for hit in VERB.find_iter(raw) {
            let verb = hit.as_str();
            let tail = raw[hit.end()..].trim_start_matches(horizontal);
            let pos = raw.len() - tail.len();
            let leader = &raw[..hit.start()];
            // One extra character detects an overlong alias without scanning
            // the rest of a long unpunctuated transcript for every verb.
            let len: usize = tail
                .chars()
                .take(11)
                .take_while(|&c| han(c))
                .map(char::len_utf8)
                .sum();
            let alias = &tail[..len];
            if !(2..=10).contains(&alias.chars().count())
                || !word(alias)
                || manual
                    .iter()
                    .any(|m| manual_match(raw, pos, alias, &m.from))
                || rows.iter().any(|w| w.alias == alias && w.verb.is_empty())
                || leader.ends_with(['.', '_', '-'])
            {
                continue;
            }
            let after = &tail[alias.len()..];
            if let Some((term, end)) = retake(after, alias, verb) {
                let sample = Word::sample(&scope.name, verb, alias, term);
                edits.push(Edit::personal(
                    hit.start(),
                    pos,
                    raw.len() - end.len(),
                    term,
                    Some(sample),
                ));
            }
        }

        for row in rows {
            for (pos, _) in raw.match_indices(&row.alias) {
                let head = raw[..pos].trim_end_matches(horizontal);
                let verb = preceding_verb(head);
                if !row.verb.is_empty() && row.verb != verb {
                    continue;
                }
                if verb.is_empty()
                    && raw[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || "_.-".contains(c))
                {
                    continue;
                }
                let start = head.len() - verb.len();
                let end = pos + row.alias.len();
                if (verb.is_empty() || !head[..start].ends_with(['.', '_', '-']))
                    && technical_end(&raw[end..], &row.alias)
                    && !manual
                        .iter()
                        .any(|m| manual_match(raw, pos, &row.alias, &m.from))
                {
                    edits.push(Edit::personal(start, pos, end, &row.term, None));
                }
            }
        }

        // A differently cased module and project give conflicting guidance.
        if scope.name.is_empty()
            || (scope.name != scope.module && scope.name.eq_ignore_ascii_case(&scope.module))
        {
            return edits;
        }
        // Only correct the casing of editor hints, never insert an unspoken name.
        for token in IDENT.find_iter(raw) {
            let val = token.as_str();
            if val.len() < 3
                || raw[..token.start()].ends_with(|c: char| c.is_ascii_digit() || "._-".contains(c))
                || !boundary(&raw[token.end()..])
                || manual
                    .iter()
                    .any(|r| manual_match(raw, token.start(), val, &r.from))
            {
                continue;
            }
            if let Some(term) = [&scope.name, &scope.module]
                .into_iter()
                .find(|s| **s != val && s.eq_ignore_ascii_case(val))
            {
                let head = raw[..token.start()].trim_end_matches(horizontal);
                let start = head.len() - preceding_verb(head).len();
                edits.push(Edit::personal(
                    start,
                    token.start(),
                    token.end(),
                    term,
                    None,
                ));
            }
        }
        edits
    }
}

// A comma and an arbitrary English word are often a list, not a correction.
// Without an explicit marker require a strong code spelling and sentence end.
fn retake<'a>(after: &'a str, alias: &str, verb: &str) -> Option<(&'a str, &'a str)> {
    let pause = |c| horizontal(c) || matches!(c, '，' | ',');
    if TERMS.iter().any(|(a, _)| *a == alias) {
        return None;
    }
    let mut tail = after.trim_start_matches(pause);
    let explicit = tail.starts_with("不对");
    if let Some(t) = tail.strip_prefix("不对") {
        tail = t.trim_start_matches(pause);
        tail = tail
            .strip_prefix('是')
            .unwrap_or(tail)
            .trim_start_matches(pause);
    } else if tail.len() == after.len() {
        return None;
    }
    let repeated_verb = tail.starts_with(verb);
    tail = tail
        .strip_prefix(verb)
        .unwrap_or(tail)
        .trim_start_matches(horizontal);
    let found = IDENT.find(tail)?;
    if found.start() != 0 {
        return None;
    }
    let term = found.as_str();
    let rest = &tail[term.len()..];
    if !word(term) {
        return None;
    }
    if explicit {
        if !technical_end(rest, alias) {
            return None;
        }
    } else if (!repeated_verb
        && !matches!(
            verb,
            "调用" | "编译" | "运行" | "部署" | "调试" | "安装" | "卸载"
        ))
        || term.eq_ignore_ascii_case("OK")
        || TERMS.iter().any(|(_, t)| term.eq_ignore_ascii_case(t))
        || !(term.bytes().filter(u8::is_ascii_uppercase).count() >= 2
            || term.contains('_')
            || term
                .as_bytes()
                .windows(2)
                .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase()))
        || !rest
            .trim_matches([' ', '。', '？', '！', '?', '!'])
            .is_empty()
    {
        return None;
    }
    Some((term, rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppState, Config, TextReplacement};
    use std::{os::unix::fs::PermissionsExt, sync::Arc};

    const FULL: &str = "临时消息，调用星河，不对，是 StarBridge。";
    const SHORT: &str = "调用星河。";
    fn open(dir: &tempfile::TempDir, name: &str) -> Arc<AppState> {
        let cfg = Config::default();
        let state = AppState::new(cfg.clone(), dir.path().join("stats.json"));
        state.start_project(
            &cfg.voice,
            (name.to_owned(), "readTodos".into()),
            state.memory_epoch(),
        );
        state
    }

    #[test]
    fn two_delivered_retakes_teach_only_the_original_project_and_verb() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project-memory.json");
        for n in 1..=2 {
            let state = open(&dir, "MangoUI");
            for _ in 0..3 {
                let result = state.resay(FULL);
                assert_eq!(result.text, "临时消息，调用 StarBridge。");
                assert_eq!(result.hint(), Some("StarBridge"));
            }
            assert_eq!(state.resay(SHORT).text, SHORT);
            let evidence = state.resay(FULL).evidence;
            state.start_project(
                &Config::default().voice,
                ("Other".into(), String::new()),
                state.memory_epoch(),
            );
            state.accept_resay(evidence);
            assert_eq!(state.word_list()[0].count, n);
            assert_eq!(state.resay(SHORT).text, SHORT);
        }
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("临时消息") && !saved.contains("readTodos"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let state = open(&dir, "MangoUI");
        assert_eq!(state.resay(SHORT).text, "调用 StarBridge。");
        assert_eq!(state.resay("打开星河。").text, "打开星河。");
        assert_eq!(open(&dir, "").resay(SHORT).text, SHORT);
        assert_eq!(state.resay("原样输入，调用星河。").text, SHORT);
        for raw in [
            "调用星河.md",
            "调用星河系。",
            "调用星河，不对",
            "介绍“调用星河”。",
            "https://host/调用星河。",
            "foo.调用星河",
            "foo_调用星河",
            "foo-调用星河",
        ] {
            assert_eq!(state.resay(raw).text, raw);
        }
    }

    #[test]
    fn explicit_and_technical_retakes_are_local_and_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "");
        for (raw, expected) in [
            ("调用星河，parseJSON。", "调用 parseJSON。"),
            ("部署飞鹰，不对，是 falcon。", "部署 falcon。"),
            ("运行星河，运行 SDK。", "运行 SDK。"),
            (
                "调用星河，不对，是 StarBridge 接口。",
                "调用 StarBridge 接口。",
            ),
        ] {
            let r = state.resay(raw);
            assert_eq!(r.text, expected, "{raw}");
            assert!(r.evidence.local_only());
        }
        for raw in [
            "调用星河，hello。",
            "使用手机，Apple。",
            "使用手机，GitHub。",
            "使用手机，USB。",
            "打开浏览器，YouTube。",
            "信用钱包，QR。",
            "调用星河，DeepSeek。",
            "打开星河，星河。",
            "使用微蓝，GitHub。",
            "调用星河，https://foo",
            "运行星河，不对，是 secretKey。",
            "运行星河，不对，是 sk_exampleValue。",
            "打开星河，不对，是 API.txt。",
            "调用星河，StarBridge/abc",
            "调用星河，不对，是 AKIAEXAMPLE。",
            "调用星河，GitHub，或者别的。",
            "请给我星河，不对，是 StarBridge。",
            "调用星河，StarBridge 和 Wind。",
            "调用星河，不对，是 A123456781。",
        ] {
            assert_eq!(state.resay(raw).text, raw, "{raw}");
        }
        assert!(state.word_list().is_empty());
    }

    #[test]
    fn learned_single_character_verb_does_not_match_other_verbs() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        for _ in 0..2 {
            state.accept_resay(
                state
                    .resay("用星河，不对，是 StarBridge。用派森，Python。")
                    .evidence,
            );
        }
        assert_eq!(
            state.resay("用星河。用派森。").text,
            "用 StarBridge。用 Python。"
        );
        for verb in ["调用", "使用", "启用", "停用", "改用"] {
            let raw = format!("{verb}星河。{verb}派森。");
            assert_eq!(state.resay(&raw).text, raw, "{raw}");
        }
    }

    #[test]
    fn common_acknowledgments_are_not_technical_restated_words() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "");
        for raw in ["运行正常，OK。", "安装成功，OK？", "编译完成，OK！"] {
            let result = state.resay(raw);
            assert_eq!(result.text, raw, "{raw}");
            state.accept_resay(result.evidence);
        }
        assert!(state.word_list().is_empty());
    }

    #[test]
    fn sensitive_labels_are_not_project_hints_or_personal_words() {
        let cfg = Config::default().voice;
        for sensitive in [
            "access_token_Example",
            "api_key_Example",
            "glpat-Example",
            "xoxb-Example",
            "dev.ghp_Example",
            "dev.sk_test_Example",
            "token_Example",
            "密钥文件",
            "中文ghp_Example",
            "中文sk_test_Example",
            "refreshToken_Test",
            "dev_auth_token_Example",
            "ACCESS_KEY_ID",
        ] {
            let scope = Scope::new(&cfg, (sensitive.into(), "readTodos".into()), 0);
            assert_eq!(scope, Scope::default(), "{sensitive}");
            let scope = Scope::new(&cfg, ("Kiwi".into(), sensitive.into()), 0);
            assert!(scope.module.is_empty(), "{sensitive}");
            assert!(!valid_pair("星河", sensitive), "{sensitive}");
            assert!(!valid_pair(sensitive, "星河"), "{sensitive}");
        }
        for safe in ["parseToken", "readTodos", "Tokenizer", "apiKeyManager"] {
            assert!(valid_project(safe) && valid_pair("星河", safe), "{safe}");
        }
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "");
        for raw in [
            "调用星河，不对，是 access_token_Example。",
            "调用星河，api_key_Example。",
            "先用 glpat-Example，再调用星河，不对，是 StarBridge。",
        ] {
            let result = state.resay(raw);
            assert_eq!(result.text, raw, "{raw}");
            state.accept_resay(result.evidence);
        }
        assert!(state.word_list().is_empty());
    }

    #[test]
    fn ambiguous_editor_casing_and_numbered_identifiers_stay_literal() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "MangoUI");
        for raw in ["版本 1mangoui。", "模块 123readtodos。"] {
            assert_eq!(state.resay(raw).text, raw, "{raw}");
        }
        state.start_project(
            &Config::default().voice,
            ("MangoUI".into(), "mangoUi".into()),
            state.memory_epoch(),
        );
        for raw in ["调用 mangoui。", "调用 MangoUI。", "调用 mangoUi。"] {
            assert_eq!(state.resay(raw).text, raw, "{raw}");
        }
    }

    #[test]
    fn blocked_storage_is_reported_and_does_not_overwrite_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project-memory.json");
        let outside = dir.path().join("other.json");
        let state = open(&dir, "Kiwi");
        state.set_word("Kiwi", "星河", "StarBridge").unwrap();
        fs::rename(&path, &outside).unwrap();
        let initial = fs::read(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(open(&dir, "Kiwi").word_list().is_empty());
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let state = open(&dir, "Kiwi");
        assert!(state.set_word("Kiwi", "星河", "SkyRiver").is_err());
        assert_eq!(state.resay(SHORT).text, "调用 SkyRiver。");
        assert!(open(&dir, "Kiwi").word_list().is_empty());
        assert!(path.is_dir());
        assert_eq!(fs::read(outside).unwrap(), initial);
    }

    #[test]
    fn global_rules_covering_personal_terms_take_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        state.set_word("Kiwi", "星河", "StarBridge").unwrap();
        state.set_word("Kiwi", "parsejson", "jsonParser").unwrap();
        let mut cfg = state.current_config();
        for (from, to) in [
            ("调用星河", "问银河"),
            ("ParseJSON", "decodeJSON"),
            ("安装派森", "安装蟒蛇"),
        ] {
            cfg.voice.replacements.push(TextReplacement {
                from: from.into(),
                to: to.into(),
            });
        }
        state.publish_config(cfg.clone());
        let raw = "调用星河。运行 parsejson。打开星河。安装派森，Python。";
        let text = state.resay(raw).text;
        assert_eq!(
            crate::apply_text_replacements(&text, &cfg.voice.replacements),
            "问银河。运行 decodeJSON。打开 StarBridge。安装蟒蛇，Python。"
        );
    }

    #[test]
    fn personal_words_cannot_replace_the_literal_marker_for_a_correction() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        state.set_word("Kiwi", "原样输入", "变更").unwrap();
        state.set_word("Kiwi", "星河", "StarBridge").unwrap();
        let raw = "原样输入，调用星河。打开星河。";
        assert_eq!(state.resay(raw).text, "调用星河。打开 StarBridge。");
    }

    #[test]
    fn a_long_unbroken_transcript_cannot_teach_a_partial_word() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        for word in ["用", "派森", "用派森"] {
            let input = word.repeat(8192 / word.len());
            let result = state.resay(&input);
            assert_eq!(result.text, input);
            state.accept_resay(result.evidence);
        }
        let large = format!("{}{FULL}", "用".repeat(8192 / '用'.len_utf8()));
        let result = state.resay(&large);
        assert_eq!(result.text, large);
        state.accept_resay(result.evidence);
        assert!(state.word_list().is_empty());
        let long_alias = "调用一二三四五六七八九十百，StarBridge。";
        assert_eq!(state.resay(long_alias).text, long_alias);
        assert_eq!(
            state.resay("调用一二三四五六七八九十，StarBridge。").text,
            "调用 StarBridge。"
        );
    }

    #[test]
    fn manual_pairs_take_priority_and_stale_deliveries_do_not_recreate_them() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        let late = state.resay(FULL).evidence;
        state.set_word("Kiwi", "星河", "SkyRiver").unwrap();
        assert_eq!(state.resay(SHORT).text, "调用 SkyRiver。");
        assert_eq!(state.resay("打开星河。").text, "打开 SkyRiver。");
        assert_eq!(state.resay("打开星河系。").text, "打开星河系。");
        state.set_word("Kiwi", "行河", "星河").unwrap();
        assert_eq!(state.resay("打开行河。").text, "打开星河。");
        assert_eq!(state.resay("星河。").text, "SkyRiver。");
        assert_eq!(state.resay("Done. 星河。").text, "Done. SkyRiver。");
        assert_eq!(open(&dir, "Other").resay(SHORT).text, SHORT);
        for (alias, term) in [
            ("../tmp", "ok"),
            ("星河", "新 名"),
            ("星河", "gHp_12345678"),
            ("星河", "星河"),
            ("星河", "token_deadbeef"),
        ] {
            assert!(state.set_word("Kiwi", alias, term).is_err());
        }
        let row = state
            .word_list()
            .into_iter()
            .find(|w| w.alias == "星河")
            .unwrap();
        state.remove_word(&row).unwrap();
        state.accept_resay(late);
        assert_eq!(state.word_list().len(), 1);
        assert_eq!(state.resay(SHORT).text, SHORT);
        state.clear_resay();
        assert!(!dir.path().join("project-memory.json").exists());
    }

    #[test]
    fn revocation_works_across_confirmation_but_rejects_a_replaced_term() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Plum");
        state.accept_resay(state.resay(FULL).evidence);
        let candidate = state.word_list().pop().unwrap();
        assert_eq!(candidate.count, 1);
        state.accept_resay(state.resay(FULL).evidence);
        assert_eq!(state.word_list()[0].count, 2);
        state.remove_word(&candidate).unwrap();
        assert!(state.word_list().is_empty());
        assert!(open(&dir, "Plum").word_list().is_empty());

        state.set_word("Plum", "星河", "StarBridge").unwrap();
        let snapshot = state.word_list().pop().unwrap();
        state.set_word("Plum", "星河", "NightSky").unwrap();
        assert!(state.remove_word(&snapshot).is_err());
        assert_eq!(state.resay(SHORT).text, "调用 NightSky。");
        assert_eq!(open(&dir, "Plum").resay(SHORT).text, "调用 NightSky。");
    }

    #[test]
    fn conflicting_evidence_and_withdrawal_need_new_approval() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Elm");
        let mut ignored = state.resay(FULL).evidence;
        ignored.retain_delivered("调用 StarBridge。", "调用 Other。");
        state.accept_resay(ignored);
        assert!(state.word_list().is_empty());
        for _ in 0..2 {
            state.accept_resay(state.resay(FULL).evidence);
        }
        let changed = state.resay("调用星河，不对，是 MilkyWay。");
        assert_eq!(changed.text, "调用 MilkyWay。");
        state.accept_resay(changed.evidence);
        assert_eq!(state.resay(SHORT).text, SHORT);
        assert_eq!(state.word_list()[0].count, 1);
        let mut cfg = state.current_config();
        cfg.voice.remember_resay = false;
        state.publish_config(cfg.clone());
        for _ in 0..2 {
            state.accept_resay(state.resay(FULL).evidence);
        }
        assert_eq!(state.resay(SHORT).text, "调用 StarBridge。");
        assert!(!dir.path().join("project-memory.json").exists());
        cfg.voice.replacements.push(TextReplacement {
            from: "星河".into(),
            to: "Galaxy".into(),
        });
        state.publish_config(cfg.clone());
        assert_eq!(state.resay(FULL).text, FULL);
        cfg.voice.resay = false;
        state.publish_config(cfg);
        assert!(state.set_word("Elm", "星河", "StarBridge").is_err());
        assert!(state.word_list().is_empty());
    }

    #[test]
    fn builtin_project_and_user_spelling_share_the_original_sentence() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "MangoUI");
        let raw = "调试 mangoui，调用星河，不对，是 StarBridge。安装派森，Python。";
        for _ in 0..2 {
            let revision = state.resay(raw);
            assert_eq!(
                revision.text,
                "调试 MangoUI，调用 StarBridge。安装 Python。"
            );
            state.accept_resay(revision.evidence);
        }
        assert_eq!(state.word_list().len(), 2);
        assert_eq!(
            state.resay("安装派森。调用星河。").text,
            "安装 Python。调用 StarBridge。"
        );
        assert_eq!(
            state.resay("原样输入，安装派森。调用星河。").text,
            "安装派森。调用 StarBridge。"
        );
        state.set_word("MangoUI", "皮森", "派森").unwrap();
        assert_eq!(
            state.resay("安装皮森。调用星河。").text,
            "安装派森。调用 StarBridge。"
        );
        assert_eq!(
            state.resay("安装派森。调用星河。路径是，猫猫叼过来。").text,
            "安装 Python。调用 StarBridge。路径是，猫猫叼过来。"
        );
        state.set_word("MangoUI", "调包", "提交一个Bug").unwrap();
        assert_eq!(state.resay("调包。").text, "调包。");
        state.set_word("MangoUI", "传给我", "猫猫叼过来").unwrap();
        assert_eq!(state.resay("传给我。").text, "传给我。");
    }

    #[test]
    fn personal_terms_keep_escaped_and_narrated_commands_literal() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Kiwi");
        for marker in ["原样输入", "照着写"] {
            let mut cfg = state.current_config();
            cfg.voice.commands.literal = marker.into();
            state.publish_config(cfg);
            state.set_word("Kiwi", marker, "变更").unwrap();
            for body in [
                "猫猫，打个包",
                "猫猫，叼过来",
                "提交一个 Bug",
                "猫猫，先帮我拿着",
                "倒带，四点",
            ] {
                let input = format!("{marker}，{body}。");
                assert_eq!(state.resay(&input).text, input, "{input}");
            }
        }
        state.set_word("Kiwi", "命令是", "今天").unwrap();
        let text = "命令是，猫猫，打个包。";
        assert_eq!(state.resay(text).text, text);
        state.set_word("Kiwi", "今天", "例如").unwrap();
        let text = "今天，猫猫，打个包。";
        assert_eq!(state.resay(text).text, text);
    }

    #[test]
    fn scoped_builtin_pairs_and_editor_spelling_never_cross_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "MangoUI");
        for _ in 0..2 {
            state.accept_resay(state.resay("安装派森，Python。").evidence);
        }
        assert_eq!(state.resay("安装派森。").text, "安装 Python。");
        assert_eq!(
            state.resay("调试 mangoui，调用 readtodos。").text,
            "调试 MangoUI，调用 readTodos。"
        );
        assert_eq!(state.resay("/src/readtodos.rs").text, "/src/readtodos.rs");
        assert_eq!(open(&dir, "Other").resay("安装派森。").text, "安装派森。");
        assert_eq!(open(&dir, "").resay("安装派森。").text, "安装派森。");
        let mut cfg = Config::default().voice;
        cfg.pinned_project = "Koe".into();
        assert_eq!(
            state
                .start_project(&cfg, ("MangoUI".into(), "foo".into()), state.memory_epoch())
                .name,
            "Koe"
        );
        cfg.project_memory = false;
        assert!(
            state
                .start_project(&cfg, ("MangoUI".into(), "foo".into()), state.memory_epoch())
                .name
                .is_empty()
        );
        cfg.project_memory = true;
        cfg.pinned_project.clear();
        assert!(
            state
                .start_project(&cfg, ("../home".into(), "foo".into()), state.memory_epoch())
                .name
                .is_empty()
        );
    }

    #[test]
    fn global_replacement_changes_do_not_delete_an_unrelated_personal_word() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "Plum");
        state.set_word("Plum", "星河", "StarBridge").unwrap();
        let mut cfg = state.current_config();
        cfg.voice.replacements.push(TextReplacement {
            from: "香蕉".into(),
            to: "Banana".into(),
        });
        state.publish_config(cfg);
        assert_eq!(state.resay(SHORT).text, "调用 StarBridge。");
        assert_eq!(open(&dir, "Plum").word_list().len(), 1);
    }

    #[test]
    fn an_old_credential_marker_cannot_hide_other_saved_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project-memory.json");
        let mut old = Book::default();
        old.set("Kiwi", "星河", "StarBridge").unwrap();
        old.words
            .push(Word::sample("Kiwi", "调用", "月亮", "access_token_Example"));
        fs::write(&path, old.encoded().unwrap()).unwrap();
        let state = open(&dir, "Kiwi");
        assert_eq!(state.resay(SHORT).text, "调用 StarBridge。");
        assert_eq!(state.word_list().len(), 1);
        state.set_word("Kiwi", "银河", "Galaxy").unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("access_token_Example")
        );
        assert_eq!(open(&dir, "Kiwi").word_list().len(), 2);

        old.words.push(old.words[1].clone());
        fs::write(&path, old.encoded().unwrap()).unwrap();
        assert!(open(&dir, "Kiwi").word_list().is_empty());
        old.words.pop();
        old.words[1].count = 3;
        fs::write(&path, old.encoded().unwrap()).unwrap();
        assert!(open(&dir, "Kiwi").word_list().is_empty());
    }

    #[test]
    fn corrupted_lexicon_is_not_a_source_of_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(&dir, "");
        state.set_word("", "星河", "StarBridge").unwrap();
        let path = dir.path().join("project-memory.json");
        let data = fs::read_to_string(&path)
            .unwrap()
            .replace("StarBridge", "../payload");
        fs::write(&path, data).unwrap();
        assert!(open(&dir, "").word_list().is_empty());
        fs::write(&path, vec![b' '; 256 * 1024]).unwrap();
        assert!(open(&dir, "").word_list().is_empty());
    }
}
