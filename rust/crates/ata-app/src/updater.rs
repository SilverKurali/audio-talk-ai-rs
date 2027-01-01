use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ata_wayland::DoctorReport;
use base64::Engine;
use futures_util::StreamExt;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tracing::warn;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const KOE_REPO: &str = "SilverKurali/koe";
pub const KOE_REPO_URL: &str = "https://github.com/SilverKurali/koe";
pub const KOE_COPYLITE_REPO_URL: &str = "https://github.com/SilverKurali/KOE-CopyLite";
pub const KOE_ISSUES_URL: &str = "https://github.com/SilverKurali/koe/issues";

/// Trusted Ed25519 release verifying keys (32-byte raw public keys, hex-encoded).
/// Keeping a slice allows seamless future key rotation without breaking existing installations.
pub const RELEASE_VERIFYING_KEYS_HEX: &[&str] = &[
    "ef30843397963c2d6284565d0691af604df864e64dab78817c13f986edf61309",
];

const SILENT_CHECK_COOLDOWN_SECS: i64 = 24 * 60 * 60;
const STREAM_READ_TIMEOUT_SECS: u64 = 30;
pub const MAX_RPM_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const USER_AGENT: &str = concat!("Koe/", env!("CARGO_PKG_VERSION"), " (+https://github.com/SilverKurali/koe)");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSourceKind {
    Worker { base_url: &'static str },
    GitHubDirect { api_url: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateEndpoint {
    pub label: &'static str,
    pub kind: UpdateSourceKind,
    pub connect_timeout_secs: u64,
    pub request_timeout_secs: u64,
}

/// Ordered 3-tier failover chain:
/// 1. Custom domain via Cloudflare (`koe-update.silverkurali.top`) — fast NXDOMAIN fail-through if DNS not switched yet.
/// 2. Permanent free Cloudflare Workers subdomain (`koe-update.silverkurali.workers.dev`).
/// 3. Direct GitHub Releases API fallback.
pub const UPDATE_ENDPOINTS: &[UpdateEndpoint] = &[
    UpdateEndpoint {
        label: "Cloudflare 专属节点 (silverkurali.top)",
        kind: UpdateSourceKind::Worker {
            base_url: "https://koe-update.silverkurali.top",
        },
        connect_timeout_secs: 3,
        request_timeout_secs: 6,
    },
    UpdateEndpoint {
        label: "Cloudflare 加速节点 (workers.dev)",
        kind: UpdateSourceKind::Worker {
            base_url: "https://koe-update.silverkurali.workers.dev",
        },
        connect_timeout_secs: 5,
        request_timeout_secs: 10,
    },
    UpdateEndpoint {
        label: "GitHub 官方源",
        kind: UpdateSourceKind::GitHubDirect {
            api_url: "https://api.github.com/repos/SilverKurali/koe/releases/latest",
        },
        connect_timeout_secs: 8,
        request_timeout_secs: 15,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub size: u64,
    pub download_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub notes: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAssetInfo>,
    pub source_label: String,
    pub matched_endpoint_idx: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current: String,
        latest: Option<String>,
        source_label: String,
    },
    Available {
        current: String,
        manifest: Box<ReleaseManifest>,
        matching_asset: Option<ReleaseAssetInfo>,
        fedora_tag: Option<String>,
        arch: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStage {
    VerifyingSignature,
    Downloading,
    VerifyingHash,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub stage: DownloadStage,
}

#[derive(Debug, Deserialize)]
struct WorkerLatestResponse {
    version: Option<String>,
    tag: Option<String>,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<WorkerAsset>,
}

#[derive(Debug, Deserialize)]
struct WorkerAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    download_path: String,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseResponse {
    tag_name: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    browser_download_url: String,
}

/// Parses `vX.Y.Z` or `X.Y.Z-prerelease` into `(major, minor, patch, prerelease)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.trim().is_empty() => (c, Some(p.trim().to_string())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

/// Returns `true` iff `candidate` is strictly newer than `current` under SemVer rules.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (Some(cur), Some(cand)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let cur_num = (cur.0, cur.1, cur.2);
    let cand_num = (cand.0, cand.1, cand.2);
    if cand_num != cur_num {
        return cand_num > cur_num;
    }
    match (cur.3, cand.3) {
        (Some(_), None) => true,
        (None, Some(_)) | (None, None) => false,
        (Some(cur_pre), Some(cand_pre)) => cand_pre > cur_pre,
    }
}

/// Parses Fedora release tag (`fc44`, `fc45`, ...) from `/etc/os-release` content.
pub fn detect_fedora_release_tag(os_release_content: &str) -> Option<String> {
    let mut is_fedora = false;
    let mut version_id: Option<String> = None;
    for line in os_release_content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("ID=") {
            let cleaned = val.trim_matches('"').trim_matches('\'');
            if cleaned.eq_ignore_ascii_case("fedora") {
                is_fedora = true;
            }
        } else if let Some(val) = trimmed.strip_prefix("VERSION_ID=") {
            let cleaned = val.trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty() && cleaned.chars().all(|c| c.is_ascii_digit()) {
                version_id = Some(cleaned.to_string());
            }
        }
    }
    if is_fedora {
        version_id.map(|v| format!("fc{v}"))
    } else {
        None
    }
}

pub fn host_fedora_release_tag() -> Option<String> {
    let content = fs::read_to_string("/etc/os-release").ok()?;
    detect_fedora_release_tag(&content)
}

pub fn host_os_pretty_name() -> String {
    if let Ok(content) = fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(val) = line.trim().strip_prefix("PRETTY_NAME=") {
                let cleaned = val.trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    "Fedora Linux".to_string()
}

pub fn is_valid_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    if tag.contains("..")
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return false;
    }
    parse_semver(rest).is_some()
}

pub fn is_valid_rpm_asset_name(name: &str) -> bool {
    if !name.starts_with("koe-") || !name.ends_with(".rpm") || name.contains("..") {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub fn validate_release_manifest_binding(
    current_ver: &str,
    version: &str,
    tag: &str,
    asset_name: &str,
) -> Result<(), String> {
    if !is_valid_release_tag(tag) {
        return Err(format!("非法发布标签：{tag}"));
    }
    let clean_ver = version.trim().trim_start_matches('v');
    if tag != format!("v{clean_ver}") {
        return Err(format!("发布版本号 ({version}) 与标签 ({tag}) 不一致"));
    }
    if !is_newer_version(current_ver, clean_ver) {
        return Err(format!("远端版本 v{clean_ver} 不高于当前版本 v{current_ver}"));
    }
    if !is_valid_rpm_asset_name(asset_name) {
        return Err(format!("非法 RPM 文件名：{asset_name}"));
    }
    let expected_prefix = format!("koe-{clean_ver}-");
    if !asset_name.starts_with(&expected_prefix) {
        return Err(format!(
            "安装包文件名 ({asset_name}) 与声明版本 (v{clean_ver}) 不匹配，已拒绝防回放"
        ));
    }
    Ok(())
}

pub fn validate_download_byte_count(
    downloaded: u64,
    declared_total: Option<u64>,
) -> Result<(), String> {
    if let Some(total) = declared_total
        && total > MAX_RPM_DOWNLOAD_BYTES
    {
        return Err(format!(
            "安装包声明体积超出安全上限（{} MiB）",
            MAX_RPM_DOWNLOAD_BYTES / (1024 * 1024)
        ));
    }
    if downloaded > MAX_RPM_DOWNLOAD_BYTES {
        return Err(format!(
            "下载体积超出安全上限（{} MiB），已中止下载",
            MAX_RPM_DOWNLOAD_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

pub fn select_matching_rpm_asset<'a>(
    assets: &'a [ReleaseAssetInfo],
    fedora_tag: &str,
    arch: &str,
) -> Option<&'a ReleaseAssetInfo> {
    let suffix = format!(".{fedora_tag}.{arch}.rpm");
    assets
        .iter()
        .find(|a| is_valid_rpm_asset_name(&a.name) && a.name.ends_with(&suffix))
}

/// Verifies `sums_bytes` against `sig_bytes` (raw 64-byte Ed25519 or Base64-encoded 64 bytes)
/// using any trusted public key in `pubkeys_hex`. Fails closed on any mismatch or malformed input.
pub fn verify_sha256sums_signature(
    sums_bytes: &[u8],
    sig_bytes: &[u8],
    pubkeys_hex: &[&str],
) -> Result<(), String> {
    if sums_bytes.is_empty() {
        return Err("校验清单 SHA256SUMS.txt 为空".to_string());
    }
    if pubkeys_hex.is_empty() {
        return Err("未配置任何受信任的发布签名公钥".to_string());
    }

    let raw_sig: Vec<u8> = if sig_bytes.len() == 64 {
        sig_bytes.to_vec()
    } else if let Ok(sig_str) = std::str::from_utf8(sig_bytes) {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(sig_str.trim())
            .map_err(|_| "签名文件 SHA256SUMS.txt.sig 格式无效".to_string())?;
        if decoded.len() != 64 {
            return Err("签名文件 SHA256SUMS.txt.sig 长度无效".to_string());
        }
        decoded
    } else {
        return Err("签名文件 SHA256SUMS.txt.sig 长度无效".to_string());
    };

    for key_hex in pubkeys_hex {
        let Ok(key_bytes) = hex::decode(key_hex.trim()) else {
            continue;
        };
        if key_bytes.len() != 32 {
            continue;
        }
        let verifier = UnparsedPublicKey::new(&ED25519, &key_bytes);
        if verifier.verify(sums_bytes, &raw_sig).is_ok() {
            return Ok(());
        }
    }

    Err("Ed25519 发布签名校验失败，已拒绝安装未受信任的更新包".to_string())
}

/// Extracts the expected lowercase 64-char SHA-256 hex digest for `filename` from `SHA256SUMS.txt`.
pub fn extract_expected_sha256(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let raw_name = parts.next()?;
        let name = raw_name.strip_prefix('*').unwrap_or(raw_name);
        if name == filename && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn should_run_silent_check_at(last_check_epoch: Option<i64>, now_epoch: i64) -> bool {
    match last_check_epoch {
        None => true,
        Some(prev) => now_epoch.saturating_sub(prev) >= SILENT_CHECK_COOLDOWN_SECS,
    }
}

pub fn last_update_check_state_path() -> PathBuf {
    if let Ok(xdg_state) = std::env::var("XDG_STATE_HOME")
        && !xdg_state.trim().is_empty()
    {
        return PathBuf::from(xdg_state)
            .join("koe")
            .join("last-update-check");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("koe")
        .join("last-update-check")
}

pub fn should_run_silent_check_now() -> bool {
    let now = chrono::Utc::now().timestamp();
    let last = fs::read_to_string(last_update_check_state_path())
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok());
    should_run_silent_check_at(last, now)
}

pub fn record_update_check_timestamp() {
    let path = last_update_check_state_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let now = chrono::Utc::now().timestamp().to_string();
    let _ = fs::write(&path, now);
}

pub fn updates_cache_dir() -> PathBuf {
    if let Ok(xdg_cache) = std::env::var("XDG_CACHE_HOME")
        && !xdg_cache.trim().is_empty()
    {
        return PathBuf::from(xdg_cache).join("koe").join("updates");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".cache")
        .join("koe")
        .join("updates")
}

pub fn format_system_info_markdown(doctor: Option<&DoctorReport>) -> String {
    let os_pretty = host_os_pretty_name();
    let arch = std::env::consts::ARCH;
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".to_string());
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string());
    let doctor_line = match doctor {
        Some(rep) => {
            let ok_count = rep.checks.iter().filter(|c| c.ok).count();
            let total = rep.checks.len();
            let status = if rep.healthy() { "正常" } else { "存在必需项异常" };
            format!("{status}（{ok_count}/{total} 通过）")
        }
        None => "未获取".to_string(),
    };
    format!(
        "- **Koe 版本**：v{CURRENT_VERSION}\n\
         - **操作系统**：{os_pretty} ({arch})\n\
         - **桌面会话**：{desktop} ({session})\n\
         - **环境诊断**：{doctor_line}\n\
         - **项目主页**：{KOE_REPO_URL}"
    )
}

fn build_http_client(connect_secs: u64, request_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(connect_secs))
        .timeout(Duration::from_secs(request_secs))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))
}

fn build_streaming_client(connect_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(connect_secs))
        .read_timeout(Duration::from_secs(STREAM_READ_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("初始化下载客户端失败：{e}"))
}

async fn fetch_manifest_from_endpoint(
    idx: usize,
    ep: &UpdateEndpoint,
) -> Result<Option<ReleaseManifest>, String> {
    let client = build_http_client(ep.connect_timeout_secs, ep.request_timeout_secs)?;
    match ep.kind {
        UpdateSourceKind::Worker { base_url } => {
            let url = format!("{base_url}/api/latest");
            let resp = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("{} 连接失败：{e}", ep.label))?;
            if !resp.status().is_success() {
                return Err(format!("{} 返回 HTTP {}", ep.label, resp.status()));
            }
            let data: WorkerLatestResponse = resp
                .json()
                .await
                .map_err(|e| format!("{} 返回 JSON 无效：{e}", ep.label))?;
            let (Some(version), Some(tag)) = (data.version, data.tag) else {
                return Ok(None);
            };
            let clean_ver = version.trim().trim_start_matches('v').to_string();
            let clean_tag = tag.trim().to_string();
            if !is_valid_release_tag(&clean_tag) || clean_tag != format!("v{clean_ver}") {
                return Err(format!(
                    "{} 返回了非法或不匹配的版本/标签（{version} / {tag}）",
                    ep.label
                ));
            }
            let expected_prefix = format!("koe-{clean_ver}-");
            let assets = data
                .assets
                .into_iter()
                .filter(|a| {
                    is_valid_rpm_asset_name(&a.name) && a.name.starts_with(&expected_prefix)
                })
                .map(|a| ReleaseAssetInfo {
                    name: a.name,
                    size: a.size,
                    download_path: a.download_path,
                })
                .collect();
            Ok(Some(ReleaseManifest {
                version: clean_ver,
                tag: clean_tag,
                published_at: data.published_at,
                notes: data.notes,
                html_url: data.html_url,
                assets,
                source_label: ep.label.to_string(),
                matched_endpoint_idx: idx,
            }))
        }
        UpdateSourceKind::GitHubDirect { api_url } => {
            let resp = client
                .get(api_url)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .map_err(|e| format!("{} 连接失败：{e}", ep.label))?;
            if resp.status().as_u16() == 404 {
                return Ok(None);
            }
            if !resp.status().is_success() {
                return Err(format!("{} 返回 HTTP {}", ep.label, resp.status()));
            }
            let data: GitHubReleaseResponse = resp
                .json()
                .await
                .map_err(|e| format!("{} 返回 JSON 无效：{e}", ep.label))?;
            let tag = data.tag_name.trim().to_string();
            let version = tag.strip_prefix('v').unwrap_or(&tag).to_string();
            if !is_valid_release_tag(&tag) || tag != format!("v{version}") {
                return Err(format!("{} 返回了非法发布标签（{tag}）", ep.label));
            }
            let expected_prefix = format!("koe-{version}-");
            let assets = data
                .assets
                .into_iter()
                .filter(|a| {
                    is_valid_rpm_asset_name(&a.name) && a.name.starts_with(&expected_prefix)
                })
                .map(|a| ReleaseAssetInfo {
                    name: a.name,
                    size: a.size,
                    download_path: a.browser_download_url,
                })
                .collect();
            Ok(Some(ReleaseManifest {
                version,
                tag,
                published_at: data.published_at,
                notes: data.body.unwrap_or_default(),
                html_url: data.html_url,
                assets,
                source_label: ep.label.to_string(),
                matched_endpoint_idx: idx,
            }))
        }
    }
}

/// Checks for newer Koe releases across the 3-tier failover chain.
pub async fn check_for_update() -> Result<UpdateCheckResult, String> {
    let mut errors = Vec::new();
    for (idx, ep) in UPDATE_ENDPOINTS.iter().enumerate() {
        match fetch_manifest_from_endpoint(idx, ep).await {
            Ok(Some(manifest)) => {
                record_update_check_timestamp();
                if is_newer_version(CURRENT_VERSION, &manifest.version) {
                    let fc_tag = host_fedora_release_tag();
                    let arch = std::env::consts::ARCH.to_string();
                    let matching_asset = fc_tag
                        .as_deref()
                        .and_then(|fc| select_matching_rpm_asset(&manifest.assets, fc, &arch))
                        .cloned();
                    return Ok(UpdateCheckResult::Available {
                        current: CURRENT_VERSION.to_string(),
                        manifest: Box::new(manifest),
                        matching_asset,
                        fedora_tag: fc_tag,
                        arch,
                    });
                }
                return Ok(UpdateCheckResult::UpToDate {
                    current: CURRENT_VERSION.to_string(),
                    latest: Some(manifest.version),
                    source_label: manifest.source_label,
                });
            }
            Ok(None) => {
                record_update_check_timestamp();
                return Ok(UpdateCheckResult::UpToDate {
                    current: CURRENT_VERSION.to_string(),
                    latest: None,
                    source_label: ep.label.to_string(),
                });
            }
            Err(err) => {
                warn!(endpoint = ep.label, %err, "update check endpoint failed; trying next tier");
                errors.push(err);
            }
        }
    }
    Err(format!(
        "所有更新节点均不可达（{}）",
        errors.join("；")
    ))
}

fn asset_download_url_for_endpoint(ep: &UpdateEndpoint, tag: &str, filename: &str) -> String {
    match ep.kind {
        UpdateSourceKind::Worker { base_url } => {
            format!("{base_url}/download/{tag}/{filename}")
        }
        UpdateSourceKind::GitHubDirect { .. } => {
            format!("https://github.com/{KOE_REPO}/releases/download/{tag}/{filename}")
        }
    }
}

fn ordered_endpoint_indices(preferred_idx: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(UPDATE_ENDPOINTS.len());
    if preferred_idx < UPDATE_ENDPOINTS.len() {
        order.push(preferred_idx);
    }
    for i in 0..UPDATE_ENDPOINTS.len() {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    order
}

fn cleanup_file_silent(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Downloads `asset` using the 3-tier failover chain, enforcing Ed25519 signature verification
/// over `SHA256SUMS.txt` and streaming SHA-256 verification over the downloaded RPM.
pub async fn download_and_verify_update<F>(
    manifest: &ReleaseManifest,
    asset: &ReleaseAssetInfo,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    validate_release_manifest_binding(
        CURRENT_VERSION,
        &manifest.version,
        &manifest.tag,
        &asset.name,
    )?;

    let cache_dir = updates_cache_dir();
    fs::create_dir_all(&cache_dir).map_err(|e| format!("创建更新缓存目录失败：{e}"))?;
    let final_path = cache_dir.join(&asset.name);
    let part_path = cache_dir.join(format!("{}.part", asset.name));

    let mut errors = Vec::new();
    for idx in ordered_endpoint_indices(manifest.matched_endpoint_idx) {
        if cancel.is_cancelled() {
            cleanup_file_silent(&part_path);
            return Err("已取消下载".to_string());
        }
        let ep = &UPDATE_ENDPOINTS[idx];
        match try_download_verified_from_endpoint(
            ep,
            &manifest.tag,
            asset,
            &part_path,
            &final_path,
            &cancel,
            &on_progress,
        )
        .await
        {
            Ok(path) => return Ok(path),
            Err(err) => {
                cleanup_file_silent(&part_path);
                if cancel.is_cancelled() {
                    return Err("已取消下载".to_string());
                }
                warn!(endpoint = ep.label, %err, "verified update download failed; failing over");
                errors.push(format!("{}：{}", ep.label, err));
            }
        }
    }

    Err(format!("下载并校验更新失败（{}）", errors.join("；")))
}

async fn try_download_verified_from_endpoint<F>(
    ep: &UpdateEndpoint,
    tag: &str,
    asset: &ReleaseAssetInfo,
    part_path: &Path,
    final_path: &Path,
    cancel: &CancellationToken,
    on_progress: &F,
) -> Result<PathBuf, String>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    on_progress(DownloadProgress {
        downloaded_bytes: 0,
        total_bytes: if asset.size > 0 { Some(asset.size) } else { None },
        stage: DownloadStage::VerifyingSignature,
    });

    let meta_client = build_http_client(ep.connect_timeout_secs, ep.request_timeout_secs)?;
    let sums_url = asset_download_url_for_endpoint(ep, tag, "SHA256SUMS.txt");
    let sig_url = asset_download_url_for_endpoint(ep, tag, "SHA256SUMS.txt.sig");

    let sums_resp = meta_client
        .get(&sums_url)
        .send()
        .await
        .map_err(|e| format!("拉取 SHA256SUMS.txt 失败：{e}"))?;
    if !sums_resp.status().is_success() {
        return Err(format!("SHA256SUMS.txt 不可用（HTTP {}）", sums_resp.status()));
    }
    let sums_bytes = sums_resp
        .bytes()
        .await
        .map_err(|e| format!("读取 SHA256SUMS.txt 失败：{e}"))?;

    let sig_resp = meta_client
        .get(&sig_url)
        .send()
        .await
        .map_err(|e| format!("拉取 SHA256SUMS.txt.sig 失败：{e}"))?;
    if !sig_resp.status().is_success() {
        return Err(format!(
            "该版本缺少 Ed25519 签名文件 SHA256SUMS.txt.sig（HTTP {}）",
            sig_resp.status()
        ));
    }
    let sig_bytes = sig_resp
        .bytes()
        .await
        .map_err(|e| format!("读取 SHA256SUMS.txt.sig 失败：{e}"))?;

    verify_sha256sums_signature(&sums_bytes, &sig_bytes, RELEASE_VERIFYING_KEYS_HEX)?;

    let sums_text =
        std::str::from_utf8(&sums_bytes).map_err(|_| "SHA256SUMS.txt 不是有效 UTF-8".to_string())?;
    let expected_sha256 = extract_expected_sha256(sums_text, &asset.name)
        .ok_or_else(|| format!("SHA256SUMS.txt 中未找到 {} 的哈希记录", asset.name))?;

    // Stream RPM download while computing SHA-256 on the fly.
    let stream_client = build_streaming_client(ep.connect_timeout_secs)?;
    let rpm_url = asset_download_url_for_endpoint(ep, tag, &asset.name);
    let rpm_resp = stream_client
        .get(&rpm_url)
        .send()
        .await
        .map_err(|e| format!("请求 RPM 下载失败：{e}"))?;
    if !rpm_resp.status().is_success() {
        return Err(format!("RPM 下载失败（HTTP {}）", rpm_resp.status()));
    }

    let total_bytes = rpm_resp
        .content_length()
        .or((asset.size > 0).then_some(asset.size));
    validate_download_byte_count(0, total_bytes)?;
    let mut file =
        fs::File::create(part_path).map_err(|e| format!("创建临时下载文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;

    on_progress(DownloadProgress {
        downloaded_bytes: 0,
        total_bytes,
        stage: DownloadStage::Downloading,
    });

    let mut stream = rpm_resp.bytes_stream();
    while let Some(chunk_res) = tokio::select! {
        _ = cancel.cancelled() => {
            return Err("已取消下载".to_string());
        }
        next = stream.next() => next,
    } {
        let chunk = chunk_res.map_err(|e| format!("下载数据流中断：{e}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        validate_download_byte_count(downloaded, total_bytes)?;
        file.write_all(&chunk)
            .map_err(|e| format!("写入临时文件失败：{e}"))?;
        hasher.update(&chunk);
        on_progress(DownloadProgress {
            downloaded_bytes: downloaded,
            total_bytes,
            stage: DownloadStage::Downloading,
        });
    }
    file.flush().map_err(|e| format!("刷新临时文件失败：{e}"))?;
    drop(file);

    on_progress(DownloadProgress {
        downloaded_bytes: downloaded,
        total_bytes,
        stage: DownloadStage::VerifyingHash,
    });

    let actual_sha256 = hex::encode(hasher.finalize());
    if actual_sha256 != expected_sha256 {
        return Err(format!(
            "SHA-256 校验不匹配（期望 {expected_sha256}，实际 {actual_sha256}），已删除损坏文件"
        ));
    }

    fs::rename(part_path, final_path).map_err(|e| format!("保存已校验 RPM 失败：{e}"))?;

    on_progress(DownloadProgress {
        downloaded_bytes: downloaded,
        total_bytes,
        stage: DownloadStage::Ready,
    });
    Ok(final_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_patch_minor_major_and_prerelease() {
        assert!(is_newer_version("0.4.0", "0.4.1"));
        assert!(is_newer_version("0.4.0", "v0.5.0"));
        assert!(is_newer_version("0.4.0", "1.0.0"));
        assert!(is_newer_version("0.4.1-rc.1", "0.4.1"));
        assert!(!is_newer_version("0.4.0", "0.4.0"));
        assert!(!is_newer_version("0.4.1", "0.4.0"));
        assert!(!is_newer_version("0.4.1", "0.4.1-rc.1"));
        assert!(!is_newer_version("0.4.0", "not-a-version"));
    }

    #[test]
    fn fedora_os_release_and_rpm_asset_matching_select_exact_platform() {
        let os_rel = "NAME=\"Fedora Linux\"\nVERSION_ID=45\nID=fedora\n";
        assert_eq!(detect_fedora_release_tag(os_rel).as_deref(), Some("fc45"));
        assert_eq!(
            detect_fedora_release_tag("ID=ubuntu\nVERSION_ID=\"24.04\"\n"),
            None
        );

        let assets = vec![
            ReleaseAssetInfo {
                name: "koe-0.4.1-1.fc44.x86_64.rpm".into(),
                size: 100,
                download_path: "/download/v0.4.1/koe-0.4.1-1.fc44.x86_64.rpm".into(),
            },
            ReleaseAssetInfo {
                name: "koe-0.4.1-1.fc45.x86_64.rpm".into(),
                size: 200,
                download_path: "/download/v0.4.1/koe-0.4.1-1.fc45.x86_64.rpm".into(),
            },
        ];
        let matched = select_matching_rpm_asset(&assets, "fc45", "x86_64").unwrap();
        assert_eq!(matched.name, "koe-0.4.1-1.fc45.x86_64.rpm");
        assert!(select_matching_rpm_asset(&assets, "fc45", "aarch64").is_none());
    }

    #[test]
    fn ed25519_signature_verification_fails_closed_and_supports_key_rotation() {
        let rng = SystemRandom::new();
        let pkcs8_a = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp_a = Ed25519KeyPair::from_pkcs8(pkcs8_a.as_ref()).unwrap();
        let pub_a = hex::encode(kp_a.public_key().as_ref());

        let pkcs8_b = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp_b = Ed25519KeyPair::from_pkcs8(pkcs8_b.as_ref()).unwrap();
        let pub_b = hex::encode(kp_b.public_key().as_ref());

        let sums = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  koe-0.4.1-1.fc45.x86_64.rpm\n";
        let sig_a = kp_a.sign(sums);
        let sig_a_b64 = base64::engine::general_purpose::STANDARD.encode(sig_a.as_ref());

        // Valid raw signature & base64 signature both pass with multi-key rotation slice.
        assert!(verify_sha256sums_signature(sums, sig_a.as_ref(), &[&pub_b, &pub_a]).is_ok());
        assert!(verify_sha256sums_signature(sums, sig_a_b64.as_bytes(), &[&pub_a]).is_ok());

        // Tampered content fails closed.
        let tampered = b"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff  koe-0.4.1-1.fc45.x86_64.rpm\n";
        assert!(verify_sha256sums_signature(tampered, sig_a.as_ref(), &[&pub_a]).is_err());

        // Wrong public key (e.g., hijacked expired domain) fails closed.
        assert!(verify_sha256sums_signature(sums, sig_a.as_ref(), &[&pub_b]).is_err());

        // Corrupted / truncated signature fails closed.
        assert!(verify_sha256sums_signature(sums, b"short", &[&pub_a]).is_err());
        assert!(verify_sha256sums_signature(b"", sig_a.as_ref(), &[&pub_a]).is_err());
    }

    #[test]
    fn embedded_release_public_keys_are_valid_32_byte_hex() {
        assert!(!RELEASE_VERIFYING_KEYS_HEX.is_empty());
        for key in RELEASE_VERIFYING_KEYS_HEX {
            let bytes = hex::decode(key).expect("embedded pubkey must be valid hex");
            assert_eq!(bytes.len(), 32);
        }
    }

    #[test]
    fn sha256sums_parser_and_24h_cooldown_behave_accurately() {
        let sums = "AABBCCDD0123456789abcdef0123456789abcdef0123456789abcdef01234567  koe-0.4.1-1.fc45.x86_64.rpm\n\
                    1111111111111111111111111111111111111111111111111111111111111111 *koe-0.4.1-1.fc44.aarch64.rpm\n";
        assert_eq!(
            extract_expected_sha256(sums, "koe-0.4.1-1.fc45.x86_64.rpm").as_deref(),
            Some("aabbccdd0123456789abcdef0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(
            extract_expected_sha256(sums, "koe-0.4.1-1.fc44.aarch64.rpm").as_deref(),
            Some("1111111111111111111111111111111111111111111111111111111111111111")
        );
        assert!(extract_expected_sha256(sums, "missing.rpm").is_none());

        assert!(should_run_silent_check_at(None, 1000));
        assert!(!should_run_silent_check_at(Some(1000), 1000 + 86_399));
        assert!(should_run_silent_check_at(Some(1000), 1000 + 86_400));
    }

    #[test]
    fn ordered_endpoints_prioritize_matched_tier_and_preserve_all_fallbacks() {
        assert_eq!(ordered_endpoint_indices(0), vec![0, 1, 2]);
        assert_eq!(ordered_endpoint_indices(1), vec![1, 0, 2]);
        assert_eq!(ordered_endpoint_indices(2), vec![2, 0, 1]);
    }

    #[test]
    fn release_tag_and_rpm_asset_validators_block_path_traversal_and_url_injection() {
        assert!(is_valid_release_tag("v0.4.1"));
        assert!(is_valid_release_tag("v1.2.3-rc.1"));
        assert!(!is_valid_release_tag("v0.4.1/../../evil"));
        assert!(!is_valid_release_tag("v0.4.1?foo=bar"));
        assert!(!is_valid_release_tag("v0.4.1#frag"));
        assert!(!is_valid_release_tag("0.4.1"));

        assert!(is_valid_rpm_asset_name("koe-0.4.1-1.fc45.x86_64.rpm"));
        assert!(!is_valid_rpm_asset_name("koe-x/../../victim.fc45.x86_64.rpm"));
        assert!(!is_valid_rpm_asset_name("koe-..\\evil.fc45.x86_64.rpm"));
        assert!(!is_valid_rpm_asset_name("koe-0.4.1..fc45.x86_64.rpm"));
        assert!(!is_valid_rpm_asset_name("koe-0.4.1-1.fc45.x86_64.rpm?x=1"));
        assert!(!is_valid_rpm_asset_name("other-0.4.1-1.fc45.x86_64.rpm"));
    }

    #[test]
    fn version_binding_rejects_spoofed_version_replay_against_older_signed_release() {
        assert!(
            validate_release_manifest_binding(
                "0.4.0",
                "0.4.1",
                "v0.4.1",
                "koe-0.4.1-1.fc45.x86_64.rpm"
            )
            .is_ok()
        );
        // Spoofed version 9.9.9 pointing to older signed tag v0.3.9 must fail.
        assert!(
            validate_release_manifest_binding(
                "0.4.0",
                "9.9.9",
                "v0.3.9",
                "koe-0.3.9-1.fc45.x86_64.rpm"
            )
            .is_err()
        );
        // Matching tag v0.4.1 but older RPM filename inside manifest must fail.
        assert!(
            validate_release_manifest_binding(
                "0.4.0",
                "0.4.1",
                "v0.4.1",
                "koe-0.3.9-1.fc45.x86_64.rpm"
            )
            .is_err()
        );
        // Non-newer version must fail.
        assert!(
            validate_release_manifest_binding(
                "0.4.0",
                "0.4.0",
                "v0.4.0",
                "koe-0.4.0-1.fc45.x86_64.rpm"
            )
            .is_err()
        );
    }

    #[test]
    fn streaming_download_cap_rejects_oversized_payload() {
        assert!(validate_download_byte_count(5 * 1024 * 1024, Some(5 * 1024 * 1024)).is_ok());
        assert!(validate_download_byte_count(MAX_RPM_DOWNLOAD_BYTES, None).is_ok());
        assert!(validate_download_byte_count(MAX_RPM_DOWNLOAD_BYTES + 1, None).is_err());
        assert!(validate_download_byte_count(0, Some(MAX_RPM_DOWNLOAD_BYTES + 1)).is_err());
    }
}
