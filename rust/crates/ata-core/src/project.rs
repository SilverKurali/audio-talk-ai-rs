//! Small, offline spelling hints. A scope is copied at mic start and travels
//! with that recording, including when a backup recognizer finishes it.
use crate::{
    TextReplacement, VoiceConfig,
    resay::{Edit, TERMS, VERBS, boundary, han, horizontal, technical_end},
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::Path, sync::LazyLock};

const MAX_WORDS: usize = 256;
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u:^gh[pousr]_|github_pat_|^(?:sk|pk)[_-]|^token(?:[._-]|$)|password|secret|^akia|^private|^bearer|[0-9]{6}|[a-z0-9]{28})|密码|口令|密钥|验证码").unwrap()
});
static VERB: LazyLock<Regex> = LazyLock::new(|| Regex::new(&VERBS.join("|")).unwrap());
static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[a-zA-Z][a-zA-Z0-9_]*").unwrap());

fn label(s: &str) -> bool {
    s.starts_with(char::is_alphabetic)
        && s.chars().count() <= 48
        && s.chars().all(|c| c.is_alphanumeric() || "_.-".contains(c))
        && !s.contains("..")
        && !UNSAFE.is_match(s)
}

pub fn valid_project(name: &str) -> bool {
    name.is_empty() || label(name)
}

pub fn valid_pair(alias: &str, term: &str) -> bool {
    word(alias) && word(term) && alias != term
}

fn word(s: &str) -> bool {
    (2..=32).contains(&s.chars().count())
        && s.starts_with(|c: char| han(c) || c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| han(c) || c.is_ascii_alphanumeric() || c == '_')
        && !UNSAFE.is_match(s)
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
        valid_project(&self.project)
            && valid_pair(&self.alias, &self.term)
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
            let saved: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
            let mut keys = HashSet::new();
            if saved.words.len() > MAX_WORDS
                || saved
                    .words
                    .iter()
                    .any(|w| !w.valid() || !keys.insert((&w.project, &w.verb, &w.alias)))
            {
                return None;
            }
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
            let alias = &tail[..tail.find(|c| !han(c)).unwrap_or(tail.len())];
            if !(2..=10).contains(&alias.chars().count())
                || !word(alias)
                || manual.iter().any(|m| m.from == alias)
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
            if manual.iter().any(|r| r.from == row.alias) {
                continue;
            }
            for (pos, _) in raw.match_indices(&row.alias) {
                let head = raw[..pos].trim_end_matches(horizontal);
                let Some(before) = head.strip_suffix(&row.verb) else {
                    continue;
                };
                let mut start = before.len();
                if row.verb.is_empty() {
                    if let Some(verb) = VERBS.iter().find(|verb| head.ends_with(**verb)) {
                        start -= verb.len();
                    } else if raw[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || "_.-".contains(c))
                    {
                        continue;
                    }
                }
                let end = pos + row.alias.len();
                if technical_end(&raw[end..], &row.alias) {
                    edits.push(Edit::personal(start, pos, end, &row.term, None));
                }
            }
        }

        // Only correct the casing of editor hints, never insert an unspoken name.
        for token in IDENT.find_iter(raw) {
            let val = token.as_str();
            if val.len() < 3
                || raw[..token.start()].ends_with(['.', '-', '_'])
                || !boundary(&raw[token.end()..])
                || manual.iter().any(|r| r.from == val)
            {
                continue;
            }
            if let Some(term) = [&scope.name, &scope.module]
                .into_iter()
                .find(|s| **s != val && s.eq_ignore_ascii_case(val))
            {
                let head = raw[..token.start()].trim_end_matches(horizontal);
                let start = VERBS
                    .iter()
                    .find_map(|v| head.strip_suffix(v))
                    .unwrap_or(head)
                    .len();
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
