use crate::config::TextReplacement;

/// Local zero-latency post-processor for Chinese/English mixed Vibe Coding dictation.
///
/// Works alongside Doubao 2.0 native semantic smoothing (`enable_ddc`) and `dialog_ctx`:
/// 1. Strips obvious residual sentence-leading filler words (only when followed by a pause/comma
///    and substantive text, so phrases like `"那个按钮"` or standalone `"嗯"` are never corrupted).
/// 2. Cleans up redundant whitespace around full-width CJK punctuation and accidental duplicate
///    punctuation while preserving ellipses (`...` / `……`).
/// 3. Restores canonical casing for configured ASCII/mixed hotwords on strict word boundaries
///    (longest-first, so `"GitHub Actions"` matches before `"GitHub"` and `"Go"` never alters `"cargo"`).
pub fn tidy_transcription(text: &str, hotwords: &[String]) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut out = strip_leading_fillers(trimmed);
    out = clean_spacing_and_punctuation(&out);
    out = apply_hotword_canonical_casing(&out, hotwords);
    out.trim().to_string()
}

/// Applies user-configured custom text replacements in a single pass.
///
/// Rules are evaluated longest `from` first (stable on ties). Empty/whitespace-only `from`
/// entries are ignored. Pure ASCII token rules (`[A-Za-z0-9_-]+`) match case-insensitively
/// when not adjacent to an ASCII alphanumeric character or underscore; all other rules match directly as
/// substrings. Output text is never re-scanned, preventing chained/infinite replacements.
pub fn apply_text_replacements(text: &str, replacements: &[TextReplacement]) -> String {
    if text.is_empty() || replacements.is_empty() {
        return text.to_string();
    }

    struct Rule<'a> {
        from: &'a str,
        to: &'a str,
        ascii_token: bool,
    }

    let mut rules: Vec<Rule<'_>> = replacements
        .iter()
        .filter(|r| !r.from.trim().is_empty())
        .map(|r| Rule {
            from: r.from.as_str(),
            to: r.to.as_str(),
            ascii_token: r
                .from
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        })
        .collect();
    if rules.is_empty() {
        return text.to_string();
    }
    rules.sort_by_key(|r| std::cmp::Reverse(r.from.len()));

    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
        let mut matched: Option<(&str, usize)> = None;
        for rule in &rules {
            if rule.ascii_token {
                let end = cursor + rule.from.len();
                if end <= bytes.len() && bytes[cursor..end].eq_ignore_ascii_case(rule.from.as_bytes())
                {
                    let left_ok = cursor == 0
                        || !(bytes[cursor - 1].is_ascii_alphanumeric() || bytes[cursor - 1] == b'_');
                    let right_ok =
                        end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
                    if left_ok && right_ok {
                        matched = Some((rule.to, rule.from.len()));
                        break;
                    }
                }
            } else if text[cursor..].starts_with(rule.from) {
                matched = Some((rule.to, rule.from.len()));
                break;
            }
        }

        if let Some((replacement, consumed)) = matched {
            out.push_str(replacement);
            cursor += consumed;
        } else if let Some(ch) = text[cursor..].chars().next() {
            out.push(ch);
            cursor += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn strip_leading_fillers(input: &str) -> String {
    const PUNCT_BOUNDED_FILLERS: &[&str] = &[
        "怎么说呢",
        "就是说",
        "那个",
        "嗯嗯",
        "呃呃",
        "啊啊",
        "嗯",
        "呃",
        "额",
        "啊",
        "哦",
    ];
    const PAUSE_DELIMS: &[char] = &['，', ',', '、', '。', ' ', '\t'];
    const STRICT_PUNCT_DELIMS: &[char] = &['，', ',', '、', '。'];

    let mut cur = input.trim_start();
    loop {
        let mut matched = false;
        for &filler in PUNCT_BOUNDED_FILLERS {
            if let Some(after_filler) = cur.strip_prefix(filler) {
                let delims = if matches!(filler, "那个" | "就是说" | "怎么说呢") {
                    STRICT_PUNCT_DELIMS
                } else {
                    PAUSE_DELIMS
                };
                if let Some(first_ch) = after_filler.chars().next()
                    && delims.contains(&first_ch)
                {
                    let candidate = after_filler.trim_start_matches(PAUSE_DELIMS);
                    if candidate.chars().count() >= 2 {
                        cur = candidate;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            break;
        }
    }
    cur.to_string()
}

fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。' | '！' | '？' | '；' | '：' | '、' | '（' | '）' | '【' | '】' | '《' | '》'
    )
}

fn clean_spacing_and_punctuation(input: &str) -> String {
    // 1. Collapse internal horizontal whitespace runs into a single ASCII space.
    let mut collapsed = String::with_capacity(input.len());
    let mut prev_ws = false;
    for ch in input.chars() {
        if ch == ' ' || ch == '\t' {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            collapsed.push(ch);
            prev_ws = false;
        }
    }

    // 2. Remove spaces immediately adjacent to full-width CJK punctuation.
    let chars: Vec<char> = collapsed.chars().collect();
    let mut no_punct_space = String::with_capacity(collapsed.len());
    for i in 0..chars.len() {
        let ch = chars[i];
        if ch == ' ' {
            let prev_is_cjk_p = i > 0 && is_cjk_punct(chars[i - 1]);
            let next_is_cjk_p = i + 1 < chars.len() && is_cjk_punct(chars[i + 1]);
            if prev_is_cjk_p || next_is_cjk_p {
                continue;
            }
        }
        no_punct_space.push(ch);
    }

    // 3. Collapse accidental duplicate CJK commas/periods/semicolons & "，。"/"。，" artifacts.
    let mut deduped = String::with_capacity(no_punct_space.len());
    for ch in no_punct_space.chars() {
        if let Some(prev) = deduped.chars().last() {
            let dup_same = prev == ch && matches!(ch, '，' | '。' | '、' | '；' | ',');
            if dup_same {
                continue;
            }
            if prev == '，' && matches!(ch, '。' | '！' | '？') {
                deduped.pop();
                deduped.push(ch);
                continue;
            }
            if prev == '。' && ch == '，' {
                continue;
            }
        }
        deduped.push(ch);
    }

    // 4. Trim any stray leading comma/pause punctuation.
    deduped
        .trim_start_matches(['，', ',', '、', '；', ' '])
        .trim_end()
        .to_string()
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn apply_hotword_canonical_casing(input: &str, hotwords: &[String]) -> String {
    let mut targets: Vec<&str> = hotwords
        .iter()
        .map(|s| s.trim())
        .filter(|s| s.len() >= 2 && s.chars().any(|c| c.is_ascii_alphabetic()))
        .collect();
    if targets.is_empty() {
        return input.to_string();
    }
    // Longest-first so multi-word terms ("GitHub Actions") match before sub-terms ("GitHub").
    targets.sort_by_key(|a| std::cmp::Reverse(a.len()));
    targets.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let mut current = input.to_string();
    for term in targets {
        if !term.is_ascii() {
            continue;
        }
        let term_lower = term.to_ascii_lowercase();
        let bytes = current.as_bytes();
        let lower_bytes = current.to_ascii_lowercase();
        let needle = term_lower.as_bytes();
        if needle.len() > bytes.len() {
            continue;
        }

        let mut rebuilt = String::with_capacity(current.len());
        let mut cursor = 0usize;
        while cursor < current.len() {
            if let Some(rel) = lower_bytes[cursor..].find(&term_lower) {
                let start = cursor + rel;
                let end = start + needle.len();
                let left_ok = current[..start]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_ascii_word_char(c));
                let right_ok = current[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_ascii_word_char(c));
                if left_ok && right_ok {
                    rebuilt.push_str(&current[cursor..start]);
                    rebuilt.push_str(term);
                    cursor = end;
                } else {
                    // Advance past one full UTF-8 char to preserve char boundaries.
                    let next_step = current[start..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    rebuilt.push_str(&current[cursor..start + next_step]);
                    cursor = start + next_step;
                }
            } else {
                rebuilt.push_str(&current[cursor..]);
                break;
            }
        }
        current = rebuilt;
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_strips_leading_fillers_without_corrupting_real_words() {
        assert_eq!(
            tidy_transcription("嗯，那个，帮我重构一下热键模块。", &[]),
            "帮我重构一下热键模块。"
        );
        assert_eq!(
            tidy_transcription("呃 就是说，把日志级别调低一点", &[]),
            "把日志级别调低一点"
        );
        // Must NOT corrupt legitimate demonstrative "那个按钮" or standalone "嗯".
        assert_eq!(
            tidy_transcription("那个按钮点不动了", &[]),
            "那个按钮点不动了"
        );
        assert_eq!(tidy_transcription("嗯", &[]), "嗯");
        assert_eq!(tidy_transcription("嗯。", &[]), "嗯。");
    }

    #[test]
    fn tidy_cleans_cjk_punctuation_spacing_and_duplicates() {
        assert_eq!(
            tidy_transcription("帮我跑一下   cargo test ，， 谢谢 ，。", &[]),
            "帮我跑一下 cargo test，谢谢。"
        );
        assert_eq!(
            tidy_transcription("这个功能有点复杂...让我再想想……", &[]),
            "这个功能有点复杂...让我再想想……"
        );
    }

    #[test]
    fn tidy_restores_canonical_hotword_casing_on_word_boundaries_only() {
        let hotwords = vec![
            "GitHub Actions".to_string(),
            "GitHub".to_string(),
            "PipeWire".to_string(),
            "Go".to_string(),
            "PR".to_string(),
            "TypeScript".to_string(),
        ];
        assert_eq!(
            tidy_transcription(
                "帮我修一下 github actions 和 pipewire 的问题，顺便看看 cargo 里的 print 和 typescript 的 pr。",
                &hotwords
            ),
            "帮我修一下 GitHub Actions 和 PipeWire 的问题，顺便看看 cargo 里的 print 和 TypeScript 的 PR。"
        );
        // Standalone "go" surrounded by CJK must match, while "cargo" / "google" stay untouched.
        assert_eq!(
            tidy_transcription("把go代码删掉，保留cargo和google", &hotwords),
            "把Go代码删掉，保留cargo和google"
        );
    }

    #[test]
    fn apply_text_replacements_ascii_token_boundaries_and_case_insensitive() {
        let rules = vec![
            TextReplacement {
                from: "AS2".to_string(),
                to: "ASR".to_string(),
            },
            TextReplacement {
                from: "koe".to_string(),
                to: "Koe".to_string(),
            },
        ];
        assert_eq!(
            apply_text_replacements("用 AS2 接口调试 as2，别动 MYAS200 和 as2x，koe-app。", &rules),
            "用 ASR 接口调试 ASR，别动 MYAS200 和 as2x，Koe-app。"
        );
        assert_eq!(apply_text_replacements("as2", &rules), "ASR");
        assert_eq!(apply_text_replacements("MYAS200", &rules), "MYAS200");
        assert_eq!(apply_text_replacements("FOO_AS2", &rules), "FOO_AS2");
        assert_eq!(apply_text_replacements("AS2_BAR", &rules), "AS2_BAR");
        assert_eq!(apply_text_replacements("my_as2_var", &rules), "my_as2_var");
        assert_eq!(apply_text_replacements("用 AS2 接口", &rules), "用 ASR 接口");
        assert_eq!(apply_text_replacements("用AS2接口", &rules), "用ASR接口");
    }

    #[test]
    fn apply_text_replacements_cjk_longest_match_and_empty_or_cycle_safety() {
        let rules = vec![
            TextReplacement {
                from: "".to_string(),
                to: "BAD".to_string(),
            },
            TextReplacement {
                from: "   ".to_string(),
                to: "BAD".to_string(),
            },
            TextReplacement {
                from: "AS2".to_string(),
                to: "ASR".to_string(),
            },
            TextReplacement {
                from: "AS2 引擎".to_string(),
                to: "语音引擎".to_string(),
            },
            TextReplacement {
                from: "箭头函数".to_string(),
                to: "=>".to_string(),
            },
            TextReplacement {
                from: "句号".to_string(),
                to: "。".to_string(),
            },
            // Cycle & growth safety (single pass)
            TextReplacement {
                from: "AAA".to_string(),
                to: "BBB".to_string(),
            },
            TextReplacement {
                from: "BBB".to_string(),
                to: "CCC".to_string(),
            },
            TextReplacement {
                from: "foo".to_string(),
                to: "foobar".to_string(),
            },
        ];
        assert_eq!(
            apply_text_replacements("使用 AS2 引擎 和 AS2，写个箭头函数句号 AAA BBB foo", &rules),
            "使用 语音引擎 和 ASR，写个=>。 BBB CCC foobar"
        );
        assert_eq!(apply_text_replacements("", &rules), "");
        assert_eq!(apply_text_replacements("原样保留", &[]), "原样保留");
    }
}
