//! 单二进制纯 Rust OTA 自更新核心（04-cicd-ota.md §5）。
//!
//! 统一单二进制 `zenpie`（macOS / Windows 含 GUI + CLI/网关；Linux 统一通过多架构 Docker 镜像交付）共用本模块：
//! - 纯 Rust `reqwest` + `rustls-graviola` + `webpki-roots`（零 C 编译）；
//! - 严格版本门禁优先于资产查找 + 下载 URL 绝对白名单；
//! - 逐块空闲超时（30s）+ 有界通道背压写盘 + 四重流式 SHA-256 校验链；
//! - `<data-dir>/update/` 持久化暂存（`manifest.json` 最后原子写入）；
//! - `reconcile_pending_update` 启动对账与 `MAX_PENDING_ATTEMPTS = 3` 熔断防死循环；
//! - Unix 单引号脱离脚本新 inode 替换 / Windows 自拷贝脱离 helper + 持久化排他锁。

pub mod archive;
mod reconcile;
pub mod replace;
#[cfg(test)]
mod tests;

use std::fmt;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::mpsc;

use archive::{extract_verified_binaries, hex_lower, parse_checksum_sidecar, sha256_file};
pub use reconcile::{cleanup_previous_binaries, cleanup_stale_stages, reconcile_pending_update};
use replace::rename_with_retry;

/// 进程内下载暂存目录单调序号，避免同进程并发测试/下载同名碰撞。
static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 默认 GitHub Releases API 基础地址。
pub const DEFAULT_API_BASE: &str = "https://api.github.com/repos/ZenAppDev/zenpie";
/// 默认 GitHub Release 下载基础地址。
pub const DEFAULT_DOWNLOAD_BASE: &str = "https://github.com/ZenAppDev/zenpie";
/// 辅助替换模式命令行标记。
pub const APPLY_ARG: &str = "--zenpie-apply-update";

/// 单归档体积硬上限（256 MiB，§5.3）。
pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// `.sha256` sidecar 体积硬上限（64 KiB，§5.3）。
pub const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
/// 单个解压二进制体积硬上限（256 MiB，§5.3）。
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
/// 请求与下载逐块空闲超时（30s，§5.2 / §5.3）。
pub const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// 启动对账连续重装弹熔断上限（3 次，§5.4）。
pub const MAX_PENDING_ATTEMPTS: u32 = 3;
/// 背压通道容量（32 块，§5.3）。
const DOWNLOAD_CHANNEL_CAP: usize = 32;

/// OTA 错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum OtaError {
    /// 网络或 HTTP 状态错误（首行截断至 160 字符）。
    #[error("检查或下载更新失败：{0}")]
    Http(String),
    /// 发布包缺失当前受支持平台的归档。
    #[error("发布版本 {tag} 缺少资产 {expected}")]
    MissingAsset {
        /// 标签。
        tag: String,
        /// 期望资产名。
        expected: String,
    },
    /// 下载地址不在绝对白名单内。
    #[error("更新下载地址不合法：{0}")]
    UntrustedUrl(String),
    /// 校验文件格式不合法。
    #[error("校验文件不合法：{0}")]
    InvalidChecksum(String),
    /// SHA-256 校验失败。
    #[error("{what} SHA-256 不匹配：期望 {expected}，实际 {actual}")]
    ChecksumMismatch {
        /// 校验对象。
        what: String,
        /// 期望摘要。
        expected: String,
        /// 实际摘要。
        actual: String,
    },
    /// 归档或解压内容不安全（路径穿越、符号链接、缺失目标二进制等）。
    #[error("更新归档不安全：{0}")]
    UnsafeArchive(String),
    /// 超过体积硬上限。
    #[error("{what}超过体积上限（{limit} 字节）")]
    SizeLimitExceeded {
        /// 对象。
        what: String,
        /// 上限。
        limit: u64,
    },
    /// 暂存清单损坏。
    #[error("暂存更新清单无效：{0}")]
    InvalidManifest(String),
    /// 安装目录不可写（如只读 `.dmg` 或系统目录）。
    #[error("{0}")]
    TargetNotWritable(String),
    /// 替换执行失败。
    #[error("更新替换失败：{0}")]
    Replace(String),
    /// IO 失败。
    #[error("IO 失败：{0}")]
    Io(String),
}

