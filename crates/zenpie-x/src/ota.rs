pub mod archive;
pub mod auto;
pub mod driver;
pub mod locks;
mod reconcile;
pub mod replace;
mod stage;
pub mod status;

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use auto::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, IdleAutoUpdateGuard,
    MAX_AUTO_APPLY_FAILURES, UPDATE_PREFS_FILE, UpdatePreferences, auto_apply_backoff,
    should_auto_apply_when_idle,
};
pub use driver::OtaDriver;
pub use locks::{
    ExternalPackageManager, OtaLock, UPDATE_LOCK_FILE, detect_external_package_manager,
};
pub use reconcile::{
    clean_staging_files, cleanup_previous_binaries, cleanup_stale_stages, reconcile_pending_update,
};
pub use stage::{download_and_stage, download_and_stage_with_progress};
pub use status::{
    BlockedVersionEntry, BlockedVersions, InstalledReleaseNotes, OTA_BLOCKED_FILE,
    OTA_PENDING_HEALTH_FILE, OTA_STATUS_FILE, OtaMachine, OtaPhase, OtaStatus, PendingHealth,
    STALE_DOWNLOAD_GRACE_SECS, STARTUP_HEALTH_TIMEOUT_SECS,
};

pub const DEFAULT_API_BASE: &str = "https://api.github.com/repos/ZenAppDev/zenpie";
pub const DEFAULT_DOWNLOAD_BASE: &str = "https://github.com/ZenAppDev/zenpie";
pub const APPLY_ARG: &str = "--zenpie-apply-update";

pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
pub const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_PENDING_ATTEMPTS: u32 = 3;
pub const OTA_CACHE_FRESH_TTL_SECS: u64 = 5 * 60;
const OTA_CACHE_SCHEMA_VERSION: u32 = 3;

#[derive(Debug)]
#[non_exhaustive]
pub enum OtaError {
    Http(String),
    MissingAsset {
        tag: String,
        expected: String,
    },
    UntrustedUrl(String),
    InvalidChecksum(String),
    ChecksumMismatch {
        what: String,
        expected: String,
        actual: String,
    },
    UnsafeArchive(String),
    SizeLimitExceeded {
        what: String,
        limit: u64,
    },
    InvalidManifest(String),
    TargetNotWritable(String),
    ManagedExternally {
        manager: String,
        command: String,
    },
    Replace(String),
    Io(String),
}

impl fmt::Display for OtaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(v) => write!(f, "检查或下载更新失败：{v}"),
            Self::MissingAsset { tag, expected } => write!(f, "发布版本 {tag} 缺少资产 {expected}"),
            Self::UntrustedUrl(v) => write!(f, "更新下载地址不合法：{v}"),
            Self::InvalidChecksum(v) => write!(f, "校验文件不合法：{v}"),
            Self::ChecksumMismatch {
                what,
                expected,
                actual,
            } => write!(f, "{what} SHA-256 不匹配：期望 {expected}，实际 {actual}"),
            Self::UnsafeArchive(v) => write!(f, "更新归档不安全：{v}"),
            Self::SizeLimitExceeded { what, limit } => {
                write!(f, "{what}超过体积上限（{limit} 字节）")
            }
            Self::InvalidManifest(v) => write!(f, "暂存更新清单无效：{v}"),
            Self::TargetNotWritable(v) => f.write_str(v),
            Self::ManagedExternally { manager, command } => {
                write!(f, "当前安装由 {manager} 管理，请运行 `{command}` 更新")
            }
            Self::Replace(v) => write!(f, "更新替换失败：{v}"),
            Self::Io(v) => write!(f, "IO 失败：{v}"),
        }
    }
}

impl std::error::Error for OtaError {}

