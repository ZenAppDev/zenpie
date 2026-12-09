//! 双进程纯 Rust OTA 自更新核心（04-cicd-ota.md §5）。
//!
//! 桌面端（`zenpie-desktop` + 伴随 `zenpied`）与独立无头端（`zenpied`）共用本模块：
//! - 纯 Rust `reqwest` + `rustls-graviola` + `webpki-roots`（零 C 编译）；
//! - 严格版本门禁优先于资产查找 + 下载 URL 绝对白名单；
//! - 逐块空闲超时（30s）+ 有界通道背压写盘 + 四重流式 SHA-256 校验链；
//! - `<data-dir>/update/` 持久化暂存（`manifest.json` 最后原子写入）；
//! - `reconcile_pending_update` 启动对账与 `MAX_PENDING_ATTEMPTS = 3` 熔断防死循环；
//! - Unix 单引号脱离脚本新 inode 替换 / Windows 自拷贝脱离 helper + 持久化排他锁。

pub mod archive;
pub mod replace;

use std::fmt;
use std::fs::{self, File, OpenOptions};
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
use replace::{is_pid_alive, lock_path_for, remove_file_brief_retry, rename_with_retry};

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

/// 发布产物家族（04-cicd-ota.md §4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AssetFamily {
    /// 桌面完整套件：`zenpie-desktop` + 同版本 `zenpied`。
    Desktop,
    /// 独立无头守护进程：`zenpied`。
    Daemon,
}

impl AssetFamily {
    /// 归档名前缀。
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Desktop => "zenpie-desktop",
            Self::Daemon => "zenpied",
        }
    }

    /// 精确文件名白名单（§5.3：绝不提取归档内其他任意可执行文件）。
    pub fn expected_binaries(self, os: &str) -> Vec<String> {
        let ext = if os == "windows" { ".exe" } else { "" };
        match self {
            Self::Desktop => vec![format!("zenpie-desktop{ext}"), format!("zenpied{ext}")],
            Self::Daemon => vec![format!("zenpied{ext}")],
        }
    }
}

