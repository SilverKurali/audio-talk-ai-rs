use std::net::{Ipv4Addr, Ipv6Addr};

use ata_core::AsrError;
use reqwest::Url;

/// Maximum raw PCM16 payload buffered by batch HTTP ASR adapters (~17 min at 16 kHz mono).
pub const MAX_BATCH_PCM_BYTES: usize = 32 * 1024 * 1024;

/// Wraps raw little-endian 16-bit PCM bytes in a standard 44-byte RIFF/WAVE header.
pub fn pcm16_to_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Result<Vec<u8>, AsrError> {
    if sample_rate == 0 || channels == 0 {
        return Err(AsrError::Config(
            "invalid WAV format: sample_rate and channels must be non-zero".to_string(),
        ));
    }
    if pcm.len() > MAX_BATCH_PCM_BYTES {
        return Err(AsrError::Protocol(format!(
            "audio payload exceeds max batch size ({} > {} bytes)",
            pcm.len(),
            MAX_BATCH_PCM_BYTES
        )));
    }
    let block_align = channels
        .checked_mul(2)
        .ok_or_else(|| AsrError::Config("invalid WAV channel count".to_string()))?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| AsrError::Config("invalid WAV sample rate / channel count".to_string()))?;
    let data_size = u32::try_from(pcm.len())
        .map_err(|_| AsrError::Protocol("audio payload exceeds WAV 32-bit size".to_string()))?;
    let riff_size = 36u32
        .checked_add(data_size)
        .ok_or_else(|| AsrError::Protocol("audio payload exceeds WAV RIFF size".to_string()))?;

    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM linear quantization
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

/// Returns a 0.5-second 16 kHz mono silent PCM16 WAV buffer for connectivity probes.
pub fn silent_test_wav() -> Vec<u8> {
    let silence = vec![0u8; 16_000];
    pcm16_to_wav(&silence, 16_000, 1).expect("0.5s silence fits within WAV limits")
}

/// Upsamples 16 kHz little-endian PCM16 mono audio to 24 kHz via linear interpolation.
pub fn resample_pcm16_16k_to_24k(pcm: &[u8]) -> Vec<u8> {
    let samples = pcm.len() / 2;
    if samples == 0 {
        return Vec::new();
    }
    let out_samples = samples * 3 / 2;
    let mut out = Vec::with_capacity(out_samples * 2);
    for i in 0..out_samples {
        let src_pos = (i as f64) * 2.0 / 3.0;
        let idx = src_pos as usize;
        let frac = src_pos - idx as f64;
        let s0 = i16::from_le_bytes([pcm[idx * 2], pcm[idx * 2 + 1]]);
        // Hold the final sample rather than interpolating toward 0 to preserve monotonic edges.
        let s1 = if idx + 1 < samples {
            i16::from_le_bytes([pcm[(idx + 1) * 2], pcm[(idx + 1) * 2 + 1]])
        } else {
            s0
        };
        let interpolated = (s0 as f64) * (1.0 - frac) + (s1 as f64) * frac;
        let clamped = interpolated
            .round()
            .clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        out.extend_from_slice(&clamped.to_le_bytes());
    }
    out
}