/// 严格三段式语义版本（`MAJOR.MINOR.PATCH`，兼容 `v` 前缀，04-cicd-ota.md §3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    /// 主版本。
    pub major: u64,
    /// 次版本。
    pub minor: u64,
    /// 补丁版本。
    pub patch: u64,
}

impl SemVer {
    /// 解析 `X.Y.Z` 或 `vX.Y.Z`。含预发布后缀、多余段或前导零外非法字符均返回 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let mut parts = s.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 发布产物家族（04-cicd-ota.md §4：全平台统一单一 `zenpie` 家族）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AssetFamily {
    /// 统一单二进制 `zenpie`（macOS / Windows 含 GUI + CLI/网关）。
    Zenpie,
}

impl AssetFamily {
    /// 归档名前缀。
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Zenpie => "zenpie",
        }
    }

    /// 精确文件名白名单（§5.3：绝不提取归档内其他任意可执行文件）。
    pub fn expected_binaries(self, os: &str) -> Vec<String> {
        let ext = if os == "windows" { ".exe" } else { "" };
        vec![format!("zenpie{ext}")]
    }
}

/// 受支持的官方单二进制发布目标（macOS Apple Silicon 与 Windows x64/ARM64；
/// Linux 仅通过多架构 Docker 镜像发布，单二进制 OTA 返回 `None` 静默跳过）。
pub fn target_spec(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", "tar.gz")),
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", "zip")),
        ("windows", "aarch64") => Some(("aarch64-pc-windows-msvc", "zip")),
        _ => None,
    }
}

/// OTA 客户端配置。
#[derive(Debug, Clone)]
pub struct OtaConfig {
    /// Releases API 基础地址（默认 GitHub 官方仓）。
    pub api_base: String,
    /// Release 下载基础地址（URL 绝对白名单前缀）。
    pub download_base: String,
    /// 当前运行版本（如 `0.1.0`）。
    pub current_version: String,
    /// 产物家族。
    pub family: AssetFamily,
    /// 操作系统标识（默认 `std::env::consts::OS`）。
    pub os: String,
    /// CPU 架构标识（默认 `std::env::consts::ARCH`）。
    pub arch: String,
    /// 是否包含 GitHub 标记为 `prerelease` 的版本（`0.x` 阶段默认开启，`1.0+` 默认关闭）。
    pub include_prereleases: bool,
    /// 单归档体积硬上限（默认 256 MiB，测试可调小验炸弹拦截）。
    pub max_archive_bytes: u64,
    /// 单解压二进制体积硬上限（默认 256 MiB，测试可调小验炸弹拦截）。
    pub max_binary_bytes: u64,
    /// 仅本地测试用：允许 http 回环地址。
    pub allow_http_for_tests: bool,
}

impl OtaConfig {
    /// 官方默认配置。
    pub fn official(family: AssetFamily, current_version: impl Into<String>) -> Self {
        let current_version = current_version.into();
        let include_prereleases = SemVer::parse(&current_version).is_some_and(|v| v.major == 0);
        Self {
            api_base: DEFAULT_API_BASE.into(),
            download_base: DEFAULT_DOWNLOAD_BASE.into(),
            current_version,
            family,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            include_prereleases,
            max_archive_bytes: MAX_ARCHIVE_BYTES,
            max_binary_bytes: MAX_BINARY_BYTES,
            allow_http_for_tests: false,
        }
    }
}

/// 自动豁免开关（04-cicd-ota.md §5.5.5）：
/// `debug_assertions` 或 `ZENPIE_NO_UPDATE=1` 一律跳过自更新。
pub fn is_update_disabled() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    matches!(
        std::env::var("ZENPIE_NO_UPDATE").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes")
    )
}

