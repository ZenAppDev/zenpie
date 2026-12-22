pub mod archive;
pub mod auto;
pub mod driver;
pub mod locks;
mod reconcile;
pub mod replace;
mod stage;
pub mod status;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use auto::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, IdleAutoUpdateGuard,
    MAX_AUTO_APPLY_FAILURES, UPDATE_PREFS_FILE, UpdatePreferences, auto_apply_backoff,
    should_auto_apply_when_idle,
};
pub use driver::OtaDriver;
pub use locks::{ExternalPackageManager, OtaLock, OtaLockKind, detect_external_package_manager};
pub use reconcile::{
    clean_staging_files, cleanup_previous_binaries, cleanup_stale_stages, reconcile_pending_update,
};
pub use stage::{download_and_stage, download_and_stage_with_progress};
pub use status::{
    BlockedVersionEntry, BlockedVersions, OTA_BLOCKED_FILE, OTA_PENDING_HEALTH_FILE,
    OTA_STATUS_FILE, OtaMachine, OtaPhase, OtaStatus, PendingHealth, STALE_DOWNLOAD_GRACE_SECS,
    STARTUP_HEALTH_TIMEOUT_SECS,
};

pub const DEFAULT_API_BASE: &str = "https://api.github.com/repos/ZenAppDev/zenpie";
pub const DEFAULT_DOWNLOAD_BASE: &str = "https://github.com/ZenAppDev/zenpie";
pub const APPLY_ARG: &str = "--zenpie-apply-update";

pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
pub const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_PENDING_ATTEMPTS: u32 = 3;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OtaError {
    #[error("检查或下载更新失败：{0}")]
    Http(String),
    #[error("发布版本 {tag} 缺少资产 {expected}")]
    MissingAsset { tag: String, expected: String },
    #[error("更新下载地址不合法：{0}")]
    UntrustedUrl(String),
    #[error("校验文件不合法：{0}")]
    InvalidChecksum(String),
    #[error("{what} SHA-256 不匹配：期望 {expected}，实际 {actual}")]
    ChecksumMismatch {
        what: String,
        expected: String,
        actual: String,
    },
    #[error("更新归档不安全：{0}")]
    UnsafeArchive(String),
    #[error("{what}超过体积上限（{limit} 字节）")]
    SizeLimitExceeded { what: String, limit: u64 },
    #[error("暂存更新清单无效：{0}")]
    InvalidManifest(String),
    #[error("{0}")]
    TargetNotWritable(String),
    #[error("当前安装由 {manager} 管理，请运行 `{command}` 更新")]
    ManagedExternally { manager: String, command: String },
    #[error("更新替换失败：{0}")]
    Replace(String),
    #[error("IO 失败：{0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{n}"),
            Self::AlphaNum(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PreId>,
}

fn parse_strict_u64(seg: &str) -> Option<u64> {
    if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if seg.len() > 1 && seg.starts_with('0') {
        return None;
    }
    seg.parse::<u64>().ok()
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        if s.is_empty() || s.contains('+') {
            return None;
        }
        let (core, pre_opt) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parse_strict_u64(parts.next()?)?;
        let minor = parse_strict_u64(parts.next()?)?;
        let patch = parse_strict_u64(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_opt {
            if pre.is_empty() {
                return None;
            }
            for seg in pre.split('.') {
                if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return None;
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) {
                    prerelease.push(PreId::Numeric(parse_strict_u64(seg)?));
                } else {
                    prerelease.push(PreId::AlphaNum(seg.to_string()));
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }

    pub fn macos_bundle_version(&self) -> String {
        if let [PreId::AlphaNum(tag), PreId::Numeric(n)] = self.prerelease.as_slice()
            && tag == "rc"
            && *n > 0
        {
            return format!("{}.{}.{}.{}", self.major, self.minor, self.patch, n);
        }
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            f.write_str("-")?;
            for (idx, id) in self.prerelease.iter().enumerate() {
                if idx > 0 {
                    f.write_str(".")?;
                }
                write!(f, "{id}")?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Prerelease,
}

impl UpdateChannel {
    pub const fn allows_prereleases(self) -> bool {
        matches!(self, Self::Prerelease)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AssetFamily {
    Zenpie,
}

impl AssetFamily {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Zenpie => "zenpie",
        }
    }

    pub fn expected_binaries(self, os: &str) -> Vec<String> {
        let ext = if os == "windows" { ".exe" } else { "" };
        vec![format!("zenpie{ext}")]
    }
}

pub fn target_spec(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", "tar.gz")),
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", "zip")),
        ("windows", "aarch64") => Some(("aarch64-pc-windows-msvc", "zip")),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct OtaConfig {
    pub api_base: String,
    pub download_base: String,
    pub current_version: String,
    pub family: AssetFamily,
    pub os: String,
    pub arch: String,
    pub channel: UpdateChannel,
    pub max_archive_bytes: u64,
    pub max_binary_bytes: u64,
    pub allow_http_for_tests: bool,
}

impl OtaConfig {
    pub fn official(family: AssetFamily, current_version: impl Into<String>) -> Self {
        Self {
            api_base: DEFAULT_API_BASE.into(),
            download_base: DEFAULT_DOWNLOAD_BASE.into(),
            current_version: current_version.into(),
            family,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            channel: UpdateChannel::Stable,
            max_archive_bytes: MAX_ARCHIVE_BYTES,
            max_binary_bytes: MAX_BINARY_BYTES,
            allow_http_for_tests: false,
        }
    }

    pub fn with_channel(mut self, channel: UpdateChannel) -> Self {
        self.channel = channel;
        self
    }
}

pub fn is_update_disabled() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    matches!(
        std::env::var("ZENPIE_NO_UPDATE").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes")
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseOffer {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub download_url: String,
    pub checksum_url: String,
    pub notes_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    pub is_zip: bool,
    #[serde(default)]
    pub is_prerelease: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBinary {
    pub name: String,
    pub pending_file: String,
    pub target_path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingManifest {
    pub version: String,
    pub family: AssetFamily,
    pub entries: Vec<PendingBinary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunch_target: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relaunch_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedUpdate {
    pub version: String,
    pub manifest_path: PathBuf,
    pub manifest: PendingManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseOffer),
    Downloading {
        version: String,
    },
    Ready(PreparedUpdate),
    Failed(String),
}

impl UpdateState {
    pub fn is_busy_or_ready(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Ready(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingUpdate {
    Applied(String),
    Armed(String),
    None,
}

pub type HttpClient = reqwest::Client;

pub fn http_client() -> Result<HttpClient, OtaError> {
    http_client_with_extra_roots(&[])
}

pub fn http_client_with_extra_roots(extra_roots_pem: &[PathBuf]) -> Result<HttpClient, OtaError> {
    let net_cfg = crate::proxy::load_default_network_config();
    http_client_with_network_config(extra_roots_pem, &net_cfg)
}

pub fn http_client_with_network_config(
    extra_roots_pem: &[PathBuf],
    network_cfg: &crate::proxy::NetworkConfig,
) -> Result<HttpClient, OtaError> {
    let mut extra_pems = Vec::with_capacity(extra_roots_pem.len());
    for path in extra_roots_pem {
        let bytes = fs::read(path).map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))?;
        extra_pems.push(bytes);
    }
    let pem_slices: Vec<&[u8]> = extra_pems.iter().map(Vec::as_slice).collect();
    let tls = crate::tls::client_config(true, &pem_slices, false)
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(Duration::from_secs(10))
        .user_agent(format!("zenpie-ota/{}", env!("CARGO_PKG_VERSION")));
    let resolved = network_cfg.resolve_for_scope(crate::proxy::ProxyScope::OtaUpdate);
    let (builder, _) = crate::proxy::try_apply_proxy_to_reqwest(builder, &resolved)
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    builder
        .build()
        .map_err(|e| OtaError::Http(brief(&e.to_string())))
}

pub(crate) fn brief(msg: &str) -> String {
    let line = msg.lines().next().unwrap_or(msg).trim();
    if line.chars().count() <= 160 {
        line.to_string()
    } else {
        let mut s: String = line.chars().take(159).collect();
        s.push('…');
        s
    }
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

pub fn validate_download_url(
    download_base: &str,
    tag: &str,
    expected_name: &str,
    url: &str,
    allow_http: bool,
) -> Result<(), OtaError> {
    let bad = |why: &str| OtaError::UntrustedUrl(format!("{url}：{why}"));
    if !(url.starts_with("https://") || (allow_http && url.starts_with("http://"))) {
        return Err(bad("必须使用 HTTPS"));
    }
    if url.contains(['?', '#', '\\', '%']) {
        return Err(bad("包含 ? # \\ % 等禁止字符"));
    }
    let expected = format!(
        "{}/releases/download/{tag}/{expected_name}",
        download_base.trim_end_matches('/')
    );
    if url != expected {
        return Err(bad(&format!("与白名单地址 {expected} 不一致")));
    }
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    if after_scheme
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(bad("包含空路径段或 . / .."));
    }
    Ok(())
}

pub const OTA_CACHE_FRESH_TTL_SECS: u64 = 5 * 60;
const OTA_CACHE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OtaLatestCache {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    channel: UpdateChannel,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    fetched_at: u64,
    #[serde(default)]
    body: String,
    #[serde(default)]
    not_found: bool,
    #[serde(default)]
    is_list: bool,
}

fn release_eligible_version(release: &GithubRelease, cfg: &OtaConfig) -> Option<SemVer> {
    if release.draft {
        return None;
    }
    let ver = SemVer::parse(&release.tag_name)?;
    let is_pre = release.prerelease || ver.is_prerelease();
    if is_pre && !cfg.channel.allows_prereleases() {
        return None;
    }
    Some(ver)
}

fn release_to_offer(
    release: GithubRelease,
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let Some(latest) = release_eligible_version(&release, cfg) else {
        return Ok(None);
    };
    if &latest <= current {
        return Ok(None);
    }

    let Some((triple, ext)) = target_spec(&cfg.os, &cfg.arch) else {
        return Ok(None);
    };
    let expected_name = format!("{}-v{latest}-{triple}.{ext}", cfg.family.prefix());
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == expected_name && !a.name.ends_with(".sha256"))
        .ok_or_else(|| OtaError::MissingAsset {
            tag: release.tag_name.clone(),
            expected: expected_name.clone(),
        })?;

    validate_download_url(
        &cfg.download_base,
        &release.tag_name,
        &expected_name,
        &asset.browser_download_url,
        cfg.allow_http_for_tests,
    )?;

    let checksum_url = format!("{}.sha256", asset.browser_download_url);
    let is_prerelease = release.prerelease || latest.is_prerelease();
    let release_notes = release
        .body
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(Some(ReleaseOffer {
        version: latest.to_string(),
        tag: release.tag_name,
        asset_name: expected_name,
        download_url: asset.browser_download_url.clone(),
        checksum_url,
        notes_url: release.html_url,
        release_notes,
        is_zip: ext == "zip",
        is_prerelease,
    }))
}

fn select_best_from_list(
    releases: Vec<GithubRelease>,
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let mut best: Option<(SemVer, GithubRelease)> = None;
    for r in releases {
        let Some(ver) = release_eligible_version(&r, cfg) else {
            continue;
        };
        if &ver <= current {
            continue;
        }
        if best.as_ref().is_none_or(|(best_ver, _)| &ver > best_ver) {
            best = Some((ver, r));
        }
    }
    match best {
        Some((_, release)) => release_to_offer(release, cfg, current),
        None => Ok(None),
    }
}

fn parse_release_list_offer(
    body: &[u8],
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let releases: Vec<GithubRelease> = crate::json::from_slice(body)
        .map_err(|e| OtaError::Http(brief(&format!("解析 Release 列表 JSON 失败：{e}"))))?;
    select_best_from_list(releases, cfg, current)
}

fn parse_single_release(body: &[u8]) -> Result<GithubRelease, OtaError> {
    crate::json::from_slice(body)
        .map_err(|e| OtaError::Http(brief(&format!("解析 Release JSON 失败：{e}"))))
}

fn parse_cached_offer(
    cache: &OtaLatestCache,
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    if cache.not_found {
        return Ok(None);
    }
    if cache.is_list {
        parse_release_list_offer(cache.body.as_bytes(), cfg, current)
    } else {
        let release = parse_single_release(cache.body.as_bytes())?;
        release_to_offer(release, cfg, current)
    }
}

fn persist_ota_cache(cache_path: &Path, cache: &OtaLatestCache) {
    if let Ok(bytes) = crate::json::to_vec(cache) {
        let _ = crate::atomic_write(cache_path, &bytes);
    }
}

pub async fn check_latest(
    client: &reqwest::Client,
    cfg: &OtaConfig,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = SemVer::parse(&cfg.current_version)
        .ok_or_else(|| OtaError::Http(format!("当前版本号 {} 不合法", cfg.current_version)))?;

    let api_base = cfg.api_base.trim_end_matches('/');
    let use_list = cfg.channel.allows_prereleases();
    let url = if use_list {
        format!("{api_base}/releases?per_page=20")
    } else {
        format!("{api_base}/releases/latest")
    };
    let resp = client
        .get(&url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT)
        .send()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;

    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        let body = resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {status} {body}"))));
    }
    let body = resp
        .bytes()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    if use_list {
        parse_release_list_offer(&body, cfg, &current)
    } else {
        let release = parse_single_release(&body)?;
        release_to_offer(release, cfg, &current)
    }
}

pub async fn check_latest_cached(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    cache_path: &Path,
    force: bool,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = SemVer::parse(&cfg.current_version)
        .ok_or_else(|| OtaError::Http(format!("当前版本号 {} 不合法", cfg.current_version)))?;
    let now = crate::now_unix_secs();
    let use_list = cfg.channel.allows_prereleases();
    let mut cache: OtaLatestCache = crate::load_cache_json(cache_path).unwrap_or_default();
    if cache.schema_version < OTA_CACHE_SCHEMA_VERSION
        || cache.channel != cfg.channel
        || cache.is_list != use_list
    {
        cache = OtaLatestCache::default();
    }

    let has_cached = cache.schema_version >= OTA_CACHE_SCHEMA_VERSION
        && cache.channel == cfg.channel
        && cache.is_list == use_list
        && (cache.not_found || !cache.body.is_empty());
    if !force && has_cached && now.saturating_sub(cache.fetched_at) < OTA_CACHE_FRESH_TTL_SECS {
        return parse_cached_offer(&cache, cfg, &current);
    }

    let api_base = cfg.api_base.trim_end_matches('/');
    let url = if use_list {
        format!("{api_base}/releases?per_page=20")
    } else {
        format!("{api_base}/releases/latest")
    };
    let mut req = client
        .get(&url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT);
    if has_cached
        && !cache.body.is_empty()
        && let Some(etag) = cache.etag.as_deref()
    {
        req = req.header("if-none-match", etag);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(_) if !force && has_cached => return parse_cached_offer(&cache, cfg, &current),
        Err(e) => return Err(OtaError::Http(brief(&e.to_string()))),
    };

    let status = resp.status().as_u16();
    if status == 304 && has_cached && !cache.body.is_empty() {
        cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
        cache.channel = cfg.channel;
        cache.is_list = use_list;
        cache.fetched_at = now;
        persist_ota_cache(cache_path, &cache);
        return parse_cached_offer(&cache, cfg, &current);
    }
    if status == 404 {
        cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
        cache.channel = cfg.channel;
        cache.not_found = true;
        cache.is_list = use_list;
        cache.body.clear();
        cache.etag = None;
        cache.fetched_at = now;
        persist_ota_cache(cache_path, &cache);
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        if !force && has_cached {
            return parse_cached_offer(&cache, cfg, &current);
        }
        let body = resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {status} {body}"))));
    }

    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp
        .bytes()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let offer = if use_list {
        parse_release_list_offer(&body, cfg, &current)?
    } else {
        let release = parse_single_release(&body)?;
        release_to_offer(release, cfg, &current)?
    };
    cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
    cache.channel = cfg.channel;
    cache.etag = etag;
    cache.not_found = false;
    cache.is_list = use_list;
    cache.body = String::from_utf8_lossy(&body).into_owned();
    cache.fetched_at = now;
    persist_ota_cache(cache_path, &cache);
    Ok(offer)
}