pub(crate) fn io_path(path: &Path, err: impl fmt::Display) -> OtaError {
    OtaError::Io(format!("{}: {err}", path.display()))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreId {
    Numeric(u64),
    AlphaNum(String),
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
    (!seg.is_empty()
        && seg.bytes().all(|b| b.is_ascii_digit())
        && (seg.len() == 1 || !seg.starts_with('0')))
    .then(|| seg.parse().ok())
    .flatten()
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        if s.is_empty() || s.contains('+') {
            return None;
        }
        let (core, pre_opt) = s.split_once('-').map_or((s, None), |(c, p)| (c, Some(p)));
        let mut parts = core.split('.');
        let (major, minor, patch) = (
            parse_strict_u64(parts.next()?)?,
            parse_strict_u64(parts.next()?)?,
            parse_strict_u64(parts.next()?)?,
        );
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
                prerelease.push(if seg.bytes().all(|b| b.is_ascii_digit()) {
                    PreId::Numeric(parse_strict_u64(seg)?)
                } else {
                    PreId::AlphaNum(seg.to_string())
                });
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
            for (i, id) in self.prerelease.iter().enumerate() {
                if i > 0 {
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
        "zenpie"
    }

    pub fn expected_binaries(self, os: &str) -> Vec<String> {
        vec![format!(
            "zenpie{}",
            if os == "windows" { ".exe" } else { "" }
        )]
    }
}

pub const MACOS_TRAY_HELPER_APP: &str = "ZenPieTray.app";
pub const MACOS_TRAY_HELPER_BIN: &str = "zenpie";

/// If `exe` is the executable inside an embedded macOS tray helper bundle
/// (`<App>.app/Contents/Helpers/ZenPieTray.app/Contents/MacOS/zenpie`), resolves it
/// back to the outer host app executable (`<App>.app/Contents/MacOS/zenpie`).
pub fn resolve_main_app_exe(exe: &Path) -> PathBuf {
    let resolved = (|| -> Option<PathBuf> {
        let macos_dir = exe.parent()?;
        if macos_dir.file_name()?.to_str()? != "MacOS" {
            return None;
        }
        let helper_contents = macos_dir.parent()?;
        if helper_contents.file_name()?.to_str()? != "Contents" {
            return None;
        }
        let helper_app = helper_contents.parent()?;
        if helper_app.file_name()?.to_str()? != MACOS_TRAY_HELPER_APP {
            return None;
        }
        let helpers_dir = helper_app.parent()?;
        if helpers_dir.file_name()?.to_str()? != "Helpers" {
            return None;
        }
        let outer_contents = helpers_dir.parent()?;
        if outer_contents.file_name()?.to_str()? != "Contents" {
            return None;
        }
        let outer_app = outer_contents.parent()?;
        if outer_app.extension()?.to_str()? != "app" {
            return None;
        }
        let candidate = outer_contents.join("MacOS").join(MACOS_TRAY_HELPER_BIN);
        if candidate.is_file() || outer_contents.join("Info.plist").is_file() {
            Some(candidate)
        } else {
            None
        }
    })();
    resolved.unwrap_or_else(|| exe.to_path_buf())
}

/// If `exe` belongs to a macOS `.app` bundle that ships an embedded
/// `Contents/Helpers/ZenPieTray.app/Contents/MacOS/zenpie`, returns the helper binary;
/// otherwise falls back to `exe` itself (e.g. dev builds, legacy bundles, non-macOS).
pub fn resolve_tray_helper_exe(exe: &Path) -> PathBuf {
    let main_exe = resolve_main_app_exe(exe);
    if let Some(bundle) = macos_app_bundle_root(&main_exe) {
        let helper = bundle
            .join("Contents")
            .join("Helpers")
            .join(MACOS_TRAY_HELPER_APP)
            .join("Contents")
            .join("MacOS")
            .join(MACOS_TRAY_HELPER_BIN);
        if helper.is_file() {
            return helper;
        }
    }
    exe.to_path_buf()
}

pub fn macos_app_bundle_root(exe: &Path) -> Option<PathBuf> {
    let main_exe = resolve_main_app_exe(exe);
    let macos_dir = main_exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension()?.to_str()? != "app" {
        return None;
    }
    if !contents_dir.join("Info.plist").is_file() {
        return None;
    }
    Some(app_dir.to_path_buf())
}

pub fn target_spec(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", "tar.gz")),
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", "zip")),
        ("windows", "aarch64") => Some(("aarch64-pc-windows-msvc", "zip")),
        ("linux", "x86_64") => Some(("x86_64-unknown-linux-musl", "tar.gz")),
        ("linux", "aarch64") => Some(("aarch64-unknown-linux-musl", "tar.gz")),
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
    pub prefer_macos_dmg: bool,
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
            prefer_macos_dmg: false,
        }
    }

    pub fn with_channel(mut self, channel: UpdateChannel) -> Self {
        self.channel = channel;
        self
    }

    pub fn with_prefer_macos_dmg_for_exe(mut self, current_exe: &Path) -> Self {
        if cfg!(target_os = "macos")
            && self.os == "macos"
            && self.arch == "aarch64"
            && macos_app_bundle_root(current_exe).is_some()
        {
            self.prefer_macos_dmg = true;
        }
        self
    }
}

