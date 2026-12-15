//! 单二进制纯 Rust OTA 自更新核心（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
//!
//! 统一单二进制 `zenpie`（macOS / Windows 含 GUI + CLI/网关；Linux 统一通过多架构 Docker 镜像交付）共用本模块：
//! - 纯 Rust `reqwest` + `rustls-graviola` + `webpki-roots`（零 C 编译）；
//! - 严格版本门禁优先于资产查找 + 下载 URL 绝对白名单；
//! - 逐块空闲超时（30s）+ 有界通道背压写盘 + 四重流式 SHA-256 校验链；
//! - `<data-dir>/update/` 持久化暂存（`manifest.json` 最后原子写入）；
//! - `reconcile_pending_update` 启动对账与 `MAX_PENDING_ATTEMPTS = 3` 熔断防死循环；
//! - Unix 单引号脱离脚本新 inode 替换 / Windows 自拷贝脱离 helper + 持久化排他锁。

pub mod archive;
pub mod auto;
mod reconcile;
pub mod replace;
mod stage;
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
pub use reconcile::{cleanup_previous_binaries, cleanup_stale_stages, reconcile_pending_update};
pub use stage::download_and_stage;

/// 默认 GitHub Releases API 基础地址。
pub const DEFAULT_API_BASE: &str = "https://api.github.com/repos/ZenAppDev/zenpie";
/// 默认 GitHub Release 下载基础地址。
pub const DEFAULT_DOWNLOAD_BASE: &str = "https://github.com/ZenAppDev/zenpie";
/// 辅助替换模式命令行标记。
pub const APPLY_ARG: &str = "--zenpie-apply-update";

/// 单归档体积硬上限（256 MiB，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// `.sha256` sidecar 体积硬上限（64 KiB，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
/// 单个解压二进制体积硬上限（256 MiB，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
/// 请求与下载逐块空闲超时（30s，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// 启动对账连续重装弹熔断上限（3 次，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub const MAX_PENDING_ATTEMPTS: u32 = 3;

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

/// SemVer 2.0 预发布标识符段（纯数字按数值比较，其余按 ASCII 字典序比较）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PreId {
    /// 纯数字段（不含非法前导零）。
    Numeric(u64),
    /// 字母数字或连字符段。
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

/// SemVer 2.0 语义版本（`MAJOR.MINOR.PATCH` 及可选预发布段，兼容 `v` 前缀，见 docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」与「自更新怎么保证安全」两节）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SemVer {
    /// 主版本。
    pub major: u64,
    /// 次版本。
    pub minor: u64,
    /// 补丁版本。
    pub patch: u64,
    /// 预发布标识符列表；为空表示正式版本。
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
    /// 解析 `X.Y.Z`、`X.Y.Z-rc.N` 等 SemVer 2.0 版本（兼容 `v` 前缀；拒绝构建元数据 `+...` 与非法前导零）。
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

    /// 是否带有预发布后缀。
    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }

    /// 供 macOS `Info.plist` `CFBundleVersion` 使用的纯数字点分版本号（`-rc.N` 映射为 `X.Y.Z.N`）。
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

/// OTA 更新通道（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    /// 稳定版通道（默认）：仅接收正式版本，绝不推送预发布版本。
    #[default]
    Stable,
    /// 预发布通道：同时接收正式版本与预发布候选版（如 `-rc.N`），取最高可用版本。
    Prerelease,
}

impl UpdateChannel {
    /// 是否允许接收预发布版本。
    pub const fn allows_prereleases(self) -> bool {
        matches!(self, Self::Prerelease)
    }
}