/// 发现到的可用更新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseOffer {
    /// 目标版本（不含 `v`）。
    pub version: String,
    /// GitHub Release Tag（`vX.Y.Z`）。
    pub tag: String,
    /// 归档资产名。
    pub asset_name: String,
    /// 已通过绝对白名单校验的下载地址。
    pub download_url: String,
    /// 固定拼接的 `.sha256` sidecar 地址。
    pub checksum_url: String,
    /// Release 页面地址（供用户查阅变更摘要）。
    pub notes_url: Option<String>,
    /// 是否 `.zip` 归档（Windows 为 true，Unix 为 false）。
    pub is_zip: bool,
}

/// 暂存清单中的单个目标二进制条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBinary {
    /// 二进制逻辑名（如 `zenpie` / `zenpie.exe`）。
    pub name: String,
    /// `<data-dir>/update/` 内的 `.pending` 文件名。
    pub pending_file: String,
    /// 最终替换的目标绝对路径。
    pub target_path: PathBuf,
    /// 第 2 / 3 / 4 重校验共用的 64 位小写十六进制 SHA-256。
    pub sha256: String,
}

/// `<data-dir>/update/manifest.json`（最后原子写入作为提交标记，§5.4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingManifest {
    /// 目标版本。
    pub version: String,
    /// 产物家族。
    pub family: AssetFamily,
    /// 待替换的目标二进制列表（单二进制 `zenpie` 为 1 项）。
    pub entries: Vec<PendingBinary>,
    /// `relaunch = true` 时重新拉起的主程序路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunch_target: Option<PathBuf>,
    /// `relaunch = true` 时传给主程序的命令行参数（如桌面端 `["--gui"]` 或服务端 `["serve", ...]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relaunch_args: Vec<String>,
}

/// 下载并持久化暂存完成的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedUpdate {
    /// 版本。
    pub version: String,
    /// `<data-dir>/update/manifest.json` 路径。
    pub manifest_path: PathBuf,
    /// 清单内容。
    pub manifest: PendingManifest,
}

/// 端到端 OTA 状态机（§5.1）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    /// 初始空闲。
    #[default]
    Idle,
    /// 正在查询最新版本。
    Checking,
    /// 已是最新版本。
    UpToDate,
    /// 发现新版本，待下载。
    Available(ReleaseOffer),
    /// 正在流式下载与四重校验。
    Downloading {
        /// 目标版本。
        version: String,
    },
    /// 已暂存就绪并完成背景装弹，等待重启或退出。
    Ready(PreparedUpdate),
    /// 检查或下载失败（简明首行错误）。
    Failed(String),
}

impl UpdateState {
    /// 手动检查防重入（§5.6）：处于 `Downloading` 或 `Ready` 时不开启并发下载。
    pub fn is_busy_or_ready(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Ready(_)
        )
    }
}

/// 启动崩溃对账结果（§5.4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingUpdate {
    /// 目标版本已生效，已清理暂存，供 UI 弹出一次性「已更新到 vX.Y.Z」。
    Applied(String),
    /// 暂存完好且未达熔断上限，已先递增 `attempts` 并重新装弹（`relaunch = true`），宿主应立即退出。
    Armed(String),
    /// 无有效暂存、或已过时/损坏/达 3 次熔断上限（已清理，宿主正常启动）。
    None,
}

/// 纯 Rust HTTP 客户端类型别名（供桌面端与守护进程复用，无需各自声明 reqwest 依赖）。
pub type HttpClient = reqwest::Client;

/// 构建纯 Rust `rustls-graviola` HTTPS 客户端（零 C 编译，§1 / §5.2），遵循 `~/.zenpie/config/network.toml`。
pub fn http_client() -> Result<HttpClient, OtaError> {
    http_client_with_extra_roots(&[])
}

/// 构建纯 Rust `rustls-graviola` HTTPS 客户端，并追加自定义/企业 CA PEM 根证书与默认实例网络代理配置。
pub fn http_client_with_extra_roots(extra_roots_pem: &[PathBuf]) -> Result<HttpClient, OtaError> {
    let net_cfg = crate::proxy::load_default_network_config();
    http_client_with_network_config(extra_roots_pem, &net_cfg)
}

