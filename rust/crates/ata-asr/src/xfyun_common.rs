use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{Duration, Utc};
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use serde::Deserialize;
use sha1::Sha1;
use sha2::Sha256;

type HmacSha1 = Hmac<Sha1>;
type HmacSha256 = Hmac<Sha256>;

pub const XFYUN_FRAME_SIZE: usize = 1280;

/// Percent-encoding matching Go's `net/url.QueryEscape` (RFC 3986 unreserved
/// plus `' ' -> '+'`), used for exact iFlytek signature compatibility.
pub fn query_escape_go(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            other => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0F) as usize] as char);
            }
        }
    }
    out
}

pub fn encode_query_params(params: &BTreeMap<String, String>) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", query_escape_go(k), query_escape_go(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn rfc1123_gmt_now() -> String {
    Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

pub fn beijing_iso8601_now() -> String {
    (Utc::now() + Duration::hours(8))
        .format("%Y-%m-%dT%H:%M:%S+0800")
        .to_string()
}

pub fn hmac_sha256_base64(secret: &str, message: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(message.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

pub fn sha256_digest_header(body: &[u8]) -> String {
    let hash = Sha256::digest(body);
    format!("SHA-256={}", STANDARD.encode(hash))
}

pub fn build_hmac_sha256_ws_url(
    host: &str,
    path: &str,
    api_key: &str,
    api_secret: &str,
    rfc1123_date: &str,
) -> String {
    let sign_origin = format!("host: {host}\ndate: {rfc1123_date}\nGET {path} HTTP/1.1");
    let signature = hmac_sha256_base64(api_secret, &sign_origin);
    let auth_origin = format!(
        "api_key=\"{api_key}\",algorithm=\"hmac-sha256\",headers=\"host date request-line\",signature=\"{signature}\""
    );
    let authorization = STANDARD.encode(auth_origin.as_bytes());
    format!(
        "wss://{host}{path}?authorization={}&date={}&host={host}",
        query_escape_go(&authorization),
        query_escape_go(rfc1123_date)
    )
}

pub fn sign_md5_hmac_sha1(app_id: &str, ts: &str, secret: &str) -> String {
    let base = format!("{app_id}{ts}");
    let digest = Md5::digest(base.as_bytes());
    let mut md5_hex = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(md5_hex, "{b:02x}");
    }
    let mut mac = HmacSha1::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(md5_hex.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

pub fn sign_sorted_params_hmac_sha1(
    params: &BTreeMap<String, String>,
    secret: &str,
    escape_keys: bool,
) -> String {
    let mut parts = Vec::new();
    for (k, v) in params {
        if k == "signature" || v.is_empty() {
            continue;
        }
        let encoded_k = if escape_keys {
            query_escape_go(k)
        } else {
            k.clone()
        };
        parts.push(format!("{encoded_k}={}", query_escape_go(v)));
    }
    let base = parts.join("&");
    let mut mac = HmacSha1::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(base.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

/// Attenuates s16le PCM by 1/3 to prevent iFlytek clipping saturation, matching legacy Go behavior.
pub fn attenuate_pcm_for_xfyun(pcm: &[u8]) -> Vec<u8> {
    if pcm.len() < 2 {
        return pcm.to_vec();
    }
    let mut out = pcm.to_vec();
    let (chunks, _) = out.as_chunks_mut::<2>();
    for chunk in chunks {
        let s = i32::from(i16::from_le_bytes(*chunk));
        let v = (s / 3).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        *chunk = v.to_le_bytes();
    }
    out
}

/// Dynamic correction (`dwa=wpgs`) segment assembler shared by `xfyun-spark` and `xfyun-iat`.
#[derive(Debug, Default)]
pub struct WpgsAssembler {
    segments: BTreeMap<i32, String>,
    plain_acc: String,
}

impl WpgsAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, sn: i32, pgs: &str, rg: &[i32], text: &str) -> String {
        match pgs {
            "rpl" if rg.len() >= 2 => {
                for id in rg[0]..=rg[1] {
                    self.segments.remove(&id);
                }
                self.segments.insert(sn, text.to_string());
                self.joined_segments()
            }
            "apd" => {
                self.segments.insert(sn, text.to_string());
                self.joined_segments()
            }
            _ => {
                self.plain_acc.push_str(text);
                self.plain_acc.clone()
            }
        }
    }

    fn joined_segments(&self) -> String {
        let mut out = String::new();
        for seg in self.segments.values() {
            out.push_str(seg);
        }
        out
    }
}

#[derive(Deserialize)]
pub struct WsItem {
    #[serde(default)]
    pub cw: Vec<CwItem>,
}

#[derive(Deserialize)]
pub struct CwItem {
    #[serde(default)]
    pub w: String,
}

pub fn concat_ws_words(ws: &[WsItem]) -> String {
    let mut out = String::new();
    for item in ws {
        for cw in &item.cw {
            out.push_str(&cw.w);
        }
    }
    out
}

#[derive(Deserialize)]
struct LatticeWrapper {
    #[serde(default)]
    lattice: Vec<LatticeEntry>,
}

#[derive(Deserialize)]
struct LatticeEntry {
    #[serde(default)]
    json_1best: String,
}

#[derive(Deserialize)]
struct LatticeBest {
    #[serde(default)]
    st: LatticeSt,
}

#[derive(Default, Deserialize)]
struct LatticeSt {
    #[serde(default)]
    rt: Vec<LatticeRt>,
}

#[derive(Deserialize)]
struct LatticeRt {
    #[serde(default)]
    ws: Vec<WsItem>,
}

pub fn parse_lattice_result(order_result: &str) -> Result<String, String> {
    if order_result.is_empty() {
        return Ok(String::new());
    }
    let wrapper: LatticeWrapper =
        serde_json::from_str(order_result).map_err(|e| format!("parse lattice json: {e}"))?;
    let mut out = String::new();
    for entry in wrapper.lattice {
        if let Ok(best) = serde_json::from_str::<LatticeBest>(&entry.json_1best) {
            for rt in best.st.rt {
                out.push_str(&concat_ws_words(&rt.ws));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xfyun_hmac_sha256_auth_url_matches_spec() {
        let url = build_hmac_sha256_ws_url(
            "iat.xf-yun.com",
            "/v1",
            "test_key",
            "test_secret",
            "Mon, 02 Jan 2006 15:04:05 GMT",
        );
        assert!(url.starts_with("wss://iat.xf-yun.com/v1?authorization="));
        assert!(url.contains("&date=Mon%2C+02+Jan+2006+15%3A04%3A05+GMT&host=iat.xf-yun.com"));
        let url2 = build_hmac_sha256_ws_url(
            "iat.xf-yun.com",
            "/v1",
            "test_key",
            "test_secret",
            "Mon, 02 Jan 2006 15:04:05 GMT",
        );
        assert_eq!(url, url2);
    }

    #[test]
    fn xfyun_wpgs_assembler_handles_apd_and_rpl_segments() {
        let mut asm = WpgsAssembler::new();
        assert_eq!(asm.apply(1, "apd", &[], "你好"), "你好");
        assert_eq!(asm.apply(2, "apd", &[], "世"), "你好世");
        assert_eq!(asm.apply(3, "rpl", &[1, 2], "你好世界"), "你好世界");
        assert_eq!(asm.apply(4, "apd", &[], "！"), "你好世界！");
    }

    #[test]
    fn xfyun_rtasr_and_lfasr_signatures_match_reference_vectors() {
        let mut p1 = BTreeMap::new();
        p1.insert("appId".to_string(), "AID".to_string());
        p1.insert("lang".to_string(), "zh".to_string());
        p1.insert("pd".to_string(), "tech".to_string());
        assert_eq!(
            sign_sorted_params_hmac_sha1(&p1, "rtasr_secret", true),
            "ORog2dAGcT4DL8ThBfaXdSbdt4A="
        );

        let mut p2 = BTreeMap::new();
        p2.insert("a k".to_string(), "v+l".to_string());
        assert_eq!(
            sign_sorted_params_hmac_sha1(&p2, "rtasr_secret", true),
            "ipIGnMWM2f0G29N4PonzFBxrTrY="
        );

        assert_eq!(
            sign_md5_hmac_sha1("test_app", "1700000000000", "test_secret"),
            "eSg8Bi4MLhy6YPwXeQNqX/SMHTM="
        );

        let mut p3 = BTreeMap::new();
        p3.insert("accessKeyId".to_string(), "AKvalue".to_string());
        p3.insert("appId".to_string(), "AID".to_string());
        p3.insert("dateTime".to_string(), "20260812T120000".to_string());
        p3.insert("language".to_string(), "cn".to_string());
        p3.insert("signatureRandom".to_string(), "RND".to_string());
        assert_eq!(
            sign_sorted_params_hmac_sha1(&p3, "lm_secret", false),
            "jfE+yj2EZraYk5kFbqadAQeLQz8="
        );

        let mut p4 = BTreeMap::new();
        p4.insert("appId".to_string(), "A".to_string());
        p4.insert("dateTime".to_string(), "2026+08 12".to_string());
        assert_eq!(
            sign_sorted_params_hmac_sha1(&p4, "lm_secret", false),
            "S8cvjFsMKxZ9y9qem9khyu+2uz8="
        );
    }
}