/// Normalizes BCP-47 locale tags like `"zh-CN"` or `"en_US"` to lowercase primary ISO-639 codes.
pub fn normalize_iso639_lang(lang: &str) -> String {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return String::new();
    }
    lower
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Strips MOSS speaker diarization and timestamp bracket tags (e.g. `[S01]`, `[0.11]`,
/// `[00:01.20 - 00:04.50]`) while preserving normal code/log brackets (`arr[0]`, `[INFO]`).
pub fn strip_diarization_and_timestamps(text: &str) -> String {
    let mut lines_out = Vec::new();
    for line in text.split('\n') {
        let stripped = strip_line_tags(line);
        let collapsed = collapse_horizontal_ws(&stripped);
        if !collapsed.is_empty() {
            lines_out.push(collapsed);
        }
    }
    lines_out.join("\n")
}

fn strip_line_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut idx = 0usize;
    let bytes = line.as_bytes();

    while idx < bytes.len() {
        if bytes[idx] == b'[' {
            let preceded_by_ident = out
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if !preceded_by_ident
                && let Some(rel_end) = line[idx + 1..].find(']')
            {
                let inner = &line[idx + 1..idx + 1 + rel_end];
                if !inner.contains('[') {
                    let trimmed = inner.trim();
                    let speaker = is_speaker_tag(trimmed);
                    if speaker || is_timestamp_tag(trimmed) {
                        idx = idx + 1 + rel_end + 1;
                        if speaker
                            && let Some(rest) = line.get(idx..)
                            && let Some(colon) = rest.chars().next()
                            && (colon == ':' || colon == '：')
                        {
                            idx += colon.len_utf8();
                        }
                        continue;
                    }
                }
            }
        }
        let ch = line[idx..].chars().next().expect("valid UTF-8 boundary");
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn is_speaker_tag(inner: &str) -> bool {
    // `[S0]`, `[S01]`, `[S123]` (uppercase S only to stay conservative against code like `arr[s1]`).
    if let Some(rest) = inner.strip_prefix('S')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    // `[SPK01]`, `[SPK_1]`, `[Speaker 1]`, `[SPEAKER_02]` (case-insensitive).
    let lower = inner.to_ascii_lowercase();
    for prefix in ["speaker", "spk"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits = rest.trim_start_matches([' ', '_']);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn is_timestamp_tag(inner: &str) -> bool {
    let Some(rest) = consume_time_token(inner) else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.is_empty() {
        return true;
    }
    let after_sep = if let Some(r) = rest.strip_prefix("->") {
        r
    } else if let Some(r) = rest.strip_prefix(['-', '–', '—', '~']) {
        r
    } else if rest
        .as_bytes()
        .get(..2)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"to"))
        && rest
            .as_bytes()
            .get(2)
            .is_some_and(|b| b.is_ascii_whitespace())
    {
        rest.get(2..).unwrap_or_default()
    } else {
        return false;
    };
    consume_time_token(after_sep.trim_start()).is_some_and(|tail| tail.is_empty())
}

/// Parses either `MM:SS[.frac]` / `HH:MM:SS[.frac]` or decimal seconds `SS.frac`.
/// Plain integers like `0` or `12` intentionally return `None`.
fn consume_time_token(s: &str) -> Option<&str> {
    let (head, mut rest) = consume_digits(s)?;
    if head.is_empty() {
        return None;
    }
    if let Some(after_colon) = rest.strip_prefix(':') {
        let (mid, r) = consume_digits(after_colon)?;
        if mid.len() != 2 {
            return None;
        }
        rest = r;
        if let Some(after_colon2) = rest.strip_prefix(':') {
            let (sec, r2) = consume_digits(after_colon2)?;
            if sec.len() != 2 {
                return None;
            }
            rest = r2;
        }
        if let Some(after_dot) = rest.strip_prefix('.') {
            let (frac, r3) = consume_digits(after_dot)?;
            if frac.is_empty() {
                return None;
            }
            rest = r3;
        }
        Some(rest)
    } else if let Some(after_dot) = rest.strip_prefix('.') {
        let (frac, r) = consume_digits(after_dot)?;
        if frac.is_empty() {
            return None;
        }
        Some(r)
    } else {
        None
    }
}

fn consume_digits(s: &str) -> Option<(&str, &str)> {
    let end = s
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    Some((&s[..end], &s[end..]))
}

fn collapse_horizontal_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch == ' ' || ch == '\t' || ch == '\r' {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Returns true if `url` parses cleanly and targets a loopback host (`localhost`, `127.0.0.0/8`, `::1`).
pub fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    if host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback()) {
        return true;
    }
    let ipv6_candidate = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    ipv6_candidate
        .parse::<Ipv6Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Truncates `s` to at most `max_chars` Unicode scalar values without splitting UTF-8 sequences.
pub fn truncate_utf8(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    s.chars().take(max_chars).collect()
}

/// Removes query parameters and fragments from a URL so tokens/signatures are never logged.
pub fn strip_url_query(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        parsed.set_query(None);
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    raw.split(['?', '#']).next().unwrap_or(raw).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_to_wav_writes_valid_riff_header_and_rejects_oversize() {
        let pcm: Vec<u8> = [0i16, 1000, -1000, 32767]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let wav = pcm16_to_wav(&pcm, 16_000, 1).expect("valid PCM must encode to WAV");
        assert_eq!(wav.len(), 44 + pcm.len());
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            36 + pcm.len() as u32
        );
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            pcm.len() as u32
        );
        assert_eq!(&wav[44..], pcm.as_slice());

        let silent = silent_test_wav();
        assert_eq!(silent.len(), 44 + 16_000);
        assert_eq!(&silent[0..4], b"RIFF");
        assert!(silent[44..].iter().all(|&b| b == 0));

        assert!(matches!(
            pcm16_to_wav(&[], 0, 1),
            Err(AsrError::Config(_))
        ));
        assert!(matches!(
            pcm16_to_wav(&[], 16_000, 0),
            Err(AsrError::Config(_))
        ));

        let oversize = vec![0u8; MAX_BATCH_PCM_BYTES + 2];
        assert!(matches!(
            pcm16_to_wav(&oversize, 16_000, 1),
            Err(AsrError::Protocol(_))
        ));
    }

    #[test]
    fn resample_16k_to_24k_preserves_length_silence_and_ramp() {
        assert!(resample_pcm16_16k_to_24k(&[]).is_empty());

        let silence = vec![0u8; 200];
        let resampled_silence = resample_pcm16_16k_to_24k(&silence);
        assert_eq!(resampled_silence.len(), 300);
        assert!(resampled_silence.iter().all(|&b| b == 0));

        let ramp_in: Vec<u8> = (0..10i16)
            .map(|i| i * 1000)
            .flat_map(i16::to_le_bytes)
            .collect();
        let ramp_out_bytes = resample_pcm16_16k_to_24k(&ramp_in);
        assert_eq!(ramp_out_bytes.len(), 15 * 2);
        let ramp_out: Vec<i16> = ramp_out_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c))
            .collect();
        assert_eq!(ramp_out.first().copied(), Some(0));
        assert_eq!(ramp_out.last().copied(), Some(9000));
        for win in ramp_out.windows(2) {
            assert!(
                win[1] >= win[0],
                "expected monotonic ramp, got {} -> {}",
                win[0],
                win[1]
            );
        }
    }

    #[test]
    fn strip_diarization_removes_moss_tags_but_preserves_code_brackets() {
        assert_eq!(
            strip_diarization_and_timestamps("[S01] [0.11] 你好 arr[0] [INFO]"),
            "你好 arr[0] [INFO]"
        );
        assert_eq!(
            strip_diarization_and_timestamps(
                "[S01]: [00:01.20 - 00:04.50] 第一句\n[S02]：[00:04.50 - 00:06.00] 第二句 x[0.5] dict[S01]"
            ),
            "第一句\n第二句 x[0.5] dict[S01]"
        );
        assert_eq!(
            strip_diarization_and_timestamps("[S12][12.345]你好 [ERROR] foo[12]"),
            "你好 [ERROR] foo[12]"
        );
        assert_eq!(
            strip_diarization_and_timestamps("[Speaker 1]: [01:02:03.40 -> 01:02:05.00] hello"),
            "hello"
        );
        assert_eq!(
            strip_diarization_and_timestamps("纯文本 [0] [TODO]"),
            "纯文本 [0] [TODO]"
        );
        // Multi-byte UTF-8 immediately after numeric/time tokens must not panic on char boundaries.
        assert_eq!(
            strip_diarization_and_timestamps("[1.5秒] [1.5到2.0] [2.0版] [12:30开始]"),
            "[1.5秒] [1.5到2.0] [2.0版] [12:30开始]"
        );
        assert_eq!(
            strip_diarization_and_timestamps("[0.5 to 1.5] 英文时间范围"),
            "英文时间范围"
        );
        assert_eq!(
            strip_diarization_and_timestamps("比例 [16:9] 和 [4:3] 保留"),
            "比例 [16:9] 和 [4:3] 保留"
        );
        assert_eq!(
            strip_diarization_and_timestamps("非法秒数 [1:23:4] 保留"),
            "非法秒数 [1:23:4] 保留"
        );
    }

    #[test]
    fn normalize_lang_loopback_and_truncate_utf8_work_safely() {
        assert_eq!(normalize_iso639_lang("zh-CN"), "zh");
        assert_eq!(normalize_iso639_lang("zh_TW"), "zh");
        assert_eq!(normalize_iso639_lang("en-US"), "en");
        assert_eq!(normalize_iso639_lang("ja-JP"), "ja");
        assert_eq!(normalize_iso639_lang("auto"), "auto");
        assert_eq!(normalize_iso639_lang("  "), "");
        assert_eq!(normalize_iso639_lang("yue-Hant"), "yue");

        assert!(is_loopback_url("http://localhost:8000/v1/audio/transcriptions"));
        assert!(is_loopback_url("http://127.0.0.1:8080/v1"));
        assert!(is_loopback_url("http://127.0.0.9:9000/asr"));
        assert!(is_loopback_url("http://[::1]:8000/v1"));
        assert!(!is_loopback_url("https://api.openai.com/v1/audio/transcriptions"));
        assert!(!is_loopback_url("https://localhost.evil.example/v1"));
        assert!(!is_loopback_url("http://user@127.0.0.1/v1"));
        assert!(!is_loopback_url("http://user:pass@localhost:8000/v1"));
        assert!(!is_loopback_url("http://:pass@127.0.0.1/v1"));
        assert!(!is_loopback_url("not a url"));

        let cjk = "你好世界测试字符串";
        assert_eq!(truncate_utf8(cjk, 4), "你好世界");
        assert_eq!(truncate_utf8(cjk, 0), "");
        assert_eq!(truncate_utf8(cjk, 100), cjk);
    }
}