/// 受支持的官方发布目标（§4.1；Intel macOS 与 32 位暂不发布，返回 `None` 静默跳过）。
pub fn target_spec(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", "tar.gz")),
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", "zip")),
        ("windows", "aarch64") => Some(("aarch64-pc-windows-msvc", "zip")),
        ("linux", "x86_64") => Some(("x86_64-unknown-linux-gnu", "tar.gz")),
        ("linux", "aarch64") => Some(("aarch64-unknown-linux-gnu", "tar.gz")),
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
    /// 二进制逻辑名（如 `zenpie-desktop` / `zenpied`）。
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
    /// 待替换的整组二进制。
    pub entries: Vec<PendingBinary>,
    /// `relaunch = true` 时重新拉起的主程序路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunch_target: Option<PathBuf>,
    /// `relaunch = true` 时传给主程序的命令行参数（如 `zenpied` 的 `["serve"]` / `["--home", ..., "serve"]`）。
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
/// OTA 缓存结构版本：v2 起支持 `/releases?per_page=20` 预发布列表回退；
/// 低于此版本的旧缓存（含旧版 404 留下的 `not_found: true`）会在读取时自动失效。
const OTA_CACHE_SCHEMA_VERSION: u32 = 2;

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
    // 版本门禁优先于资产查找（§5.2 第 3 条）
    let Some(latest) = release_eligible_version(&release, cfg) else {
        return Ok(None);
    };
    if latest <= current {
        return Ok(None);
    }

    // 未发布目标平台静默返回 None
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
///
/// 先查询 `GET {api_base}/releases/latest`；若返回 `404` 或（允许预发布且返回版本 `<= current`），
/// 则回退查询 `GET {api_base}/releases?per_page=20` 过滤草稿与预发布标记后挑选最高可用版本。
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
        // 旧版缓存（无 schema_version 或 < 2，常见为 0.x 阶段缓存的 404 not_found）立即自动失效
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
/// `target_dir` 是当前安装二进制所在的目录（如 `zenpie-desktop` 与伴随 `zenpied` 所在目录）。
pub async fn download_and_stage(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
) -> Result<PreparedUpdate, OtaError> {
    // 复核 URL 白名单（即使调用方手工构造 Offer 也不放过）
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

    // 1. 拉取 `.sha256` sidecar（≤ 64 KiB）
    let checksum_bytes = fetch_small(client, &offer.checksum_url, MAX_CHECKSUM_BYTES).await?;
    let expected_archive_sha = parse_checksum_sidecar(&checksum_bytes, Some(&offer.asset_name))?;

    // 2. 在系统临时目录创建隔离暂存目录 `zenpie-update-<pid>-<version>-<seq>/`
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

    // 3. 逐块空闲超时（30s）+ 有界通道背压写盘 + 流式 SHA-256（第 1 重）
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

    // 4. 安全解压白名单二进制 + 计算第 2 重 SHA-256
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

    // 5. 搬运至持久化 `<data-dir>/update/`：`.moving` → 第 3 重校验 → 原子 rename 为 `.pending`
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    // 清理旧 manifest，确保半落盘崩溃不会被当作完整更新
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
        // Windows 的 FlushFileBuffers 需要写句柄，直接在创建出的写句柄上 sync_all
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

    // 新包落盘时重置尝试次数为 0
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
    // `manifest.json` 必须最后原子写入作为提交标记（§5.4）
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

/// 启动崩溃对账（04-cicd-ota.md §5.4）。
///
/// - 若 `manifest.version == current_version`：清理暂存并返回 `Applied(ver)`；
/// - 若 `manifest.version > current_version`、全部 `.pending` SHA-256 有效且 `attempts < 3`：
///   先原子持久化 `attempts + 1`（失败则放弃装弹防止死循环），再调用 `arm_fn` 装弹并返回 `Armed(ver)`；
/// - 其他情况（无暂存、不完整、过时、哈希损坏、已达 3 次上限）：清扫暂存并返回 `None`。
pub fn reconcile_pending_update<F>(
    data_dir: &Path,
    current_version: &str,
    arm_fn: F,
) -> PendingUpdate
where
    F: FnOnce(&Path, &PendingManifest) -> Result<(), OtaError>,
{
    let update_dir = data_dir.join("update");
    if !update_dir.is_dir() {
        return PendingUpdate::None;
    }
    let manifest_path = update_dir.join("manifest.json");
    let Ok(raw) = fs::read(&manifest_path) else {
        // 缺少原子提交标记：清扫未落完的半成品
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    let Ok(manifest) = serde_json::from_slice::<PendingManifest>(&raw) else {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    let (Some(cur), Some(target)) = (
        SemVer::parse(current_version),
        SemVer::parse(&manifest.version),
    ) else {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    if target == cur {
        clean_update_dir(&update_dir);
        return PendingUpdate::Applied(manifest.version);
    }
    if target < cur || manifest.entries.is_empty() {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    }

    // 检查重试熔断上限（MAX_PENDING_ATTEMPTS = 3）
    let attempts_path = update_dir.join("attempts");
    let attempts = fs::read_to_string(&attempts_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if attempts >= MAX_PENDING_ATTEMPTS {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    }

    // 复验全部 `.pending` 文件 SHA-256
    for entry in &manifest.entries {
        let pending = update_dir.join(&entry.pending_file);
        match sha256_file(&pending) {
            Ok(actual) if actual == entry.sha256 => {}
            _ => {
                clean_update_dir(&update_dir);
                return PendingUpdate::None;
            }
        }
    }

    // 先持久化 attempts + 1；写入失败时保持正常打开，杜绝无限重启死循环（§5.4）
    let next = attempts.saturating_add(1).to_string();
    if crate::atomic_write(&attempts_path, next.as_bytes()).is_err() {
        return PendingUpdate::None;
    }

    if arm_fn(&manifest_path, &manifest).is_ok() {
        PendingUpdate::Armed(manifest.version)
    } else {
        PendingUpdate::None
    }
}

fn clean_update_dir(update_dir: &Path) {
    let Ok(rd) = fs::read_dir(update_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with("zenpie-update-helper-"))
        {
            // Windows 上刚完成拉起的 helper 可能还剩几毫秒退出收尾，短促重试以免首启残留数十 MB 副本
            remove_file_brief_retry(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// 清理系统临时目录中已退出进程的 `zenpie-update-<pid>-*` 残留（§5.5.4 第 4 步）。
pub fn cleanup_stale_stages(temp_dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let my_pid = std::process::id();
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(rest) = s.strip_prefix("zenpie-update-") else {
            continue;
        };
        let Some(pid_str) = rest.split('-').next() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid || is_pid_alive(pid) {
            continue;
        }
        let path = entry.path();
        let ok = if path.is_dir() {
            fs::remove_dir_all(&path).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if ok {
            removed += 1;
        }
    }
    removed
}

/// 非阻塞清理上次更新残留的 `.zenpie-previous` 与旧 helper（§5.5.4 第 4 步）。
///
/// 若 `<exe>.zenpie-update-lock` 正被活跃替换器持有，立即跳过绝不阻塞或误删。
pub fn cleanup_previous_binaries(data_dir: &Path, targets: &[PathBuf]) {
    let Some(first) = targets.first() else {
        return;
    };
    let lock_path = lock_path_for(first);
    let _guard = if lock_path.exists() {
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
            return;
        };
        if file.try_lock().is_err() {
            // 活跃替换器正在运行，立即跳过
            return;
        }
        Some(file)
    } else {
        None
    };

    for target in targets {
        let mut prev_os = target.as_os_str().to_os_string();
        prev_os.push(".zenpie-previous");
        remove_file_brief_retry(&PathBuf::from(prev_os));

        let mut inc_os = target.as_os_str().to_os_string();
        inc_os.push(".zenpie-incoming");
        remove_file_brief_retry(&PathBuf::from(inc_os));

        // 同时清扫因旧进程锁定默认 `.zenpie-previous` 而退化生成的唯一后缀备份文件（`.zenpie-previous.<stamp>`）
        if let (Some(parent), Some(base_name)) =
            (target.parent(), target.file_name().and_then(|n| n.to_str()))
            && let Ok(rd) = fs::read_dir(parent)
        {
            let prefix = format!("{base_name}.zenpie-previous.");
            for entry in rd.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.starts_with(&prefix))
                {
                    remove_file_brief_retry(&entry.path());
                }
            }
        }
    }
    // 清理已退出的旧 helper 可执行文件（不删除 manifest/pending）
    let update_dir = data_dir.join("update");
    if let Ok(rd) = fs::read_dir(&update_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if s.starts_with("zenpie-update-helper-") {
                remove_file_brief_retry(&entry.path());
            }
        }
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use archive::{extract_verified_binaries, parse_checksum_sidecar, sha256_bytes};
    use replace::{apply_manifest_atomic, parse_apply_args, render_unix_script, shell_quote};

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(
            SemVer::parse("v0.1.2"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 2
            })
        );
        assert_eq!(
            SemVer::parse("0.1.10"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 10
            })
        );
        assert!(SemVer::parse("0.1.10") > SemVer::parse("0.1.2"));
        assert_eq!(SemVer::parse("0.1.0-rc.1"), None);
        assert_eq!(SemVer::parse("0.1"), None);
    }

    #[test]
    fn download_url_whitelist_rejects_tampering() {
        let base = "https://github.com/ZenAppDev/zenpie";
        let tag = "v0.1.2";
        let name = "zenpie-desktop-v0.1.2-aarch64-apple-darwin.tar.gz";
        let ok = format!("{base}/releases/download/{tag}/{name}");
        validate_download_url(base, tag, name, &ok, false).expect("exact match");

        for bad in [
            format!("http://github.com/ZenAppDev/zenpie/releases/download/{tag}/{name}"),
            format!("{ok}?token=1"),
            format!("{ok}#frag"),
            format!("{ok}%20"),
            format!("{base}/releases/download/{tag}/../{name}"),
            format!("https://evil.example/releases/download/{tag}/{name}"),
        ] {
            assert!(
                validate_download_url(base, tag, name, &bad, false).is_err(),
                "must reject {bad}"
            );
        }
    }

    #[test]
    fn checksum_sidecar_validation() {
        let hex = "a".repeat(64);
        assert_eq!(
            parse_checksum_sidecar(
                format!("{hex}  zenpied.tar.gz\n").as_bytes(),
                Some("zenpied.tar.gz")
            )
            .expect("valid"),
            hex
        );
        assert!(parse_checksum_sidecar(b"not-hex  zenpied.tar.gz", None).is_err());
        assert!(
            parse_checksum_sidecar(
                format!("{hex}  other.tar.gz").as_bytes(),
                Some("zenpied.tar.gz")
            )
            .is_err()
        );
    }

    #[test]
    fn shell_quote_keeps_metacharacters_literal() {
        let tricky = "/tmp/a'b $HOME `id` \"x\"";
        let quoted = shell_quote(tricky);
        assert_eq!(quoted, "'/tmp/a'\\''b $HOME `id` \"x\"'");
    }

    #[test]
    fn apply_args_parsing() {
        assert_eq!(
            parse_apply_args(["zenpie-desktop", "--version"]).expect("ok"),
            None
        );
        let parsed = parse_apply_args([
            "helper.exe",
            APPLY_ARG,
            "--manifest",
            "/tmp/m.json",
            "--wait-pid",
            "42",
            "--relaunch",
        ])
        .expect("ok")
        .expect("some");
        assert_eq!(parsed.manifest, PathBuf::from("/tmp/m.json"));
        assert_eq!(parsed.wait_pid, 42);
        assert!(parsed.relaunch);
    }

    #[test]
    fn tar_gz_rejects_traversal_symlink_and_bomb() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1. 路径穿越
        let trav = dir.path().join("trav.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                File::create(&trav).expect("create"),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_cksum();
            let raw = header.as_gnu_mut().expect("gnu");
            raw.name[..10].copy_from_slice(b"../zenpied");
            header.set_cksum();
            tar.append(&header, &b"evil"[..]).expect("append");
            tar.finish().expect("finish");
        }
        assert!(
            extract_verified_binaries(
                &trav,
                false,
                AssetFamily::Daemon,
                "linux",
                &dir.path().join("out1"),
                1024
            )
            .is_err()
        );

        // 2. 符号链接
        let sym = dir.path().join("sym.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                File::create(&sym).expect("create"),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            tar.append_link(&mut header, "zenpied", "/etc/passwd")
                .expect("link");
            tar.finish().expect("finish");
        }
        assert!(
            extract_verified_binaries(
                &sym,
                false,
                AssetFamily::Daemon,
                "linux",
                &dir.path().join("out2"),
                1024
            )
            .is_err()
        );

        // 3. 压缩炸弹（超过 max_binary_bytes）
        let bomb = dir.path().join("bomb.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                File::create(&bomb).expect("create"),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            let data = vec![b'A'; 4096];
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "pkg/zenpied", &data[..])
                .expect("append");
            tar.finish().expect("finish");
        }
        assert!(matches!(
            extract_verified_binaries(
                &bomb,
                false,
                AssetFamily::Daemon,
                "linux",
                &dir.path().join("out3"),
                1024
            ),
            Err(OtaError::SizeLimitExceeded { .. })
        ));
    }

    #[test]
    fn zip_extracts_whitelist_and_rejects_bomb() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zip_path = dir.path().join("suite.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&zip_path).expect("create"));
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("zenpie/zenpie-desktop.exe", opts)
                .expect("start");
            zw.write_all(b"desktop-v2").expect("write");
            zw.start_file("zenpie/zenpied.exe", opts).expect("start");
            zw.write_all(b"daemon-v2").expect("write");
            zw.start_file("zenpie/extra.exe", opts).expect("start");
            zw.write_all(b"ignored-extra").expect("write");
            zw.finish().expect("finish");
        }
        let out_dir = dir.path().join("out");
        let bins = extract_verified_binaries(
            &zip_path,
            true,
            AssetFamily::Desktop,
            "windows",
            &out_dir,
            1024,
        )
        .expect("extract");
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[0].name, "zenpie-desktop.exe");
        assert_eq!(bins[1].name, "zenpied.exe");
        assert!(!out_dir.join("extra.exe").exists(), "非白名单文件不得解压");

        // 超过体积上限立即拒绝，且 Windows 上句柄必须先释放才能删掉半成品文件
        let bomb_out = dir.path().join("out2");
        assert!(matches!(
            extract_verified_binaries(
                &zip_path,
                true,
                AssetFamily::Desktop,
                "windows",
                &bomb_out,
                5
            ),
            Err(OtaError::SizeLimitExceeded { .. })
        ));
        assert!(
            !bomb_out.join("zenpie-desktop.exe").exists(),
            "超限解压文件在 Windows 上也必须被删除，不得因句柄未关闭残留"
        );
    }

    #[test]
    fn parse_apply_args_os_preserves_spaces_and_unicode_paths() {
        let path = PathBuf::from(r"C:\Users\测试 用户\ZenPie App\update\manifest.json");
        let parsed = replace::parse_apply_args_os([
            std::ffi::OsStr::new("zenpie-update-helper.exe"),
            std::ffi::OsStr::new(APPLY_ARG),
            std::ffi::OsStr::new("--manifest"),
            path.as_os_str(),
            std::ffi::OsStr::new("--wait-pid"),
            std::ffi::OsStr::new("4242"),
            std::ffi::OsStr::new("--relaunch"),
        ])
        .expect("ok")
        .expect("some");
        assert_eq!(parsed.manifest, path);
        assert_eq!(parsed.wait_pid, 4242);
        assert!(parsed.relaunch);
    }

    #[test]
    fn tasklist_csv_matches_exact_pid_column_only() {
        let running = "\"zenpie-desktop.exe\",\"26344\",\"Console\",\"1\",\"86,916 K\"\r\n";
        assert!(replace::parse_tasklist_csv_has_pid(running, 26344));
        // 会话号 "1" 不得误匹配为 PID 1
        assert!(!replace::parse_tasklist_csv_has_pid(running, 1));
        assert!(!replace::parse_tasklist_csv_has_pid(running, 2634));
        assert!(!replace::parse_tasklist_csv_has_pid(
            "INFO: No tasks are running which match the specified criteria.\r\n",
            26344
        ));
        assert!(!replace::parse_tasklist_csv_has_pid(
            "信息: 没有运行的任务匹配指定标准。\r\n",
            26344
        ));
    }

    #[test]
    fn atomic_replace_rolls_back_first_binary_when_second_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        let update_dir = dir.path().join("data/update");
        fs::create_dir_all(&bin_dir).expect("bin");
        fs::create_dir_all(&update_dir).expect("upd");

        let desktop = bin_dir.join("zenpie-desktop.exe");
        let daemon = bin_dir.join("zenpied.exe");
        fs::write(&desktop, b"desktop-v1").expect("w1");
        fs::write(&daemon, b"daemon-v1").expect("w2");

        let d_new = b"desktop-v2";
        let g_new = b"daemon-v2";
        fs::write(update_dir.join("zenpie-desktop.exe.pending"), d_new).expect("p1");
        fs::write(update_dir.join("zenpied.exe.pending"), g_new).expect("p2");

        // 让第 2 个目标变成不可用目录占位，触发替换阶段第 2 步失败，验证第 1 个二进制整组回滚
        fs::remove_file(&daemon).expect("rm daemon");
        fs::create_dir(&daemon).expect("dir blocker");
        fs::write(daemon.join("occupied"), b"block").expect("occupied");

        let manifest = PendingManifest {
            version: "0.2.0".into(),
            family: AssetFamily::Desktop,
            entries: vec![
                PendingBinary {
                    name: "zenpie-desktop.exe".into(),
                    pending_file: "zenpie-desktop.exe.pending".into(),
                    target_path: desktop.clone(),
                    sha256: sha256_bytes(d_new),
                },
                PendingBinary {
                    name: "zenpied.exe".into(),
                    pending_file: "zenpied.exe.pending".into(),
                    target_path: daemon.clone(),
                    sha256: sha256_bytes(g_new),
                },
            ],
            relaunch_target: Some(desktop.clone()),
            relaunch_args: Vec::new(),
        };
        let mpath = update_dir.join("manifest.json");
        fs::write(&mpath, serde_json::to_vec(&manifest).expect("ser")).expect("m");

        assert!(apply_manifest_atomic(&mpath, false).is_err());
        assert_eq!(
            fs::read(&desktop).expect("rolled back"),
            b"desktop-v1",
            "第 2 个目标替换失败时第 1 个二进制必须回滚到旧版本"
        );
        assert!(
            !bin_dir.join("zenpie-desktop.exe.zenpie-incoming").exists(),
            "回滚后应清理残留的 .zenpie-incoming"
        );
    }

    #[test]
    fn cleanup_previous_binaries_removes_suffixed_backups_and_respects_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        let data_dir = dir.path().join("data");
        let update_dir = data_dir.join("update");
        fs::create_dir_all(&bin_dir).expect("bin");
        fs::create_dir_all(&update_dir).expect("upd");

        let target = bin_dir.join("zenpie-desktop.exe");
        fs::write(&target, b"cur").expect("cur");
        let prev = bin_dir.join("zenpie-desktop.exe.zenpie-previous");
        let prev_alt = bin_dir.join("zenpie-desktop.exe.zenpie-previous.123-456-0");
        let inc = bin_dir.join("zenpie-desktop.exe.zenpie-incoming");
        let helper = update_dir.join("zenpie-update-helper-123-456-0.exe");
        fs::write(&prev, b"old1").expect("p1");
        fs::write(&prev_alt, b"old2").expect("p2");
        fs::write(&inc, b"inc").expect("inc");
        fs::write(&helper, b"helper").expect("helper");

        // 活跃替换器持锁时，cleanup_previous_binaries 必须非阻塞跳过
        let lock_path = lock_path_for(&target);
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open lock");
        lock_file.lock().expect("lock");
        cleanup_previous_binaries(&data_dir, std::slice::from_ref(&target));
        assert!(prev.exists() && prev_alt.exists() && inc.exists() && helper.exists());

        // 释放锁后应全部清扫
        drop(lock_file);
        cleanup_previous_binaries(&data_dir, std::slice::from_ref(&target));
        assert!(!prev.exists());
        assert!(!prev_alt.exists());
        assert!(!inc.exists());
        assert!(!helper.exists());
    }

    #[test]
    fn atomic_replace_is_idempotent_and_rolls_back_on_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        let update_dir = dir.path().join("data/update");
        fs::create_dir_all(&bin_dir).expect("bin");
        fs::create_dir_all(&update_dir).expect("upd");

        let desktop = bin_dir.join("zenpie-desktop");
        let daemon = bin_dir.join("zenpied");
        fs::write(&desktop, b"desktop-v1").expect("w1");
        fs::write(&daemon, b"daemon-v1").expect("w2");

        let d_new = b"desktop-v2";
        let g_new = b"daemon-v2";
        fs::write(update_dir.join("zenpie-desktop.pending"), d_new).expect("p1");
        fs::write(update_dir.join("zenpied.pending"), g_new).expect("p2");

        let manifest = PendingManifest {
            version: "0.2.0".into(),
            family: AssetFamily::Desktop,
            entries: vec![
                PendingBinary {
                    name: "zenpie-desktop".into(),
                    pending_file: "zenpie-desktop.pending".into(),
                    target_path: desktop.clone(),
                    sha256: sha256_bytes(d_new),
                },
                PendingBinary {
                    name: "zenpied".into(),
                    pending_file: "zenpied.pending".into(),
                    target_path: daemon.clone(),
                    sha256: sha256_bytes(g_new),
                },
            ],
            relaunch_target: Some(desktop.clone()),
            relaunch_args: vec!["--home".into(), "/tmp/a b".into(), "serve".into()],
        };
        let mpath = update_dir.join("manifest.json");
        fs::write(&mpath, serde_json::to_vec(&manifest).expect("ser")).expect("m");

        // 第 1 次替换成功
        apply_manifest_atomic(&mpath, false).expect("apply 1");
        assert_eq!(fs::read(&desktop).expect("r1"), d_new);
        assert_eq!(fs::read(&daemon).expect("r2"), g_new);
        assert!(lock_path_for(&desktop).exists(), "排他锁文件永不 unlink");

        // 第 2 次（模拟兄弟替换器）：即使 pending 已删仍幂等成功
        fs::remove_file(update_dir.join("zenpie-desktop.pending")).expect("rm");
        apply_manifest_atomic(&mpath, false).expect("idempotent");

        // Unix 脚本生成校验：包含单引号转义、新 inode mv -f、relaunch_args 与回滚
        let script = render_unix_script(&mpath, &manifest, 999999, true).expect("script");
        assert!(script.contains("mv -f"));
        assert!(script.contains("rollback"));
        assert!(script.contains("'/tmp/a b' 'serve'"));
    }

    #[test]
    fn reconcile_circuit_breaks_after_three_attempts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let update_dir = data_dir.join("update");
        fs::create_dir_all(&update_dir).expect("upd");
        let payload = b"new-bin";
        fs::write(update_dir.join("zenpied.pending"), payload).expect("p");
        let manifest = PendingManifest {
            version: "0.2.0".into(),
            family: AssetFamily::Daemon,
            entries: vec![PendingBinary {
                name: "zenpied".into(),
                pending_file: "zenpied.pending".into(),
                target_path: dir.path().join("zenpied"),
                sha256: sha256_bytes(payload),
            }],
            relaunch_target: None,
            relaunch_args: Vec::new(),
        };
        fs::write(
            update_dir.join("manifest.json"),
            serde_json::to_vec(&manifest).expect("ser"),
        )
        .expect("m");

        // 连续 3 次重装弹成功
        for attempt in 1..=3 {
            let r = reconcile_pending_update(&data_dir, "0.1.0", |_, _| Ok(()));
            assert_eq!(r, PendingUpdate::Armed("0.2.0".into()));
            assert_eq!(
                fs::read_to_string(update_dir.join("attempts")).expect("att"),
                attempt.to_string()
            );
        }
        // 第 4 次触发熔断：清理暂存并返回 None，保证应用永远可正常打开
        let r = reconcile_pending_update(&data_dir, "0.1.0", |_, _| Ok(()));
        assert_eq!(r, PendingUpdate::None);
        assert!(!update_dir.join("manifest.json").exists());
    }

    #[test]
    fn reconcile_applied_cleans_staging() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let update_dir = data_dir.join("update");
        fs::create_dir_all(&update_dir).expect("upd");
        let manifest = PendingManifest {
            version: "0.2.0".into(),
            family: AssetFamily::Daemon,
            entries: vec![],
            relaunch_target: None,
            relaunch_args: Vec::new(),
        };
        fs::write(
            update_dir.join("manifest.json"),
            serde_json::to_vec(&manifest).expect("ser"),
        )
        .expect("m");
        assert_eq!(
            reconcile_pending_update(&data_dir, "0.2.0", |_, _| Ok(())),
            PendingUpdate::Applied("0.2.0".into())
        );
        assert!(!update_dir.join("manifest.json").exists());
    }

    async fn spawn_mock_http_server<F>(
        handler: F,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>)
    where
        F: Fn(&str, Option<&str>) -> (u16, Option<&'static str>, String) + Send + Sync + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = std::sync::Arc::clone(&hits);
        let handler = std::sync::Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let hits_req = std::sync::Arc::clone(&hits_bg);
                let handler_req = std::sync::Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    hits_req.fetch_add(1, Ordering::SeqCst);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let if_none_match = req.lines().skip(1).find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("if-none-match")
                            .then(|| v.trim().to_string())
                    });
                    let (status, etag, body) = handler_req(path, if_none_match.as_deref());
                    let reason = match status {
                        200 => "OK",
                        304 => "Not Modified",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let mut resp = format!("HTTP/1.1 {status} {reason}\r\n");
                    if let Some(tag) = etag {
                        resp.push_str(&format!("ETag: {tag}\r\n"));
                    }
                    resp.push_str(&format!(
                        "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    ));
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), hits)
    }

    fn direct_ota_client() -> reqwest::Client {
        let cfg = crate::proxy::NetworkConfig {
            mode: crate::proxy::ProxyMode::Direct,
            ..crate::proxy::NetworkConfig::default()
        };
        http_client_with_network_config(&[], &cfg).expect("direct client")
    }

    fn make_release_json(
        base: &str,
        tag: &str,
        draft: bool,
        prerelease: bool,
        asset_name: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "draft": draft,
            "prerelease": prerelease,
            "html_url": format!("{base}/releases/tag/{tag}"),
            "assets": [{
                "name": asset_name,
                "browser_download_url": format!("{base}/releases/download/{tag}/{asset_name}")
            }]
        })
    }

    #[tokio::test]
    async fn releases_latest_404_falls_back_to_list_and_picks_v041_skipping_draft() {
        let asset_041 = "zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip";
        let asset_050 = "zenpie-desktop-v0.5.0-x86_64-pc-windows-msvc.zip";
        let asset_040 = "zenpie-desktop-v0.4.0-x86_64-pc-windows-msvc.zip";
        let (base, _) = spawn_mock_http_server(move |path, _| {
            if path.ends_with("/releases/latest") {
                return (404, None, r#"{"message":"Not Found"}"#.into());
            }
            if path.ends_with("/releases?per_page=20") {
                let dl_base = "http://downloads.local/ZenAppDev/zenpie";
                let payload = serde_json::json!([
                    make_release_json(dl_base, "v0.5.0", true, true, asset_050),
                    make_release_json(dl_base, "v0.4.2-rc.1", false, true, asset_041),
                    make_release_json(dl_base, "v0.4.0", false, true, asset_040),
                    make_release_json(dl_base, "v0.4.1", false, true, asset_041),
                ]);
                return (200, None, payload.to_string());
            }
            (404, None, "{}".into())
        })
        .await;

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "0.4.0");
        assert!(cfg.include_prereleases, "0.x 默认开启预发布探测");
        cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
        cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
        cfg.os = "windows".into();
        cfg.arch = "x86_64".into();
        cfg.allow_http_for_tests = true;

        let offer = check_latest(&direct_ota_client(), &cfg)
            .await
            .expect("check ok")
            .expect("must detect v0.4.1");
        assert_eq!(offer.version, "0.4.1");
        assert_eq!(offer.tag, "v0.4.1");
        assert_eq!(offer.asset_name, asset_041);
    }

    #[tokio::test]
    async fn releases_latest_equal_to_current_falls_back_to_prerelease_list_for_0x() {
        let asset_040 = "zenpie-desktop-v0.4.0-x86_64-pc-windows-msvc.zip";
        let asset_041 = "zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip";
        let (base, _) = spawn_mock_http_server(move |path, _| {
            let dl_base = "http://downloads.local/ZenAppDev/zenpie";
            if path.ends_with("/releases/latest") {
                return (
                    200,
                    None,
                    make_release_json(dl_base, "v0.4.0", false, false, asset_040).to_string(),
                );
            }
            if path.ends_with("/releases?per_page=20") {
                let payload = serde_json::json!([
                    make_release_json(dl_base, "v0.4.1", false, true, asset_041),
                    make_release_json(dl_base, "v0.4.0", false, false, asset_040),
                ]);
                return (200, None, payload.to_string());
            }
            (404, None, "{}".into())
        })
        .await;

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "0.4.0");
        cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
        cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
        cfg.os = "windows".into();
        cfg.arch = "x86_64".into();
        cfg.allow_http_for_tests = true;

        let offer = check_latest(&direct_ota_client(), &cfg)
            .await
            .expect("check ok")
            .expect("must fall back and pick v0.4.1");
        assert_eq!(offer.version, "0.4.1");
    }

    #[tokio::test]
    async fn stable_1x_ignores_prereleases_by_default_and_honors_opt_in() {
        let asset_101 = "zenpie-desktop-v1.0.1-x86_64-pc-windows-msvc.zip";
        let (base, _) = spawn_mock_http_server(move |path, _| {
            if path.ends_with("/releases/latest") {
                return (404, None, r#"{"message":"Not Found"}"#.into());
            }
            if path.ends_with("/releases?per_page=20") {
                let dl_base = "http://downloads.local/ZenAppDev/zenpie";
                let payload = serde_json::json!([make_release_json(
                    dl_base, "v1.0.1", false, true, asset_101
                )]);
                return (200, None, payload.to_string());
            }
            (404, None, "{}".into())
        })
        .await;

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "1.0.0");
        assert!(!cfg.include_prereleases, "1.0+ 默认忽略预发布");
        cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
        cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
        cfg.os = "windows".into();
        cfg.arch = "x86_64".into();
        cfg.allow_http_for_tests = true;

        let client = direct_ota_client();
        assert_eq!(
            check_latest(&client, &cfg).await.expect("check ok"),
            None,
            "1.0.0 默认不得接收 prerelease"
        );

        cfg.include_prereleases = true;
        let opted = check_latest(&client, &cfg)
            .await
            .expect("opt-in ok")
            .expect("opt-in must see v1.0.1");
        assert_eq!(opted.version, "1.0.1");
    }

    #[tokio::test]
    async fn legacy_not_found_cache_auto_invalidates_and_revalidates_with_etag() {
        let asset_041 = "zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip";
        let (base, hits) = spawn_mock_http_server(move |path, if_none_match| {
            if path.ends_with("/releases/latest") {
                return (404, None, r#"{"message":"Not Found"}"#.into());
            }
            if path.ends_with("/releases?per_page=20") {
                if if_none_match == Some("\"etag-v041\"") {
                    return (304, Some("\"etag-v041\""), String::new());
                }
                let dl_base = "http://downloads.local/ZenAppDev/zenpie";
                let payload = serde_json::json!([make_release_json(
                    dl_base, "v0.4.1", false, true, asset_041
                )]);
                return (200, Some("\"etag-v041\""), payload.to_string());
            }
            (404, None, "{}".into())
        })
        .await;

        let tmp = tempfile::tempdir().expect("tempdir");
        let cache_path = tmp.path().join("ota-latest.json");
        // 写入旧版 0.4.0 留下的无 schema_version 的 not_found 缓存（TTL 未过期）
        let legacy_json = serde_json::json!({
            "etag": null,
            "fetched_at": crate::now_unix_secs(),
            "body": "",
            "not_found": true
        });
        fs::write(&cache_path, legacy_json.to_string()).expect("write legacy cache");

        let mut cfg = OtaConfig::official(AssetFamily::Desktop, "0.4.0");
        cfg.api_base = format!("{base}/repos/ZenAppDev/zenpie");
        cfg.download_base = "http://downloads.local/ZenAppDev/zenpie".into();
        cfg.os = "windows".into();
        cfg.arch = "x86_64".into();
        cfg.allow_http_for_tests = true;

        let client = direct_ota_client();
        // 即使 force = false，旧版缓存也必须自动失效并检出 v0.4.1
        let offer = check_latest_cached(&client, &cfg, &cache_path, false)
            .await
            .expect("cached check")
            .expect("must invalidate legacy cache and detect v0.4.1");
        assert_eq!(offer.version, "0.4.1");
        let hits_after_first = hits.load(Ordering::SeqCst);
        assert_eq!(hits_after_first, 2);

        // 验证已升级为 schema_version = 2 且 is_list = true
        let saved: OtaLatestCache = crate::load_cache_json(&cache_path).expect("v2 cache written");
        assert_eq!(saved.schema_version, OTA_CACHE_SCHEMA_VERSION);
        assert!(saved.is_list);
        assert!(!saved.not_found);

        // 6 小时 TTL 内再次非强制检查直接命中缓存（0 网络请求）
        let cached_again = check_latest_cached(&client, &cfg, &cache_path, false)
            .await
            .expect("fresh hit")
            .expect("offer from cache");
        assert_eq!(cached_again.version, "0.4.1");
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_first);

        // 强制检查携带 If-None-Match 收到 304 后仍能返回 v0.4.1
        let revalidated = check_latest_cached(&client, &cfg, &cache_path, true)
            .await
            .expect("304 revalidate")
            .expect("offer after 304");
        assert_eq!(revalidated.version, "0.4.1");
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_first + 2);
    }
}