/// 构建纯 Rust `rustls-graviola` HTTPS 客户端，并显式应用指定 [`crate::proxy::NetworkConfig`] 与企业 CA PEM 根证书。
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
    let resolved = crate::proxy::resolve_proxy(network_cfg, None);
    let (builder, _) = crate::proxy::try_apply_proxy_to_reqwest(builder, &resolved)
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    builder
        .build()
        .map_err(|e| OtaError::Http(brief(&e.to_string())))
}

/// 截断错误到首行最多 160 字符（§5.2 防止撑爆界面提示）。
fn brief(msg: &str) -> String {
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
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// 下载地址绝对白名单校验（§5.2 第 4 条）。
///
/// 强制 `url == "<download_base>/releases/download/<tag>/<expected_name>"`，
/// 并拒绝 `?`、`#`、`\`、`%`、空路径段、`.`、`..`。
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

/// OTA Release 检查默认 Fresh TTL：6 小时（11-persistence-and-caching.md §4.2）。
pub const OTA_CACHE_FRESH_TTL_SECS: u64 = 6 * 3600;
/// OTA 缓存结构版本（`1`：支持 `/releases?per_page=20` 预发布列表回退）。
const OTA_CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OtaLatestCache {
    #[serde(default)]
    schema_version: u32,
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
    if release.draft || (release.prerelease && !cfg.include_prereleases) {
        return None;
    }
    SemVer::parse(&release.tag_name)
}

fn release_to_offer(
    release: GithubRelease,
    cfg: &OtaConfig,
    current: SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let Some(latest) = release_eligible_version(&release, cfg) else {
        return Ok(None);
    };
    if latest <= current {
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
    Ok(Some(ReleaseOffer {
        version: latest.to_string(),
        tag: release.tag_name,
        asset_name: expected_name,
        download_url: asset.browser_download_url.clone(),
        checksum_url,
        notes_url: release.html_url,
        is_zip: ext == "zip",
    }))
}

fn select_best_from_list(
    releases: Vec<GithubRelease>,
    cfg: &OtaConfig,
    current: SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let best = releases
        .into_iter()
        .filter_map(|r| {
            let ver = release_eligible_version(&r, cfg)?;
            (ver > current).then_some((ver, r))
        })
        .max_by_key(|(ver, _)| *ver)
        .map(|(_, r)| r);
    match best {
        Some(release) => release_to_offer(release, cfg, current),
        None => Ok(None),
    }
}

fn parse_release_list_offer(
    body: &[u8],
    cfg: &OtaConfig,
    current: SemVer,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let releases: Vec<GithubRelease> = serde_json::from_slice(body)
        .map_err(|e| OtaError::Http(brief(&format!("解析 Release 列表 JSON 失败：{e}"))))?;
    select_best_from_list(releases, cfg, current)
}

fn parse_single_release(body: &[u8]) -> Result<GithubRelease, OtaError> {
    serde_json::from_slice(body)
        .map_err(|e| OtaError::Http(brief(&format!("解析 Release JSON 失败：{e}"))))
}

fn parse_cached_offer(
    cache: &OtaLatestCache,
    cfg: &OtaConfig,
    current: SemVer,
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
    if let Ok(bytes) = serde_json::to_vec(cache) {
        let _ = crate::atomic_write(cache_path, &bytes);
    }
}

/// 检查最新版本（只读 HTTPS，零遥测，§5.2）。
pub async fn check_latest(
    client: &reqwest::Client,
    cfg: &OtaConfig,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = SemVer::parse(&cfg.current_version)
        .ok_or_else(|| OtaError::Http(format!("当前版本号 {} 不合法", cfg.current_version)))?;

    let api_base = cfg.api_base.trim_end_matches('/');
    let latest_url = format!("{api_base}/releases/latest");
    let resp = client
        .get(&latest_url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT)
        .send()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;

    let status = resp.status().as_u16();
    let should_fallback = if status == 404 {
        true
    } else if !(200..300).contains(&status) {
        let body = resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {status} {body}"))));
    } else {
        let body = resp
            .bytes()
            .await
            .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
        let release = parse_single_release(&body)?;
        let newer = release_eligible_version(&release, cfg).is_some_and(|v| v > current);
        if newer {
            return release_to_offer(release, cfg, current);
        }
        cfg.include_prereleases
    };

    if !should_fallback {
        return Ok(None);
    }

    let list_url = format!("{api_base}/releases?per_page=20");
    let list_resp = client
        .get(&list_url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT)
        .send()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let list_status = list_resp.status().as_u16();
    if list_status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&list_status) {
        let body = list_resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {list_status} {body}"))));
    }
    let body = list_resp
        .bytes()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    parse_release_list_offer(&body, cfg, current)
}

/// 带本地持久化缓存（Fresh TTL 6 小时 + `ETag` / `If-None-Match` + 离线回落）的版本检查（11-persistence-and-caching.md §4.2）。
pub async fn check_latest_cached(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    cache_path: &Path,
    force: bool,
) -> Result<Option<ReleaseOffer>, OtaError> {
    let current = SemVer::parse(&cfg.current_version)
        .ok_or_else(|| OtaError::Http(format!("当前版本号 {} 不合法", cfg.current_version)))?;
    let now = crate::now_unix_secs();
    let mut cache: OtaLatestCache = crate::load_cache_json(cache_path).unwrap_or_default();
    if cache.schema_version < OTA_CACHE_SCHEMA_VERSION {
        cache = OtaLatestCache::default();
    }

    let has_cached = cache.schema_version >= OTA_CACHE_SCHEMA_VERSION
        && (cache.not_found || !cache.body.is_empty());
    if !force && has_cached && now.saturating_sub(cache.fetched_at) < OTA_CACHE_FRESH_TTL_SECS {
        return parse_cached_offer(&cache, cfg, current);
    }

    let api_base = cfg.api_base.trim_end_matches('/');
    let latest_url = format!("{api_base}/releases/latest");
    let mut req = client
        .get(&latest_url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT);
    if !cache.is_list
        && !cache.body.is_empty()
        && let Some(etag) = cache.etag.as_deref()
    {
        req = req.header("if-none-match", etag);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(_) if has_cached => return parse_cached_offer(&cache, cfg, current),
        Err(e) => return Err(OtaError::Http(brief(&e.to_string()))),
    };

    let status = resp.status().as_u16();
    let fallback_to_list = if status == 304 && !cache.is_list && !cache.body.is_empty() {
        let cached_release = parse_single_release(cache.body.as_bytes())?;
        let newer = release_eligible_version(&cached_release, cfg).is_some_and(|v| v > current);
        if newer || !cfg.include_prereleases {
            cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
            cache.fetched_at = now;
            persist_ota_cache(cache_path, &cache);
            return release_to_offer(cached_release, cfg, current);
        }
        true
    } else if status == 404 {
        true
    } else if !(200..300).contains(&status) {
        if has_cached {
            return parse_cached_offer(&cache, cfg, current);
        }
        let body = resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {status} {body}"))));
    } else {
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = resp
            .bytes()
            .await
            .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
        let release = parse_single_release(&body)?;
        let newer = release_eligible_version(&release, cfg).is_some_and(|v| v > current);
        if newer || !cfg.include_prereleases {
            let offer = release_to_offer(release, cfg, current)?;
            cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
            cache.etag = etag;
            cache.not_found = false;
            cache.is_list = false;
            cache.body = String::from_utf8_lossy(&body).into_owned();
            cache.fetched_at = now;
            persist_ota_cache(cache_path, &cache);
            return Ok(offer);
        }
        true
    };

    if !fallback_to_list {
        return Ok(None);
    }

    let list_url = format!("{api_base}/releases?per_page=20");
    let mut list_req = client
        .get(&list_url)
        .header("accept", "application/vnd.github+json")
        .timeout(DOWNLOAD_IDLE_TIMEOUT);
    if cache.is_list
        && !cache.body.is_empty()
        && let Some(etag) = cache.etag.as_deref()
    {
        list_req = list_req.header("if-none-match", etag);
    }

    let list_resp = match list_req.send().await {
        Ok(r) => r,
        Err(_) if has_cached => return parse_cached_offer(&cache, cfg, current),
        Err(e) => return Err(OtaError::Http(brief(&e.to_string()))),
    };

    let list_status = list_resp.status().as_u16();
    if list_status == 304 && cache.is_list && !cache.body.is_empty() {
        cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
        cache.fetched_at = now;
        persist_ota_cache(cache_path, &cache);
        return parse_cached_offer(&cache, cfg, current);
    }
    if list_status == 404 {
        cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
        cache.not_found = true;
        cache.is_list = true;
        cache.body.clear();
        cache.etag = None;
        cache.fetched_at = now;
        persist_ota_cache(cache_path, &cache);
        return Ok(None);
    }
    if !(200..300).contains(&list_status) {
        if has_cached {
            return parse_cached_offer(&cache, cfg, current);
        }
        let body = list_resp.text().await.unwrap_or_default();
        return Err(OtaError::Http(brief(&format!("HTTP {list_status} {body}"))));
    }

    let etag = list_resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = list_resp
        .bytes()
        .await
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let offer = parse_release_list_offer(&body, cfg, current)?;
    cache.schema_version = OTA_CACHE_SCHEMA_VERSION;
    cache.etag = etag;
    cache.not_found = false;
    cache.is_list = true;
    cache.body = String::from_utf8_lossy(&body).into_owned();
    cache.fetched_at = now;
    persist_ota_cache(cache_path, &cache);
    Ok(offer)
}

/// 流式下载归档与 `.sha256`、执行第 1/2/3 重校验，并持久化暂存至 `<data-dir>/update/`（§5.3 / §5.4）。
///
/// `target_dir` 是当前安装 `zenpie` 二进制所在的目录。
pub async fn download_and_stage(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
) -> Result<PreparedUpdate, OtaError> {
    validate_download_url(
        &cfg.download_base,
        &offer.tag,
        &offer.asset_name,
        &offer.download_url,
        cfg.allow_http_for_tests,
    )?;
    if offer.checksum_url != format!("{}.sha256", offer.download_url) {
        return Err(OtaError::UntrustedUrl(offer.checksum_url.clone()));
    }

    let target_dir = dunce::simplified(target_dir);

    let checksum_bytes = fetch_small(client, &offer.checksum_url, MAX_CHECKSUM_BYTES).await?;
    let expected_archive_sha = parse_checksum_sidecar(&checksum_bytes, Some(&offer.asset_name))?;

    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "zenpie-update-{}-{}-{seq}",
        std::process::id(),
        offer.version
    ));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", stage_dir.display())))?;
    let _guard = TempDirGuard(stage_dir.clone());

    let archive_path = stage_dir.join(&offer.asset_name);
    let actual_archive_sha = stream_download_to_file(
        client,
        &offer.download_url,
        &archive_path,
        cfg.max_archive_bytes,
    )
    .await?;
    if actual_archive_sha != expected_archive_sha {
        return Err(OtaError::ChecksumMismatch {
            what: format!("更新归档 {}", offer.asset_name),
            expected: expected_archive_sha,
            actual: actual_archive_sha,
        });
    }

    let extracted_dir = stage_dir.join("extracted");
    let archive_clone = archive_path.clone();
    let is_zip = offer.is_zip;
    let family = cfg.family;
    let os = cfg.os.clone();
    let max_bin = cfg.max_binary_bytes;
    let extracted = tokio::task::spawn_blocking(move || {
        extract_verified_binaries(&archive_clone, is_zip, family, &os, &extracted_dir, max_bin)
    })
    .await
    .map_err(|e| OtaError::Io(format!("解压任务中止：{e}")))??;

    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    let manifest_path = update_dir.join("manifest.json");
    let _ = crate::remove_if_exists(&manifest_path);

    let mut entries = Vec::with_capacity(extracted.len());
    for bin in extracted {
        let moving = update_dir.join(format!("{}.moving", bin.name));
        let pending_file = format!("{}.pending", bin.name);
        let pending = update_dir.join(&pending_file);
        let mut src = File::open(&bin.path)
            .map_err(|e| OtaError::Io(format!("{}: {e}", bin.path.display())))?;
        let mut dst = File::create(&moving)
            .map_err(|e| OtaError::Io(format!("写入 {}: {e}", moving.display())))?;
        std::io::copy(&mut src, &mut dst)
            .map_err(|e| OtaError::Io(format!("写入 {}: {e}", moving.display())))?;
        dst.sync_all()
            .map_err(|e| OtaError::Io(format!("{}: {e}", moving.display())))?;
        drop(dst);
        let verified_sha = sha256_file(&moving)?;
        if verified_sha != bin.sha256 {
            let _ = fs::remove_file(&moving);
            return Err(OtaError::ChecksumMismatch {
                what: format!("持久化暂存 {}", bin.name),
                expected: bin.sha256,
                actual: verified_sha,
            });
        }
        rename_with_retry(&moving, &pending)
            .map_err(|e| OtaError::Io(format!("落盘 {}: {e}", pending.display())))?;
        entries.push(PendingBinary {
            target_path: target_dir.join(&bin.name),
            name: bin.name,
            pending_file,
            sha256: verified_sha,
        });
    }

    crate::atomic_write(&update_dir.join("attempts"), b"0")
        .map_err(|e| OtaError::Io(format!("写入 attempts 失败：{e}")))?;

    let relaunch_target = entries.first().map(|e| e.target_path.clone());
    let manifest = PendingManifest {
        version: offer.version.clone(),
        family: cfg.family,
        entries,
        relaunch_target,
        relaunch_args: Vec::new(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| OtaError::InvalidManifest(e.to_string()))?;
    crate::atomic_write(&manifest_path, &manifest_bytes)
        .map_err(|e| OtaError::Io(format!("写入 manifest.json 失败：{e}")))?;

    Ok(PreparedUpdate {
        version: offer.version.clone(),
        manifest_path,
        manifest,
    })
}