pub fn is_update_disabled() -> bool {
    cfg!(debug_assertions)
        || matches!(
            std::env::var("ZENPIE_NO_UPDATE").ok().as_deref(),
            Some("1" | "true" | "TRUE" | "yes")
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
pub struct PendingAppBundle {
    pub pending_dir: String,
    pub target_bundle: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingManifest {
    pub version: String,
    pub family: AssetFamily,
    pub entries: Vec<PendingBinary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_bundle: Option<PendingAppBundle>,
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
    http_client_with_network_config(
        extra_roots_pem,
        &crate::proxy::load_default_network_config(),
    )
}

pub fn http_client_with_network_config(
    extra_roots_pem: &[PathBuf],
    network_cfg: &crate::proxy::NetworkConfig,
) -> Result<HttpClient, OtaError> {
    let extra_pems = extra_roots_pem
        .iter()
        .map(|p| fs::read(p).map_err(|e| io_path(p, e)))
        .collect::<Result<Vec<_>, _>>()?;
    let slices: Vec<&[u8]> = extra_pems.iter().map(Vec::as_slice).collect();
    let tls = crate::tls::client_config_with_options(true, true, &slices, false)
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(2)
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
    if url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(bad("包含空路径段或 . / .."));
    }
    Ok(())
}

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
}

fn expected_asset_name(cfg: &OtaConfig, ver: &SemVer) -> Option<String> {
    if cfg.prefer_macos_dmg && cfg.os == "macos" && cfg.arch == "aarch64" {
        return Some(format!(
            "{}-v{ver}-aarch64-apple-darwin.dmg",
            cfg.family.prefix()
        ));
    }
    let (triple, ext) = target_spec(&cfg.os, &cfg.arch)?;
    Some(format!("{}-v{ver}-{triple}.{ext}", cfg.family.prefix()))
}

fn parse_release_list_offer(
    body: &[u8],
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let releases: Vec<GithubRelease> = crate::json::from_slice(body)
        .map_err(|e| OtaError::Http(brief(&format!("解析 Release 列表 JSON 失败：{e}"))))?;
    let Some((latest, expected_name, release)) = releases
        .into_iter()
        .filter_map(|r| {
            let ver = (!r.draft).then(|| SemVer::parse(&r.tag_name)).flatten()?;
            let is_pre = r.prerelease || ver.is_prerelease();
            if ver <= *current || (is_pre && !cfg.channel.allows_prereleases()) {
                return None;
            }
            let name = expected_asset_name(cfg, &ver)?;
            r.assets
                .iter()
                .any(|a| a.name == name)
                .then_some((ver, name, r))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
    else {
        return Ok(None);
    };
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
    Ok(Some(ReleaseOffer {
        version: latest.to_string(),
        tag: release.tag_name,
        is_zip: expected_name.ends_with(".zip"),
        is_prerelease: release.prerelease || latest.is_prerelease(),
        asset_name: expected_name,
        checksum_url: format!("{}.sha256", asset.browser_download_url),
        download_url: asset.browser_download_url.clone(),
        notes_url: release.html_url,
        release_notes: release
            .body
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    }))
}

fn parse_cached_offer(
    cache: &OtaLatestCache,
    cfg: &OtaConfig,
    current: &SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    if cache.not_found {
        Ok(None)
    } else {
        parse_release_list_offer(cache.body.as_bytes(), cfg, current)
    }
}

fn persist_ota_cache(cache_path: &Path, cache: &OtaLatestCache) {
    if let Ok(bytes) = crate::json::to_vec(cache) {
        let _ = crate::atomic_write(cache_path, &bytes);
    }
}

fn parse_current_semver(cfg: &OtaConfig) -> Result<SemVer, OtaError> {
    SemVer::parse(&cfg.current_version)
        .ok_or_else(|| OtaError::Http(format!("当前版本号 {} 不合法", cfg.current_version)))
}

fn releases_request(client: &reqwest::Client, cfg: &OtaConfig) -> reqwest::RequestBuilder {
    let url = format!(
        "{}/releases?per_page=20",
        cfg.api_base.trim_end_matches('/')
    );
    client
        .get(&url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT)
}

const MAX_RELEASES_API_BYTES: usize = 4 * 1024 * 1024;
const MAX_HTTP_ERROR_BYTES: usize = 16 * 1024;

async fn read_http_error(resp: reqwest::Response, status: u16) -> OtaError {
    let bytes = crate::http::read_bounded_prefix(resp, MAX_HTTP_ERROR_BYTES).await;
    let body = String::from_utf8_lossy(&bytes);
    OtaError::Http(brief(&format!("HTTP {status} {body}")))
}

pub async fn check_latest(
    client: &reqwest::Client,
    cfg: &OtaConfig,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = parse_current_semver(cfg)?;
    let resp = releases_request(client, cfg)
        .send()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(read_http_error(resp, status).await);
    }
    let body = crate::http::read_bounded_bytes(resp, MAX_RELEASES_API_BYTES)
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    parse_release_list_offer(&body, cfg, &current)
}

pub async fn check_latest_cached(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    cache_path: &Path,
    force: bool,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = parse_current_semver(cfg)?;
    let now = crate::now_unix_secs();
    let mut cache: OtaLatestCache = crate::load_cache_json(cache_path).unwrap_or_default();
    if cache.schema_version < OTA_CACHE_SCHEMA_VERSION || cache.channel != cfg.channel {
        cache = OtaLatestCache::default();
    }
    let has_cached = cache.schema_version >= OTA_CACHE_SCHEMA_VERSION
        && cache.channel == cfg.channel
        && (cache.not_found || !cache.body.is_empty());
    if !force && has_cached && now.saturating_sub(cache.fetched_at) < OTA_CACHE_FRESH_TTL_SECS {
        return parse_cached_offer(&cache, cfg, &current);
    }
    let mut req = releases_request(client, cfg);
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
    cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
    cache.channel = cfg.channel;
    cache.fetched_at = now;
    if status == 304 && has_cached && !cache.body.is_empty() {
        persist_ota_cache(cache_path, &cache);
        return parse_cached_offer(&cache, cfg, &current);
    }
    if status == 404 {
        cache.not_found = true;
        cache.body.clear();
        cache.etag = None;
        persist_ota_cache(cache_path, &cache);
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return if !force && has_cached {
            parse_cached_offer(&cache, cfg, &current)
        } else {
            Err(read_http_error(resp, status).await)
        };
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = crate::http::read_bounded_bytes(resp, MAX_RELEASES_API_BYTES)
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let offer = parse_release_list_offer(&body, cfg, &current)?;
    cache.etag = etag;
    cache.not_found = false;
    cache.body = String::from_utf8_lossy(&body).into_owned();
    persist_ota_cache(cache_path, &cache);
    Ok(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_app_bundle_root_detects_bundle_with_info_plist() {
        let dir = std::env::temp_dir().join(format!("zenpie-ota-test-{}", crate::unique_stamp()));
        let app = dir.join("ZenPie.app");
        let macos = app.join("Contents").join("MacOS");
        fs::create_dir_all(&macos).expect("create bundle dirs");
        let exe = macos.join("zenpie");
        fs::write(&exe, b"").expect("create dummy exe");

        assert_eq!(macos_app_bundle_root(&exe), None);

        fs::write(
            app.join("Contents").join("Info.plist"),
            b"<plist><dict><key>CFBundleIdentifier</key><string>com.zenappdev.zenpie</string></dict></plist>",
        )
        .expect("write plist");
        assert_eq!(macos_app_bundle_root(&exe), Some(app.clone()));
        assert_eq!(macos_app_bundle_root(&dir.join("zenpie")), None);
        assert_eq!(resolve_tray_helper_exe(&exe), exe);

        let helper_macos = app
            .join("Contents")
            .join("Helpers")
            .join(MACOS_TRAY_HELPER_APP)
            .join("Contents")
            .join("MacOS");
        fs::create_dir_all(&helper_macos).expect("create helper dirs");
        let helper_exe = helper_macos.join(MACOS_TRAY_HELPER_BIN);
        fs::write(&helper_exe, b"").expect("create dummy helper exe");

        assert_eq!(resolve_main_app_exe(&helper_exe), exe);
        assert_eq!(resolve_tray_helper_exe(&exe), helper_exe);
        assert_eq!(macos_app_bundle_root(&helper_exe), Some(app.clone()));

        let desktop_auto = crate::autostart::AutostartConfig::desktop(exe.clone());
        assert_eq!(desktop_auto.program, helper_exe);
        assert_eq!(
            desktop_auto.associated_bundle_ids,
            vec!["com.zenappdev.zenpie".to_string()]
        );
        let daemon_auto = crate::autostart::AutostartConfig::daemon(helper_exe.clone());
        assert_eq!(daemon_auto.program, exe);
        assert_eq!(
            daemon_auto.associated_bundle_ids,
            vec!["com.zenappdev.zenpie".to_string()]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expected_asset_name_prefers_dmg_for_macos_app_bundle() {
        let ver = SemVer::parse("0.2.5-rc.4").expect("valid semver");
        let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.2.5-rc.3");
        cfg.os = "macos".into();
        cfg.arch = "aarch64".into();
        cfg.prefer_macos_dmg = false;
        assert_eq!(
            expected_asset_name(&cfg, &ver).as_deref(),
            Some("zenpie-v0.2.5-rc.4-aarch64-apple-darwin.tar.gz")
        );

        cfg.prefer_macos_dmg = true;
        assert_eq!(
            expected_asset_name(&cfg, &ver).as_deref(),
            Some("zenpie-v0.2.5-rc.4-aarch64-apple-darwin.dmg")
        );
    }

    #[test]
    fn with_prefer_macos_dmg_for_exe_matches_macos_aarch64_bundle_only() {
        let dir = std::env::temp_dir().join(format!("zenpie-ota-cfg-{}", crate::unique_stamp()));
        let app = dir.join("ZenPie.app");
        let macos = app.join("Contents").join("MacOS");
        fs::create_dir_all(&macos).expect("create bundle dirs");
        let exe = macos.join("zenpie");
        fs::write(&exe, b"").expect("create dummy exe");
        fs::write(app.join("Contents").join("Info.plist"), b"<plist/>").expect("write plist");

        let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.2.5");
        cfg.os = "macos".into();
        cfg.arch = "aarch64".into();
        let bundled = cfg.clone().with_prefer_macos_dmg_for_exe(&exe);
        assert_eq!(
            bundled.prefer_macos_dmg,
            cfg!(target_os = "macos"),
            "bundle exe should enable DMG preference on macOS"
        );

        let standalone = cfg
            .clone()
            .with_prefer_macos_dmg_for_exe(&dir.join("zenpie"));
        assert!(!standalone.prefer_macos_dmg);

        let mut linux_cfg = cfg;
        linux_cfg.os = "linux".into();
        assert!(
            !linux_cfg
                .with_prefer_macos_dmg_for_exe(&exe)
                .prefer_macos_dmg
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_sibling_prefixes_dot_to_filename() {
        let p = Path::new("/Applications/ZenPie.app");
        assert_eq!(
            replace::hidden_sibling(p, ".zenpie-incoming"),
            PathBuf::from("/Applications/.ZenPie.app.zenpie-incoming")
        );
    }

    #[test]
    fn writable_target_dir_uses_bundle_parent_for_macos_app_bundle() {
        let dir = std::env::temp_dir().join(format!("zenpie-ota-probe-{}", crate::unique_stamp()));
        let app = dir.join("ZenPie.app");
        let macos = app.join("Contents").join("MacOS");
        let helper_macos = app
            .join("Contents")
            .join("Helpers")
            .join(MACOS_TRAY_HELPER_APP)
            .join("Contents")
            .join("MacOS");
        fs::create_dir_all(&macos).expect("create bundle dirs");
        fs::create_dir_all(&helper_macos).expect("create helper dirs");
        let exe = macos.join("zenpie");
        let helper_exe = helper_macos.join(MACOS_TRAY_HELPER_BIN);
        fs::write(&exe, b"").expect("create dummy exe");
        fs::write(&helper_exe, b"").expect("create dummy helper exe");
        fs::write(app.join("Contents").join("Info.plist"), b"<plist/>").expect("write plist");

        assert_eq!(
            replace::writable_target_dir_for_exe(&exe, true).expect("bundle parent"),
            dir
        );
        assert_eq!(
            replace::writable_target_dir_for_exe(&helper_exe, true).expect("helper bundle parent"),
            dir
        );
        assert_eq!(
            replace::writable_target_dir_for_exe(&exe, false).expect("binary parent"),
            macos
        );

        let bundle_manifest = PendingManifest {
            version: "0.2.6".into(),
            family: AssetFamily::Zenpie,
            entries: vec![PendingBinary {
                name: "zenpie".into(),
                pending_file: "ZenPie.app.pending/Contents/MacOS/zenpie".into(),
                target_path: exe.clone(),
                sha256: "0".repeat(64),
            }],
            app_bundle: Some(PendingAppBundle {
                pending_dir: "ZenPie.app.pending".into(),
                target_bundle: app.clone(),
            }),
            relaunch_target: Some(exe.clone()),
            relaunch_args: vec![],
            release_notes: None,
            notes_url: None,
        };
        assert_eq!(
            replace::writable_target_dir_for_manifest(&bundle_manifest),
            Some(dir.clone())
        );

        let raw_manifest = PendingManifest {
            app_bundle: None,
            ..bundle_manifest.clone()
        };
        assert_eq!(
            replace::writable_target_dir_for_manifest(&raw_manifest),
            Some(macos.clone())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&macos, fs::Permissions::from_mode(0o555))
                .expect("lock Contents/MacOS read-only");
            let bundle_res = replace::ensure_manifest_target_writable(&bundle_manifest);
            let raw_res = replace::ensure_manifest_target_writable(&raw_manifest);
            fs::set_permissions(&macos, fs::Permissions::from_mode(0o755))
                .expect("restore Contents/MacOS permissions");
            bundle_res.expect("bundle manifest should probe parent dir without touching MacOS");
            assert!(
                raw_res.is_err(),
                "raw binary manifest should still fail when Contents/MacOS is read-only"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn spawn_apply_helper_rejects_immediately_exiting_helper() {
        let dir = std::env::temp_dir().join(format!("zenpie-ota-helper-{}", crate::unique_stamp()));
        let data_dir = dir.join("data");
        let update_dir = data_dir.join("update");
        let target_dir = dir.join("bin");
        fs::create_dir_all(&update_dir).expect("create update dir");
        fs::create_dir_all(&target_dir).expect("create target dir");

        let manifest = PendingManifest {
            version: "0.2.5-rc.4".into(),
            family: AssetFamily::Zenpie,
            entries: vec![PendingBinary {
                name: "zenpie".into(),
                pending_file: "zenpie.pending".into(),
                target_path: target_dir.join("zenpie"),
                sha256: "0".repeat(64),
            }],
            app_bundle: None,
            relaunch_target: Some(target_dir.join("zenpie")),
            relaunch_args: vec![],
            release_notes: None,
            notes_url: None,
        };
        let manifest_path = update_dir.join("manifest.json");
        fs::write(
            &manifest_path,
            crate::json::to_vec(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        // `/usr/bin/false` exits immediately with non-zero status, simulating AMFI/exec failure.
        let err = replace::spawn_apply_helper(
            &data_dir,
            None,
            &manifest_path,
            Path::new("/usr/bin/false"),
            &[],
            false,
            false,
        )
        .expect_err("immediately exiting helper must fail");
        assert!(
            err.to_string().contains("异常退出"),
            "unexpected err: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn f4_check_latest_rejects_oversized_releases_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req).await;
                let total = 5 * 1024 * 1024usize;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {total}\r\n\r\n"
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(b"[").await;
                let spaces = vec![b' '; 64 * 1024];
                let mut left = total - 2;
                while left > 0 {
                    let n = left.min(spaces.len());
                    if sock.write_all(&spaces[..n]).await.is_err() {
                        return;
                    }
                    left -= n;
                }
                let _ = sock.write_all(b"]").await;
            }
        });

        let tls = crate::tls::client_config_with_options(false, false, &[], false).expect("tls");
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .build()
            .expect("client");
        let mut cfg = OtaConfig::official(AssetFamily::Zenpie, "0.2.8");
        cfg.api_base = format!("http://{addr}");
        cfg.allow_http_for_tests = true;
        let res = check_latest(&client, &cfg).await;
        server.abort();
        assert!(
            res.is_err(),
            "5 MiB releases JSON must be rejected by bounded reader, got {res:?}"
        );
    }
}