/// 发布产物家族（docs/architecture/04-cicd-ota.md 的「各平台发什么」一节：全平台统一单一 `zenpie` 家族）。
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

    /// 精确文件名白名单（见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节；绝不提取归档内其他任意可执行文件）。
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
    /// 更新通道（默认 `Stable`，无论 `0.x` 还是 `1.x` 均需显式开启才接收预发布版本）。
    pub channel: UpdateChannel,
    /// 单归档体积硬上限（默认 256 MiB，测试可调小验炸弹拦截）。
    pub max_archive_bytes: u64,
    /// 单解压二进制体积硬上限（默认 256 MiB，测试可调小验炸弹拦截）。
    pub max_binary_bytes: u64,
    /// 仅本地测试用：允许 http 回环地址。
    pub allow_http_for_tests: bool,
}

impl OtaConfig {
    /// 官方默认配置（默认稳定版通道 `UpdateChannel::Stable`）。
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

    /// 设置更新通道。
    pub fn with_channel(mut self, channel: UpdateChannel) -> Self {
        self.channel = channel;
        self
    }
}

/// 自动豁免开关（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）：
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
    /// GitHub Release Tag（`vX.Y.Z` 或 `vX.Y.Z-rc.N`）。
    pub tag: String,
    /// 归档资产名。
    pub asset_name: String,
    /// 已通过绝对白名单校验的下载地址。
    pub download_url: String,
    /// 固定拼接的 `.sha256` sidecar 地址。
    pub checksum_url: String,
    /// Release 页面地址（供用户查阅变更摘要）。
    pub notes_url: Option<String>,
    /// Release 更新说明正文（来自 GitHub Release `body`，去空白后为空则为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    /// 是否 `.zip` 归档（Windows 为 true，Unix 为 false）。
    pub is_zip: bool,
    /// 是否为预发布版本（GitHub 标记为 `prerelease` 或版本号含预发布段）。
    #[serde(default)]
    pub is_prerelease: bool,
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

/// `<data-dir>/update/manifest.json`（最后原子写入作为提交标记，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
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
    /// Release 更新说明正文（从 `ReleaseOffer` 透传，供已就绪态展示更新内容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    /// Release 页面地址（从 `ReleaseOffer` 透传）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_url: Option<String>,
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

/// 端到端 OTA 状态机（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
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
    /// 手动检查防重入（见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）：处于 `Downloading` 或 `Ready` 时不开启并发下载。
    pub fn is_busy_or_ready(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Ready(_)
        )
    }
}

/// 启动崩溃对账结果（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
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

/// 构建纯 Rust `rustls-graviola` HTTPS 客户端（零 C 编译，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节），遵循 `~/.zenpie/config/network.toml`。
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
    let resolved = network_cfg.resolve_for_scope(crate::proxy::ProxyScope::OtaUpdate);
    let (builder, _) = crate::proxy::try_apply_proxy_to_reqwest(builder, &resolved)
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    builder
        .build()
        .map_err(|e| OtaError::Http(brief(&e.to_string())))
}

/// 截断错误到首行最多 160 字符（防止撑爆界面提示）。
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

/// 下载地址绝对白名单校验（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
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

/// OTA Release 检查默认 Fresh TTL：6 小时（docs/architecture/09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
pub const OTA_CACHE_FRESH_TTL_SECS: u64 = 6 * 3600;
/// OTA 缓存结构版本（`2`：按更新通道 `Stable` / `Prerelease` 隔离缓存）。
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
    if let Ok(bytes) = serde_json::to_vec(cache) {
        let _ = crate::atomic_write(cache_path, &bytes);
    }
}

/// 检查最新版本（只读 HTTPS，零遥测，见 docs/architecture/04-cicd-ota.md 的「发版规则」一节）。
///
/// - `UpdateChannel::Stable`：只查询 `/releases/latest`，绝不推送预发布版本；
/// - `UpdateChannel::Prerelease`：查询 `/releases?per_page=20`，在正式版与预发布版中选择最高可用版本。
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

/// 带本地持久化缓存（Fresh TTL 6 小时 + `ETag` / `If-None-Match` + 按通道隔离 + 离线回落）的版本检查（docs/architecture/09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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
        Err(_) if has_cached => return parse_cached_offer(&cache, cfg, &current),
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
        if has_cached {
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