async fn fetch_small(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, OtaError> {
    let mut resp = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| OtaError::Http("拉取校验文件超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(OtaError::Http(format!("拉取校验文件返回 HTTP {status}")));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, resp.chunk())
        .await
        .map_err(|_| OtaError::Http("读取校验文件超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(OtaError::SizeLimitExceeded {
                what: "校验文件".into(),
                limit: max_bytes as u64,
            });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn stream_download_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<String, OtaError> {
    let resp = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| OtaError::Http("下载响应头超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(OtaError::Http(format!("下载更新归档返回 HTTP {status}")));
    }

    let (tx, mut rx) = mpsc::channel::<bytes::Bytes>(DOWNLOAD_CHANNEL_CAP);
    let dest_owned = dest.to_path_buf();
    let writer_task = tokio::task::spawn_blocking(move || -> Result<String, OtaError> {
        let file = File::create(&dest_owned)
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        let mut writer = BufWriter::with_capacity(archive::HASH_CHUNK_BYTES, file);
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;
        while let Some(chunk) = rx.blocking_recv() {
            total = total.saturating_add(chunk.len() as u64);
            if total > max_bytes {
                return Err(OtaError::SizeLimitExceeded {
                    what: "更新归档".into(),
                    limit: max_bytes,
                });
            }
            hasher.update(&chunk);
            writer
                .write_all(&chunk)
                .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        }
        writer
            .flush()
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        writer
            .into_inner()
            .map_err(|e| OtaError::Io(format!("{}: {}", dest_owned.display(), e.error())))?
            .sync_all()
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        Ok(hex_lower(&hasher.finalize()))
    });

    let mut stream = resp.bytes_stream();
    let mut stream_err: Option<OtaError> = None;
    loop {
        match tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, stream.next()).await {
            Err(_) => {
                stream_err = Some(OtaError::Http("下载空闲超过 30 秒超时".into()));
                break;
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                stream_err = Some(OtaError::Http(brief(&e.to_string())));
                break;
            }
            Ok(Some(Ok(chunk))) => {
                if tx.send(chunk).await.is_err() {
                    break;
                }
            }
        }
    }
    drop(tx);
    let write_res = writer_task
        .await
        .map_err(|e| OtaError::Io(format!("写盘任务中止：{e}")))?;
    if let Some(e) = stream_err {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    match write_res {
        Ok(sha) => Ok(sha),
        Err(e) => {
            let _ = fs::remove_file(dest);
            Err(e)
        }
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
