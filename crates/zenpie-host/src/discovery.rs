//! 插件索引自发现、更新检查与安全更新（05-plugin-discovery-update.md）。
//!
//! ```text
//! sources.toml ──fetch_index (ETag / 304 / 离线回落缓存)──▶ RegistryIndex
//!      │                                                         │
//!      │                     ┌───────────── discover()：NewInRegistry（只展示，绝不自动安装）
//!      │                     └───────────── check_updates()：按「最初安装来源」比对，防跨源劫持
//!      ▼
//! stage()：URL 白名单 → 流式下载（≤ 64 MiB）→ 包 SHA-256 == 索引 → 安全解包 → 核对 id/version/repository
//!          → Stage 0 解析新清单 + 联合 SHA-256 → UpdateDiff（权限扩张 / 升格 rust-dylib 需逐个确认）
//! apply()：旧版运行文件（保留 data/）移入 .rollback/<id>/<旧版本>/ → 新版就位 → 写安装记录
//! rollback()：还原最近一份快照（data/ 原样保留）
//! ```
//!
//! 双宿主共用：`zenpied`（网关槽位）与 `zenpie-agent`（`skills` / `agent`）都调用这里。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::watch;

use crate::package::{self, MAX_ARCHIVE_BYTES, PackageError};
use crate::{Capabilities, CapabilityDelta, HostPolicy, Manifest, PluginKind, Version, digest_dir};

/// 官方索引源 id。
pub const OFFICIAL_SOURCE_ID: &str = "official";
/// 官方插件仓。
pub const OFFICIAL_REPOSITORY: &str = "https://github.com/ZenAppDev/zenpie-plugins";
/// 官方索引地址。
pub const OFFICIAL_INDEX_URL: &str =
    "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json";
/// 索引缓存默认 Fresh TTL：30 分钟（11-persistence-and-caching.md §4.2）。
pub const DEFAULT_FRESH_TTL_SECS: u64 = 30 * 60;
/// SWR 后台索引同步请求总超时：10 秒（11-persistence-and-caching.md §4.1）。
pub const SWR_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
/// 内容寻址插件归档缓存容量上限：256 MiB（11-persistence-and-caching.md §4.2）。
pub const DEFAULT_PACKAGE_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// 内容寻址归档优先淘汰未访问窗口：14 天（11-persistence-and-caching.md §4.2）。
pub const DEFAULT_PACKAGE_CACHE_STALE_SECS: u64 = 14 * 86_400;
/// 待用户确认的暂存包元数据默认保留 TTL：24 小时（11-persistence-and-caching.md §3.2）。
pub const STAGED_TTL_SECS: u64 = 24 * 3600;

/// 自发现与更新失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DiscoveryError {
    /// 网络。
    #[error("网络请求失败：{0}")]
    Http(String),
    /// 限流（403 / 429），附可重试时间（Unix 秒）。
    #[error("索引源限流（HTTP {status}），请稍后再试")]
    RateLimited {
        /// 状态码。
        status: u16,
        /// `X-RateLimit-Reset`。
        reset_at: Option<u64>,
    },
    /// 索引格式。
    #[error("索引格式错误：{0}")]
    Index(String),
    /// 下载地址不在来源仓库的 Release 下。
    #[error("下载地址不可信：{0}")]
    UntrustedUrl(String),
    /// 归档 SHA-256 与索引不一致。
    #[error("归档 SHA-256 不一致：索引 {expected}，实际 {actual}")]
    PackageDigest {
        /// 索引声明。
        expected: String,
        /// 实际。
        actual: String,
    },
    /// 包内清单与索引不一致。
    #[error("包内清单与索引不一致：{0}")]
    Mismatch(String),
    /// 解包。
    #[error(transparent)]
    Package(#[from] PackageError),
    /// 用户确认的摘要与暂存的不一致（TOCTOU）。
    #[error("确认的摘要 {confirmed} 与暂存包 {staged} 不一致，请重新查看更新")]
    ConfirmMismatch {
        /// 用户确认的。
        confirmed: String,
        /// 暂存的。
        staged: String,
    },
    /// 状态冲突（没有可回退的快照、插件不存在等）。
    #[error("{0}")]
    State(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

/// 检查来自管理请求或索引的插件标识，供构造本地路径前调用。
pub fn check_plugin_id(id: &str) -> Result<(), DiscoveryError> {
    if crate::manifest::valid_id(id) {
        Ok(())
    } else {
        Err(DiscoveryError::Index(format!("无效的插件 id {id:?}")))
    }
}

fn io(e: impl std::fmt::Display) -> DiscoveryError {
    DiscoveryError::Io(e.to_string())
}

// ------------------------------------------------------------------ 订阅源

/// 一个索引订阅源（`<data>/plugin-sources.toml`，§3.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 来源仓库（下载地址必须落在其 Release 下）。
    pub repository: String,
    /// `registry.json` 地址。
    pub index_url: String,
    /// 是否启用。
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// 订阅源清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    /// 格式版本。
    pub schema_version: u32,
    /// 源列表。
    #[serde(default)]
    pub sources: Vec<Source>,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: vec![Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "ZenPie Official Plugins".into(),
                repository: OFFICIAL_REPOSITORY.into(),
                index_url: OFFICIAL_INDEX_URL.into(),
                enabled: true,
            }],
        }
    }
}

impl Sources {
    /// 读取；文件不存在时返回仅含官方源的默认清单。
    pub fn load(path: &Path) -> Result<Self, DiscoveryError> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml_edit::de::from_str(&t).map_err(|e| DiscoveryError::Index(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(io(e)),
        }
    }

    /// 原子写回。
    pub fn save(&self, path: &Path) -> Result<(), DiscoveryError> {
        let text = toml_edit::ser::to_string_pretty(self).map_err(io)?;
        zenpie_x::atomic_write(path, text.as_bytes()).map_err(io)
    }

    /// 按 id 查找。
    pub fn get(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }
}

// ------------------------------------------------------------------ 索引

/// 索引条目的槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotDecl {
    /// 槽位。
    pub slot: String,
    /// 基数。
    pub cardinality: String,
}

/// `registry.json` 的一个条目（§2.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    /// id。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 简介。
    #[serde(default)]
    pub description: String,
    /// 许可证。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 仓库内路径。
    pub path: String,
    /// 版本。
    pub version: String,
    /// Release tag。
    pub tag: String,
    /// ABI 版本。
    pub abi_version: String,
    /// 声明式 UI 版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_version: Option<String>,
    /// 最低宿主版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_host_version: Option<String>,
    /// 形态。
    pub kind: PluginKind,
    /// 原生库目标。
    #[serde(default)]
    pub targets: Vec<String>,
    /// 槽位。
    #[serde(default)]
    pub slots: Vec<SlotDecl>,
    /// 下载地址。
    pub download_url: String,
    /// 归档 SHA-256。
    pub sha256: String,
    /// 发布时间。
    #[serde(default)]
    pub published_at: String,
    /// 一句话变更。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 变更链接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog_url: Option<String>,
    /// 弃用提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<serde_json::Value>,
}

/// `registry.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryIndex {
    /// 格式版本。
    pub schema_version: u32,
    /// 仓库。
    pub repository: String,
    /// 修订号。
    #[serde(default)]
    pub revision: u64,
    /// 更新时间。
    #[serde(default)]
    pub updated_at: String,
    /// 插件。
    #[serde(default)]
    pub plugins: Vec<RegistryEntry>,
}

impl RegistryIndex {
    /// 解析并做基本校验：schema、仓库与订阅源一致、id 唯一。
    pub fn parse(bytes: &[u8], source: &Source) -> Result<Self, DiscoveryError> {
        let index: Self =
            serde_json::from_slice(bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
        if index.schema_version != 1 {
            return Err(DiscoveryError::Index(format!(
                "schema_version {} 不受支持",
                index.schema_version
            )));
        }
        if index.repository.trim_end_matches('/') != source.repository.trim_end_matches('/') {
            return Err(DiscoveryError::Index(format!(
                "索引声明的仓库 {} 与订阅源 {} 不一致",
                index.repository, source.repository
            )));
        }
        let mut ids = BTreeSet::new();
        for p in &index.plugins {
            check_plugin_id(&p.id)?;
            if !ids.insert(p.id.as_str()) {
                return Err(DiscoveryError::Index(format!("索引中 id {} 重复", p.id)));
            }
        }
        Ok(index)
    }

    /// 按 id 查找。
    pub fn get(&self, id: &str) -> Option<&RegistryEntry> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

/// 一次拉取的结果来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FetchOutcome {
    /// 拉到了新正文。
    Fetched,
    /// 304，复用缓存并刷新时间戳。
    NotModified,
    /// Fresh TTL 内直接命中本地缓存，零网络请求。
    Cached,
    /// 网络不可用或限流，回落到缓存。
    Offline,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct IndexCache {
    etag: Option<String>,
    body: String,
    #[serde(default)]
    revision: u64,
    fetched_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate_limit_until: Option<u64>,
    /// 历史兼容字段（旧版混在缓存里；新版已迁往 `state/discovery-seen.json`）。
    #[serde(default)]
    last_seen_ids: Vec<String>,
}

fn now_secs() -> u64 {
    zenpie_x::now_unix_secs()
}

fn cache_path(cache_dir: &Path, source: &str) -> PathBuf {
    cache_dir.join("discovery").join(format!("{source}.json"))
}

fn load_cache(cache_dir: &Path, source: &str) -> IndexCache {
    // 损坏缓存静默删除重建（11 规范 §6.2）
    zenpie_x::load_cache_json(&cache_path(cache_dir, source)).unwrap_or_default()
}

fn save_cache(cache_dir: &Path, source: &str, c: &IndexCache) -> Result<(), DiscoveryError> {
    zenpie_x::atomic_write(
        &cache_path(cache_dir, source),
        &serde_json::to_vec(c).map_err(io)?,
    )
    .map_err(io)
}

/// 删除某个订阅源的索引缓存文件（删源即删，§4.2）。
pub fn remove_source_cache(cache_dir: &Path, source: &str) {
    let _ = zenpie_x::remove_if_exists(&cache_path(cache_dir, source));
}

/// 纯本地读取到的缓存索引快照（零外网请求）。
#[derive(Debug, Clone)]
pub struct CachedIndex {
    /// 索引。
    pub index: RegistryIndex,
    /// 上次成功拉取时间（Unix 秒）。
    pub fetched_at: u64,
    /// 是否超过 `fresh_ttl_secs` 需要后台 SWR 校验。
    pub stale: bool,
    /// 若上次遭遇限流，记录冷却截止时间（Unix 秒）。
    pub rate_limit_until: Option<u64>,
    /// 当前缓存 ETag。
    pub etag: Option<String>,
}

/// 纯本地读取某个源的索引缓存（严禁发起任何网络请求，11 规范 §4.1 / §4.3）。
///
/// 缓存不存在或解析/仓库校验失败时静默删除损坏缓存并返回 `None`。
pub fn read_cached_index(
    source: &Source,
    cache_dir: &Path,
    now: u64,
    fresh_ttl_secs: u64,
) -> Option<CachedIndex> {
    let cache = load_cache(cache_dir, &source.id);
    if cache.body.is_empty() {
        return None;
    }
    let Ok(index) = RegistryIndex::parse(cache.body.as_bytes(), source) else {
        remove_source_cache(cache_dir, &source.id);
        return None;
    };
    let stale = now.saturating_sub(cache.fetched_at) >= fresh_ttl_secs;
    Some(CachedIndex {
        index,
        fetched_at: cache.fetched_at,
        stale,
        rate_limit_until: cache.rate_limit_until,
        etag: cache.etag,
    })
}

/// 拉取结果。
#[derive(Debug, Clone)]
pub struct FetchedIndex {
    /// 索引。
    pub index: RegistryIndex,
    /// 来源。
    pub outcome: FetchOutcome,
    /// 上次成功拉取时间（Unix 秒）。
    pub fetched_at: u64,
    /// 若遭遇限流回落缓存，记录限流冷却截止时间。
    pub rate_limit_until: Option<u64>,
}

type FlightResult = Option<Result<FetchedIndex, String>>;
type FlightMap = Mutex<BTreeMap<String, watch::Receiver<FlightResult>>>;

/// 并发同源 Single-Flight + Fresh TTL + `ETag` 索引同步协调器（11-persistence-and-caching.md §4.1 / §4.3）。
///
/// 同一 `source_id` 同时最多只有 1 个在途 HTTP 请求；其他并发调用复用同一结果，杜绝重复打网。
#[derive(Debug, Default)]
pub struct IndexSyncCoordinator {
    in_flight: FlightMap,
}

struct InFlightGuard<'a> {
    map: &'a FlightMap,
    source_id: String,
    tx: Option<watch::Sender<FlightResult>>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.source_id);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(Err("索引同步任务被取消".into())));
        }
    }
}

impl IndexSyncCoordinator {
    /// 同步单个订阅源：
    /// - `!force` 且缓存未超过 `fresh_ttl_secs`：零网络请求，直接返回 `FetchOutcome::Cached`；
    /// - 否则按 `source.id` 进入 Single-Flight 合并，发 1 次带 `If-None-Match` 的条件请求；
    /// - `304` 原子刷新 `fetched_at`；`403`/`429` 记录 `rate_limit_until` 并优先回落本地缓存。
    pub async fn sync_source(
        &self,
        client: &reqwest::Client,
        source: &Source,
        cache_dir: &Path,
        now: u64,
        fresh_ttl_secs: u64,
        force: bool,
    ) -> Result<FetchedIndex, DiscoveryError> {
        if !force
            && let Some(cached) = read_cached_index(source, cache_dir, now, fresh_ttl_secs)
            && !cached.stale
        {
            return Ok(FetchedIndex {
                index: cached.index,
                outcome: FetchOutcome::Cached,
                fetched_at: cached.fetched_at,
                rate_limit_until: cached.rate_limit_until,
            });
        }

        // Single-Flight：同步代码块内决定角色并释放锁，确保 async future 满足 Send
        enum Flight {
            Follower(watch::Receiver<Option<Result<FetchedIndex, String>>>),
            Leader(watch::Sender<Option<Result<FetchedIndex, String>>>),
        }
        let flight = {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(rx) = map.get(&source.id) {
                Flight::Follower(rx.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(source.id.clone(), rx);
                Flight::Leader(tx)
            }
        };

        match flight {
            Flight::Leader(tx) => {
                let mut guard = InFlightGuard {
                    map: &self.in_flight,
                    source_id: source.id.clone(),
                    tx: Some(tx),
                };
                let res = fetch_index_inner(client, source, cache_dir, now, SWR_SYNC_TIMEOUT).await;
                let wire = match &res {
                    Ok(v) => Ok(v.clone()),
                    Err(e) => Err(e.to_string()),
                };
                if let Some(tx) = guard.tx.take() {
                    let _ = tx.send(Some(wire));
                }
                drop(guard);
                res
            }
            Flight::Follower(mut rx) => {
                let _ = rx.wait_for(Option::is_some).await;
                if let Some(result) = rx.borrow().clone() {
                    return result.map_err(DiscoveryError::Http);
                }
                fetch_index_inner(client, source, cache_dir, now, SWR_SYNC_TIMEOUT).await
            }
        }
    }
}

/// 拉取某个源的索引：带 `If-None-Match`；304 复用缓存并刷新时间戳；网络失败回落缓存（离线可用）。
pub async fn fetch_index(
    client: &reqwest::Client,
    source: &Source,
    cache_dir: &Path,
) -> Result<FetchedIndex, DiscoveryError> {
    fetch_index_inner(
        client,
        source,
        cache_dir,
        now_secs(),
        Duration::from_secs(30),
    )
    .await
}

async fn fetch_index_inner(
    client: &reqwest::Client,
    source: &Source,
    cache_dir: &Path,
    now: u64,
    timeout: Duration,
) -> Result<FetchedIndex, DiscoveryError> {
    let mut cache = load_cache(cache_dir, &source.id);
    // 若处于限流冷却期且本地已有缓存，直接离线回落避免继续撞击限流
    if let Some(until) = cache.rate_limit_until
        && now < until
        && !cache.body.is_empty()
        && let Ok(index) = RegistryIndex::parse(cache.body.as_bytes(), source)
    {
        return Ok(FetchedIndex {
            index,
            outcome: FetchOutcome::Offline,
            fetched_at: cache.fetched_at,
            rate_limit_until: Some(until),
        });
    }

    let mut req = client.get(&source.index_url).timeout(timeout);
    if let Some(etag) = cache.etag.as_deref().filter(|_| !cache.body.is_empty()) {
        req = req.header("if-none-match", etag);
    }
    let from_cache = |cache: &IndexCache, outcome| -> Result<FetchedIndex, DiscoveryError> {
        Ok(FetchedIndex {
            index: RegistryIndex::parse(cache.body.as_bytes(), source)?,
            outcome,
            fetched_at: cache.fetched_at,
            rate_limit_until: cache.rate_limit_until,
        })
    };
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) if !cache.body.is_empty() => {
            tracing::warn!(source = %source.id, "索引拉取失败，使用缓存：{e}");
            return from_cache(&cache, FetchOutcome::Offline);
        }
        Err(e) => return Err(DiscoveryError::Http(e.to_string())),
    };
    let status = resp.status().as_u16();
    if status == 304 && !cache.body.is_empty() {
        cache.fetched_at = now;
        cache.rate_limit_until = None;
        let _ = save_cache(cache_dir, &source.id, &cache);
        return from_cache(&cache, FetchOutcome::NotModified);
    }
    if status == 403 || status == 429 {
        let reset_at = resp
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .or_else(|| {
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|secs| now.saturating_add(secs))
            });
        let until = reset_at.unwrap_or_else(|| now.saturating_add(60));
        if !cache.body.is_empty() {
            cache.rate_limit_until = Some(until);
            let _ = save_cache(cache_dir, &source.id, &cache);
            if let Ok(fallback) = from_cache(&cache, FetchOutcome::Offline) {
                return Ok(fallback);
            }
        }
        return Err(DiscoveryError::RateLimited { status, reset_at });
    }
    if !(200..300).contains(&status) {
        if !cache.body.is_empty()
            && let Ok(fallback) = from_cache(&cache, FetchOutcome::Offline)
        {
            return Ok(fallback);
        }
        return Err(DiscoveryError::Http(format!(
            "{} 返回 {status}",
            source.index_url
        )));
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp
        .bytes()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    let index = RegistryIndex::parse(&body, source)?;
    cache.etag = etag;
    cache.body = String::from_utf8_lossy(&body).into_owned();
    cache.revision = index.revision;
    cache.fetched_at = now;
    cache.rate_limit_until = None;
    save_cache(cache_dir, &source.id, &cache)?;
    Ok(FetchedIndex {
        index,
        outcome: FetchOutcome::Fetched,
        fetched_at: cache.fetched_at,
        rate_limit_until: None,
    })
}

// ------------------------------------------------------------------ 已读基线（state/discovery-seen.json）

/// 独立于 `cache/` 的订阅源已读基线（11-persistence-and-caching.md §3.2）。
///
/// 清空 `cache/` 时不会丢失已浏览记录，避免老插件重新弹「新上架」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverySeen {
    /// 格式版本。
    #[serde(default = "seen_schema")]
    pub schema_version: u32,
    /// `source_id -> 已读 plugin_id 集合`。
    #[serde(default)]
    pub sources: BTreeMap<String, BTreeSet<String>>,
}

fn seen_schema() -> u32 {
    1
}

impl Default for DiscoverySeen {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: BTreeMap::new(),
        }
    }
}

fn seen_state_path(state_dir: &Path) -> PathBuf {
    state_dir.join("discovery-seen.json")
}

impl DiscoverySeen {
    /// 读取 `state/discovery-seen.json`；文件损坏时留证备份 `.corrupt.<ts>` 并回退默认值（§6.2）。
    pub fn load(state_dir: &Path) -> Self {
        let (seen, quarantined) =
            zenpie_x::load_json_or_quarantine::<Self>(&seen_state_path(state_dir));
        if let Some(backup) = quarantined {
            tracing::warn!(backup = %backup.display(), "discovery-seen.json 损坏，已备份并回退为空基线");
        }
        seen
    }

    /// 原子保存至 `state/discovery-seen.json`。
    pub fn save(&self, state_dir: &Path) -> Result<(), DiscoveryError> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io)?;
        zenpie_x::atomic_write(&seen_state_path(state_dir), &bytes).map_err(io)
    }
}

/// 读取某个源已经看过的插件 id（优先读 `state/discovery-seen.json`，并自动兼容旧缓存里的 `last_seen_ids`）。
pub fn last_seen_state(state_dir: &Path, cache_dir: &Path, source: &str) -> BTreeSet<String> {
    let mut all = DiscoverySeen::load(state_dir)
        .sources
        .remove(source)
        .unwrap_or_default();
    if all.is_empty() {
        let legacy = load_cache(cache_dir, source).last_seen_ids;
        all.extend(legacy);
    }
    all
}

/// 用户浏览过发现列表后在 `state/discovery-seen.json` 中标记为已读。
pub fn mark_seen_state(
    state_dir: &Path,
    source: &str,
    ids: &[String],
) -> Result<(), DiscoveryError> {
    let mut seen = DiscoverySeen::load(state_dir);
    seen.sources
        .entry(source.to_string())
        .or_default()
        .extend(ids.iter().cloned());
    seen.save(state_dir)
}

/// 兼容旧接口：从缓存目录读取某个源已经看过的插件 id。
pub fn last_seen(cache_dir: &Path, source: &str) -> BTreeSet<String> {
    load_cache(cache_dir, source)
        .last_seen_ids
        .into_iter()
        .collect()
}

/// 兼容旧接口：往缓存文件标记已读（新代码请使用 [`mark_seen_state`]）。
pub fn mark_seen(cache_dir: &Path, source: &str, ids: &[String]) -> Result<(), DiscoveryError> {
    let mut c = load_cache(cache_dir, source);
    let mut all: BTreeSet<String> = c.last_seen_ids.into_iter().collect();
    all.extend(ids.iter().cloned());
    c.last_seen_ids = all.into_iter().collect();
    save_cache(cache_dir, source, &c)
}

// ------------------------------------------------------------------ L2 更新比对快照缓存

/// 双宿主更新比对汇总快照（`cache/discovery/update-summary.json`，11 规范 §4.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSummaryCache {
    /// 格式版本。
    #[serde(default = "seen_schema")]
    pub schema_version: u32,
    /// 输入指纹：`sha256(已装版本集 + 各源 revision)`。
    pub fingerprint: String,
    /// 计算时间（Unix 秒）。
    pub computed_at: u64,
    /// 更新状态列表。
    #[serde(default)]
    pub updates: Vec<UpdateStatus>,
}

fn update_summary_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("discovery").join("update-summary.json")
}

impl UpdateSummaryCache {
    /// 计算输入指纹。
    pub fn fingerprint(
        installed: &BTreeMap<String, String>,
        revisions: &BTreeMap<String, u64>,
    ) -> String {
        let mut h = Sha256::new();
        for (id, ver) in installed {
            h.update(b"i:");
            h.update(id.as_bytes());
            h.update(b"=");
            h.update(ver.as_bytes());
            h.update(b"\n");
        }
        for (src, rev) in revisions {
            h.update(b"s:");
            h.update(src.as_bytes());
            h.update(b"=");
            h.update(rev.to_le_bytes());
            h.update(b"\n");
        }
        format!("{:x}", h.finalize())
    }

    /// 仅当输入指纹一致时命中快照；损坏静默删除。
    pub fn load_matching(cache_dir: &Path, fingerprint: &str) -> Option<Self> {
        let cached: Self = zenpie_x::load_cache_json(&update_summary_path(cache_dir))?;
        (cached.schema_version == 1 && cached.fingerprint == fingerprint).then_some(cached)
    }

    /// 原子写入。
    pub fn save(&self, cache_dir: &Path) -> Result<(), DiscoveryError> {
        let bytes = serde_json::to_vec(self).map_err(io)?;
        zenpie_x::atomic_write(&update_summary_path(cache_dir), &bytes).map_err(io)
    }
}

// ------------------------------------------------------------------ L3 内容寻址插件归档缓存

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PackageLruIndex {
    /// `sha256 -> (last_access_unix_secs, byte_len)`。
    #[serde(default)]
    entries: BTreeMap<String, (u64, u64)>,
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn package_file_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir
        .join("packages")
        .join(format!("{}.zenpie-plugin", sha256.to_ascii_lowercase()))
}

fn package_lru_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("packages").join(".lru.json")
}

/// 从内容寻址归档缓存读取并**强制复算 SHA-256**（11-persistence-and-caching.md §4.2，`E2E-PERSIST-005`）。
///
/// 若本地缓存文件被篡改或截断，立即静默删除并返回 `None`，由调用方回退重新下载校验。
pub fn package_cache_get(cache_dir: &Path, expected_sha256: &str) -> Option<Vec<u8>> {
    let sha = expected_sha256.to_ascii_lowercase();
    if !valid_sha256_hex(&sha) {
        return None;
    }
    let path = package_file_path(cache_dir, &sha);
    let bytes = std::fs::read(&path).ok()?;
    let actual = package::sha256_hex(&bytes);
    if actual != sha {
        tracing::warn!(sha = %sha, actual = %actual, "归档缓存 SHA-256 校验失败，已自动清理");
        let _ = zenpie_x::remove_if_exists(&path);
        let mut lru: PackageLruIndex =
            zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default();
        lru.entries.remove(&sha);
        if let Ok(b) = serde_json::to_vec(&lru) {
            let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
        }
        return None;
    }
    let mut lru: PackageLruIndex =
        zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default();
    lru.entries.insert(sha, (now_secs(), bytes.len() as u64));
    if let Ok(b) = serde_json::to_vec(&lru) {
        let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
    }
    Some(bytes)
}

/// 将已校验的插件归档写入内容寻址缓存并执行 LRU 淘汰（默认上限 256 MiB，优先淘汰 14 天未访问项）。
pub fn package_cache_put(
    cache_dir: &Path,
    expected_sha256: &str,
    bytes: &[u8],
    max_bytes: u64,
) -> Result<(), DiscoveryError> {
    let sha = expected_sha256.to_ascii_lowercase();
    if !valid_sha256_hex(&sha) {
        return Err(DiscoveryError::Index(format!(
            "无效的 SHA-256 摘要 {expected_sha256}"
        )));
    }
    let actual = package::sha256_hex(bytes);
    if actual != sha {
        return Err(DiscoveryError::PackageDigest {
            expected: sha,
            actual,
        });
    }
    let path = package_file_path(cache_dir, &sha);
    zenpie_x::atomic_write(&path, bytes).map_err(io)?;

    let now = now_secs();
    let mut lru: PackageLruIndex =
        zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default();
    lru.entries.insert(sha.clone(), (now, bytes.len() as u64));

    // 先清掉已经不存在的孤立条目
    lru.entries
        .retain(|k, _| package_file_path(cache_dir, k).is_file());

    // 1. 优先清理超过 14 天未访问的归档（不删刚刚写入的当前项）
    let stale_keys: Vec<String> = lru
        .entries
        .iter()
        .filter(|(k, (ts, _))| {
            *k != &sha && now.saturating_sub(*ts) > DEFAULT_PACKAGE_CACHE_STALE_SECS
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale_keys {
        let _ = zenpie_x::remove_if_exists(&package_file_path(cache_dir, &k));
        lru.entries.remove(&k);
    }

    // 2. 总容量仍超上限时按最久未访问淘汰
    let mut total: u64 = lru.entries.values().map(|(_, len)| *len).sum();
    if total > max_bytes {
        let mut victims: Vec<(u64, String, u64)> = lru
            .entries
            .iter()
            .filter(|(k, _)| *k != &sha)
            .map(|(k, (ts, len))| (*ts, k.clone(), *len))
            .collect();
        victims.sort_by_key(|(ts, _, _)| *ts);
        for (_, k, len) in victims {
            if total <= max_bytes {
                break;
            }
            let _ = zenpie_x::remove_if_exists(&package_file_path(cache_dir, &k));
            lru.entries.remove(&k);
            total = total.saturating_sub(len);
        }
    }

    if let Ok(b) = serde_json::to_vec(&lru) {
        let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
    }
    Ok(())
}

/// 优先命中内容寻址归档缓存的下载入口：命中返回 `(bytes, true)`（零网络）；未命中或校验损坏自动回源下载并缓存。
pub async fn download_cached(
    client: &reqwest::Client,
    url: &str,
    expected_sha256: &str,
    cache_dir: &Path,
) -> Result<(Vec<u8>, bool), DiscoveryError> {
    if let Some(bytes) = package_cache_get(cache_dir, expected_sha256) {
        return Ok((bytes, true));
    }
    let bytes = download(client, url).await?;
    let actual = package::sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(DiscoveryError::PackageDigest {
            expected: expected_sha256.to_ascii_lowercase(),
            actual,
        });
    }
    let _ = package_cache_put(
        cache_dir,
        expected_sha256,
        &bytes,
        DEFAULT_PACKAGE_CACHE_MAX_BYTES,
    );
    Ok((bytes, false))
}

// ------------------------------------------------------------------ 暂存包元数据持久化（state/staged/<id>/）

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedMeta {
    schema_version: u32,
    created_at: u64,
    dir: PathBuf,
    diff: UpdateDiff,
    state: InstallState,
}

fn staged_meta_dir(state_dir: &Path, id: &str) -> PathBuf {
    state_dir.join("staged").join(id)
}

/// 将待确认的暂存预览元数据落盘到 `state/staged/<id>/meta.json`（支持跨重启继续确认，24h TTL）。
pub fn save_staged_meta(state_dir: &Path, staged: &Staged) -> Result<(), DiscoveryError> {
    check_plugin_id(&staged.manifest.id)?;
    let meta = StagedMeta {
        schema_version: 1,
        created_at: now_secs(),
        dir: staged.dir.clone(),
        diff: staged.diff.clone(),
        state: staged.state.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&meta).map_err(io)?;
    zenpie_x::atomic_write(
        &staged_meta_dir(state_dir, &staged.manifest.id).join("meta.json"),
        &bytes,
    )
    .map_err(io)
}

/// 删除 `state/staged/<id>/` 暂存元数据。
pub fn remove_staged_meta(state_dir: &Path, id: &str) {
    if check_plugin_id(id).is_err() {
        return;
    }
    let _ = std::fs::remove_dir_all(staged_meta_dir(state_dir, id));
}

/// 启动自检并恢复未过期（`< 24h`）且暂存目录仍完整的待确认包，过期或损坏的自动清理（11 规范 §3.2）。
pub fn load_valid_staged(state_dir: &Path, policy: &HostPolicy) -> BTreeMap<String, Staged> {
    let root = state_dir.join("staged");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return BTreeMap::new();
    };
    let now = now_secs();
    let mut out = BTreeMap::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let meta_path = dir.join("meta.json");
        let parsed: Option<StagedMeta> = std::fs::read(&meta_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let Some(meta) = parsed else {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        let expired = now.saturating_sub(meta.created_at) > STAGED_TTL_SECS;
        if expired || !meta.dir.is_dir() {
            if meta.dir.is_dir() {
                let _ = std::fs::remove_dir_all(&meta.dir);
            }
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        let manifest = std::fs::read_to_string(meta.dir.join("plugin.toml"))
            .ok()
            .and_then(|t| Manifest::parse(&t).ok())
            .filter(|m| m.validate(policy).is_ok());
        let Some(manifest) = manifest else {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        let id = manifest.id.clone();
        out.insert(
            id,
            Staged {
                dir: meta.dir,
                manifest,
                diff: meta.diff,
                state: meta.state,
            },
        );
    }
    out
}

// ------------------------------------------------------------------ 安装记录

/// 插件的安装来源（`<data>/plugin-state/<id>.json`，存放在插件目录之外，不影响联合摘要）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    /// 订阅源 id（`local_archive` / `dev_dir` 没有源）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// 来源仓库。
    pub repository: String,
    /// 安装的版本。
    pub installed_version: String,
    /// 安装的 tag。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_tag: Option<String>,
    /// 归档 SHA-256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_sha256: Option<String>,
    /// 联合 SHA-256。
    pub combined_sha256: String,
    /// 版本锁定。
    #[serde(default)]
    pub pinned: bool,
    /// `registry` / `local_archive` / `dev_dir`。
    pub origin_kind: String,
}

fn state_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("plugin-state").join(format!("{id}.json"))
}

impl InstallState {
    /// 读取。
    pub fn load(data_dir: &Path, id: &str) -> Option<Self> {
        check_plugin_id(id).ok()?;
        serde_json::from_slice(&std::fs::read(state_path(data_dir, id)).ok()?).ok()
    }

    /// 写入。
    pub fn save(&self, data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        zenpie_x::atomic_write(
            &state_path(data_dir, id),
            &serde_json::to_vec_pretty(self).map_err(io)?,
        )
        .map_err(io)
    }

    /// 删除安装记录（文件不存在时静默成功）。
    pub fn remove(data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        match std::fs::remove_file(state_path(data_dir, id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }

    /// 写进信任账本的来源串（`<repository>@<tag>`）。
    pub fn source_label(&self) -> String {
        match &self.installed_tag {
            Some(t) => format!("{}@{t}", self.repository),
            None => self.repository.clone(),
        }
    }
}

// ------------------------------------------------------------------ 发现与比对

/// 兼容性预判。
pub fn compatibility(
    entry: &RegistryEntry,
    host_version: Version,
    policy: &HostPolicy,
) -> Result<(), String> {
    if !crate::version_supported(&entry.abi_version, crate::SUPPORTED_ABI_VERSIONS) {
        return Err(format!(
            "需要 ABI {}，宿主支持 {}",
            entry.abi_version,
            crate::SUPPORTED_ABI_VERSIONS.join(" / ")
        ));
    }
    if let Some(min) = &entry.min_host_version {
        let need: Version = min
            .parse()
            .map_err(|_| format!("min_host_version {min} 不合法"))?;
        if need > host_version {
            return Err(format!("需要 ZenPie >= {min}"));
        }
    }
    if entry.kind == PluginKind::RustDylib {
        if !policy.allow_dylib_plugins {
            return Err("当前宿主策略不允许原生动态库插件".into());
        }
        let triple = current_target();
        if !entry.targets.iter().any(|t| t == triple || t == "*") {
            return Err(format!("未发布 {triple} 的原生库"));
        }
    }
    Ok(())
}

/// 当前平台 target triple（与发版矩阵一致）。
pub fn current_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", _) => "x86_64-apple-darwin",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", _) => "x86_64-pc-windows-msvc",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "x86_64-unknown-linux-gnu",
    }
}

/// 发现列表中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovered {
    /// 源。
    pub source_id: String,
    /// 条目。
    pub entry: RegistryEntry,
    /// 本机已安装。
    pub installed: bool,
    /// 新上架（未读且未安装）。
    pub new_in_registry: bool,
    /// 不兼容原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incompatible: Option<String>,
}

/// 新插件自发现（§4.1）：只产出列表，不做任何安装。
pub fn discover(
    source_id: &str,
    index: &RegistryIndex,
    installed: &BTreeSet<String>,
    last_seen: &BTreeSet<String>,
    host_version: Version,
    policy: &HostPolicy,
) -> Vec<Discovered> {
    index
        .plugins
        .iter()
        .map(|e| {
            let is_installed = installed.contains(&e.id);
            Discovered {
                source_id: source_id.to_string(),
                entry: e.clone(),
                installed: is_installed,
                new_in_registry: !is_installed
                    && !last_seen.contains(&e.id)
                    && e.deprecated.is_none(),
                incompatible: compatibility(e, host_version, policy).err(),
            }
        })
        .collect()
}

/// 已安装插件的更新状态（§4.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UpdateStatus {
    /// 已是最新。
    UpToDate {
        /// id。
        id: String,
        /// 版本。
        installed: String,
    },
    /// 有可用更新。
    UpdateAvailable {
        /// id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 变更摘要。
        summary: Option<String>,
        /// 变更链接。
        changelog_url: Option<String>,
    },
    /// 新版存在但不兼容。
    UpdateIncompatible {
        /// id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 原因。
        reason: String,
    },
    /// 已锁定版本。
    Pinned {
        /// id。
        id: String,
        /// 版本。
        installed: String,
    },
    /// 本地包或开发目录，不比对远端。
    LocalOnly {
        /// id。
        id: String,
    },
    /// 来源源已被删除或停用、或索引里已没有该插件。
    SourceUnavailable {
        /// id。
        id: String,
        /// 原因。
        reason: String,
    },
    /// 新版改变了槽位声明，拒绝自动更新。
    Rejected {
        /// id。
        id: String,
        /// 原因。
        reason: String,
    },
}

/// 比对一个已安装插件。**只认它最初安装的来源**：其他源出现同名 id 也不会被当作更新（防跨源劫持）。
pub fn check_update(
    manifest: &Manifest,
    state: Option<&InstallState>,
    indexes: &BTreeMap<String, RegistryIndex>,
    host_version: Version,
    policy: &HostPolicy,
) -> UpdateStatus {
    let id = manifest.id.clone();
    let Some(state) = state.filter(|s| s.origin_kind == "registry") else {
        return UpdateStatus::LocalOnly { id };
    };
    if state.pinned {
        return UpdateStatus::Pinned {
            id,
            installed: manifest.version.clone(),
        };
    }
    let Some(index) = state.source_id.as_ref().and_then(|s| indexes.get(s)) else {
        return UpdateStatus::SourceUnavailable {
            id,
            reason: "来源订阅源不可用".into(),
        };
    };
    let Some(entry) = index.get(&id) else {
        return UpdateStatus::SourceUnavailable {
            id,
            reason: "来源索引中已没有该插件".into(),
        };
    };
    let installed = manifest.version.clone();
    let (Ok(cur), Ok(latest)) = (
        installed.parse::<Version>(),
        entry.version.parse::<Version>(),
    ) else {
        return UpdateStatus::Rejected {
            id,
            reason: "版本号不是合法 SemVer".into(),
        };
    };
    if latest <= cur {
        return UpdateStatus::UpToDate { id, installed };
    }
    let current_slots: Vec<(String, String)> = manifest
        .modules
        .iter()
        .map(|m| {
            (
                m.slot.as_str().to_string(),
                format!("{:?}", m.cardinality).to_lowercase(),
            )
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let new_slots: Vec<(String, String)> = entry
        .slots
        .iter()
        .map(|s| (s.slot.clone(), s.cardinality.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !new_slots.is_empty() && new_slots != current_slots {
        return UpdateStatus::Rejected {
            id,
            reason: "slot_changed".into(),
        };
    }
    match compatibility(entry, host_version, policy) {
        Ok(()) => UpdateStatus::UpdateAvailable {
            id,
            installed,
            latest: entry.version.clone(),
            summary: entry.summary.clone(),
            changelog_url: entry.changelog_url.clone(),
        },
        Err(reason) => UpdateStatus::UpdateIncompatible {
            id,
            installed,
            latest: entry.version.clone(),
            reason,
        },
    }
}

// ------------------------------------------------------------------ 暂存、Diff、应用与回滚

/// 下载地址白名单（§5.1）：必须是 `<repository>/releases/download/<tag>/<file>.zenpie-plugin`，
/// 且不含 `? # \ %`、空段、`.` 或 `..`。
pub fn validate_download_url(repository: &str, tag: &str, url: &str) -> Result<(), DiscoveryError> {
    let bad = |why: &str| DiscoveryError::UntrustedUrl(format!("{url}：{why}"));
    if url.contains(['?', '#', '\\', '%']) {
        return Err(bad("包含 ? # \\ % 等字符"));
    }
    let prefix = format!(
        "{}/releases/download/{tag}/",
        repository.trim_end_matches('/')
    );
    let file = url
        .strip_prefix(&prefix)
        .ok_or_else(|| bad("不在来源仓库对应 tag 的 Release 下"))?;
    if file.is_empty()
        || file.contains('/')
        || file == "."
        || file == ".."
        || !file.ends_with(".zenpie-plugin")
    {
        return Err(bad("文件名不合法"));
    }
    let after_scheme = url.split_once("://").map_or(url, |(_, r)| r);
    if after_scheme
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(bad("路径段不合法"));
    }
    Ok(())
}

/// 版本与权限 Diff（原生确认对话框展示的内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateDiff {
    /// id。
    pub id: String,
    /// 来源仓库。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧联合摘要。
    pub old_combined_sha256: Option<String>,
    /// 新联合摘要（确认时必须回传）。
    pub new_combined_sha256: String,
    /// 归档摘要。
    pub package_sha256: String,
    /// 新增权限（首次安装即全部权限）。
    pub added: CapabilityDelta,
    /// 新版完整权限。
    pub capabilities: Capabilities,
    /// 形态。
    pub kind: PluginKind,
    /// 升格为原生动态库。
    pub kind_escalated: bool,
    /// 需要逐个独立确认（权限扩张或升格），不得纳入批量放行。
    pub requires_individual_confirmation: bool,
}

/// 暂存好的一个包。
#[derive(Debug, Clone)]
pub struct Staged {
    /// 暂存目录。
    pub dir: PathBuf,
    /// 新清单。
    pub manifest: Manifest,
    /// Diff。
    pub diff: UpdateDiff,
    /// 安装记录（应用时写入）。
    pub state: InstallState,
}

/// 下载归档（流式计数，超过上限即中止）。
pub async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, DiscoveryError> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DiscoveryError::Http(format!(
            "{url} 返回 {}",
            resp.status().as_u16()
        )));
    }
    let mut out = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
            .await
            .map_err(|_| DiscoveryError::Http("下载 30 秒无进展".into()))?
            .map_err(|e| DiscoveryError::Http(e.to_string()))?;
        let Some(chunk) = chunk else { break };
        if out.len() as u64 + chunk.len() as u64 > MAX_ARCHIVE_BYTES {
            return Err(DiscoveryError::Package(PackageError::TooLarge(format!(
                "归档超过 {} MiB",
                MAX_ARCHIVE_BYTES >> 20
            ))));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// 校验归档、解包到 `<plugins>/.staging/<id>-<sha8>/` 并生成 Diff。Stage 0：全程不执行插件代码。
#[allow(clippy::too_many_arguments)]
pub fn stage_archive(
    archive: &[u8],
    entry: &RegistryEntry,
    source: &Source,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    check_plugin_id(&entry.id)?;
    validate_download_url(&source.repository, &entry.tag, &entry.download_url)?;
    let actual = package::sha256_hex(archive);
    if actual != entry.sha256 {
        return Err(DiscoveryError::PackageDigest {
            expected: entry.sha256.clone(),
            actual,
        });
    }
    let dir = plugins_dir
        .join(".staging")
        .join(format!("{}-{}", entry.id, &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(archive, &dir, policy)?;
    let m = unpacked.manifest;
    if m.id != entry.id || m.version != entry.version {
        return Err(DiscoveryError::Mismatch(format!(
            "包内为 {} {}，索引为 {} {}",
            m.id, m.version, entry.id, entry.version
        )));
    }
    if m.repository.trim_end_matches('/') != source.repository.trim_end_matches('/') {
        return Err(DiscoveryError::Mismatch(format!(
            "包内 repository {} 与来源 {} 不一致",
            m.repository, source.repository
        )));
    }
    let combined = digest_dir(&dir, &m).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    let (from_version, old_sha, added, kind_escalated) = match current {
        Some((old, old_sha)) => (
            Some(old.version.clone()),
            Some(old_sha.to_string()),
            CapabilityDelta::added(&old.capabilities, &m.capabilities),
            !old.kind.is_dylib() && m.kind.is_dylib(),
        ),
        None => (
            None,
            None,
            CapabilityDelta::added(&Capabilities::default(), &m.capabilities),
            m.kind.is_dylib(),
        ),
    };
    let diff = UpdateDiff {
        id: m.id.clone(),
        repository: source.repository.clone(),
        from_version,
        to_version: m.version.clone(),
        old_combined_sha256: old_sha,
        new_combined_sha256: combined.clone(),
        package_sha256: actual.clone(),
        requires_individual_confirmation: !added.is_empty() || kind_escalated,
        added,
        capabilities: m.capabilities.clone(),
        kind: m.kind,
        kind_escalated,
    };
    let state = InstallState {
        source_id: Some(source.id.clone()),
        repository: source.repository.clone(),
        installed_version: m.version.clone(),
        installed_tag: Some(entry.tag.clone()),
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "registry".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

/// 从本地开发目录暂存插件（`zenpied plugins install --dev <dir>`）：
/// 先走 `package::pack` + `package::unpack` 复用全部 Stage 0 安全校验（拒软链、路径穿越与大小上限），
/// 再计算联合摘要与权限 Diff；应用后记为 `origin_kind = "dev_dir"`（不参与远端索引更新）。
pub fn stage_dir(
    src_dir: &Path,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    let (archive, actual) = package::pack(src_dir)?;
    let stage_id = src_dir
        .join("plugin.toml")
        .exists()
        .then(|| std::fs::read_to_string(src_dir.join("plugin.toml")).ok())
        .flatten()
        .and_then(|t| Manifest::parse(&t).ok())
        .map(|m| m.id)
        .ok_or_else(|| DiscoveryError::State("本地目录缺少合法的 plugin.toml".into()))?;
    check_plugin_id(&stage_id)?;
    let dir = plugins_dir
        .join(".staging")
        .join(format!("{stage_id}-dev-{}", &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(&archive, &dir, policy)?;
    let m = unpacked.manifest;
    let combined = digest_dir(&dir, &m).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    let (from_version, old_sha, added, kind_escalated) = match current {
        Some((old, old_sha)) => (
            Some(old.version.clone()),
            Some(old_sha.to_string()),
            CapabilityDelta::added(&old.capabilities, &m.capabilities),
            !old.kind.is_dylib() && m.kind.is_dylib(),
        ),
        None => (
            None,
            None,
            CapabilityDelta::added(&Capabilities::default(), &m.capabilities),
            m.kind.is_dylib(),
        ),
    };
    let diff = UpdateDiff {
        id: m.id.clone(),
        repository: m.repository.clone(),
        from_version,
        to_version: m.version.clone(),
        old_combined_sha256: old_sha,
        new_combined_sha256: combined.clone(),
        package_sha256: actual.clone(),
        requires_individual_confirmation: !added.is_empty() || kind_escalated,
        added,
        capabilities: m.capabilities.clone(),
        kind: m.kind,
        kind_escalated,
    };
    let state = InstallState {
        source_id: None,
        repository: m.repository.clone(),
        installed_version: m.version.clone(),
        installed_tag: None,
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "dev_dir".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

#[derive(Debug, Deserialize)]
struct StandaloneRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<StandaloneAsset>,
}

#[derive(Debug, Deserialize)]
struct StandaloneAsset {
    name: String,
    browser_download_url: String,
}

/// 解析无 `registry.json` 的社区单插件仓库最新 GitHub Release（`E2E-DISCOVERY-003`）。
///
/// 返回 `(tag, package_download_url, expected_package_sha256)`；严格校验 `.zenpie-plugin` 资产与
/// 同名 `.sha256` sidecar 均位于 `<repository>/releases/download/<tag>/` 下。
pub async fn resolve_standalone_release(
    client: &reqwest::Client,
    repository: &str,
    release_api_url: Option<&str>,
) -> Result<(String, String, String), DiscoveryError> {
    let repo = repository.trim_end_matches('/');
    let api_url = match release_api_url {
        Some(u) => u.to_string(),
        None => {
            let path = repo.strip_prefix("https://github.com/").ok_or_else(|| {
                DiscoveryError::UntrustedUrl(format!(
                    "无法从 {repo} 推导 GitHub Releases API 地址，请提供标准 GitHub 仓库地址"
                ))
            })?;
            format!("https://api.github.com/repos/{path}/releases/latest")
        }
    };
    let resp = client
        .get(&api_url)
        .header("accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DiscoveryError::Http(format!(
            "{api_url} 返回 {}",
            resp.status().as_u16()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    let rel: StandaloneRelease =
        serde_json::from_slice(&bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    let pkg = rel
        .assets
        .iter()
        .find(|a| a.name.ends_with(".zenpie-plugin"))
        .ok_or_else(|| DiscoveryError::Index("Release 缺少 .zenpie-plugin 资产".into()))?;
    let sha_name = format!("{}.sha256", pkg.name);
    let sha_asset = rel
        .assets
        .iter()
        .find(|a| a.name == sha_name)
        .ok_or_else(|| DiscoveryError::Index(format!("Release 缺少 {sha_name} 校验文件")))?;
    validate_download_url(repo, &rel.tag_name, &pkg.browser_download_url)?;

    let sha_bytes = download(client, &sha_asset.browser_download_url).await?;
    let sha_text = String::from_utf8_lossy(&sha_bytes);
    let expected = sha_text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DiscoveryError::Index(format!(
            "{sha_name} 不是合法的 64 位 SHA-256 摘要"
        )));
    }
    Ok((rel.tag_name, pkg.browser_download_url.clone(), expected))
}

/// 校验并暂存来自社区单插件仓库 Release 的归档包（Stage 0 全程不执行插件代码）。
pub fn stage_standalone_archive(
    archive: &[u8],
    repository: &str,
    tag: &str,
    expected_sha256: &str,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    let actual = package::sha256_hex(archive);
    if actual != expected_sha256 {
        return Err(DiscoveryError::PackageDigest {
            expected: expected_sha256.to_string(),
            actual,
        });
    }
    let dir = plugins_dir
        .join(".staging")
        .join(format!("repo-{}", &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(archive, &dir, policy)?;
    let m = unpacked.manifest;
    check_plugin_id(&m.id)?;
    if m.repository.trim_end_matches('/') != repository.trim_end_matches('/') {
        return Err(DiscoveryError::Mismatch(format!(
            "包内 repository {} 与仓库地址 {} 不一致",
            m.repository, repository
        )));
    }
    let combined = digest_dir(&dir, &m).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    let (from_version, old_sha, added, kind_escalated) = match current {
        Some((old, old_sha)) => (
            Some(old.version.clone()),
            Some(old_sha.to_string()),
            CapabilityDelta::added(&old.capabilities, &m.capabilities),
            !old.kind.is_dylib() && m.kind.is_dylib(),
        ),
        None => (
            None,
            None,
            CapabilityDelta::added(&Capabilities::default(), &m.capabilities),
            m.kind.is_dylib(),
        ),
    };
    let diff = UpdateDiff {
        id: m.id.clone(),
        repository: repository.trim_end_matches('/').to_string(),
        from_version,
        to_version: m.version.clone(),
        old_combined_sha256: old_sha,
        new_combined_sha256: combined.clone(),
        package_sha256: actual.clone(),
        requires_individual_confirmation: !added.is_empty() || kind_escalated,
        added,
        capabilities: m.capabilities.clone(),
        kind: m.kind,
        kind_escalated,
    };
    let state = InstallState {
        source_id: None,
        repository: repository.trim_end_matches('/').to_string(),
        installed_version: m.version.clone(),
        installed_tag: Some(tag.to_string()),
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "repo_release".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

fn rollback_root(plugins_dir: &Path, id: &str) -> PathBuf {
    plugins_dir.join(".rollback").join(id)
}

/// 把 `src` 下除 `data/` 外的全部条目移动到 `dst`。
fn move_runtime_files(src: &Path, dst: &Path) -> Result<(), DiscoveryError> {
    std::fs::create_dir_all(dst).map_err(io)?;
    for e in std::fs::read_dir(src).map_err(io)? {
        let e = e.map_err(io)?;
        if e.file_name() == "data" {
            continue;
        }
        std::fs::rename(e.path(), dst.join(e.file_name())).map_err(io)?;
    }
    Ok(())
}

/// 应用暂存包（用户已确认 `confirmed_sha256`）：旧版移入回退快照、新版就位、保留 `data/`、写安装记录。
/// 任一步失败自动还原旧版。返回上一份安装记录（供调用方回滚信任账本）。
pub fn apply(
    plugins_dir: &Path,
    data_dir: &Path,
    staged: &Staged,
    confirmed_sha256: &str,
) -> Result<Option<InstallState>, DiscoveryError> {
    if staged.diff.new_combined_sha256 != confirmed_sha256 {
        return Err(DiscoveryError::ConfirmMismatch {
            confirmed: confirmed_sha256.into(),
            staged: staged.diff.new_combined_sha256.clone(),
        });
    }
    // 暂存目录在确认后仍要复核，防止暂存期间被篡改
    let recheck =
        digest_dir(&staged.dir, &staged.manifest).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    if recheck != confirmed_sha256 {
        return Err(DiscoveryError::ConfirmMismatch {
            confirmed: confirmed_sha256.into(),
            staged: recheck,
        });
    }
    let id = &staged.manifest.id;
    check_plugin_id(id)?;
    let target = plugins_dir.join(id);
    let previous = InstallState::load(data_dir, id);
    let mut snapshot = None;
    if target.join("plugin.toml").is_file() {
        let old_version =
            Manifest::parse(&std::fs::read_to_string(target.join("plugin.toml")).map_err(io)?)
                .map(|m| m.version)
                .unwrap_or_else(|_| "unknown".into());
        if !old_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'+'))
            || !old_version.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(DiscoveryError::State(format!(
                "无法为版本 {old_version:?} 建立快照"
            )));
        }
        let root = rollback_root(plugins_dir, id);
        // 只保留最近 1 个回退点
        if root.exists() {
            std::fs::remove_dir_all(&root).map_err(io)?;
        }
        let snap = root.join(&old_version);
        move_runtime_files(&target, &snap)?;
        if let Some(prev) = &previous {
            zenpie_x::atomic_write(
                &root.join("state.json"),
                &serde_json::to_vec(prev).map_err(io)?,
            )
            .map_err(io)?;
        }
        snapshot = Some(snap);
    }
    std::fs::create_dir_all(&target).map_err(io)?;
    if let Err(e) = move_runtime_files(&staged.dir, &target) {
        // 失败：清掉半成品，还原旧版
        for entry in std::fs::read_dir(&target).into_iter().flatten().flatten() {
            if entry.file_name() != "data" {
                let p = entry.path();
                let _ = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
            }
        }
        if let Some(snap) = &snapshot {
            let _ = move_runtime_files(snap, &target);
        }
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&staged.dir);
    staged.state.save(data_dir, id)?;
    Ok(previous)
}

/// 回退到最近一份快照。返回回退到的版本与当时的安装记录。
pub fn rollback(
    plugins_dir: &Path,
    data_dir: &Path,
    id: &str,
) -> Result<(String, Option<InstallState>), DiscoveryError> {
    check_plugin_id(id)?;
    let root = rollback_root(plugins_dir, id);
    let snap = std::fs::read_dir(&root)
        .map_err(|_| DiscoveryError::State(format!("插件 {id} 没有可回退的快照")))?
        .flatten()
        .find(|e| e.path().is_dir())
        .ok_or_else(|| DiscoveryError::State(format!("插件 {id} 没有可回退的快照")))?;
    let version = snap.file_name().to_string_lossy().into_owned();
    let target = plugins_dir.join(id);
    // 当前版本整体丢弃（data/ 保留）
    for e in std::fs::read_dir(&target).map_err(io)?.flatten() {
        if e.file_name() != "data" {
            let p = e.path();
            if p.is_dir() {
                std::fs::remove_dir_all(&p).map_err(io)?;
            } else {
                std::fs::remove_file(&p).map_err(io)?;
            }
        }
    }
    move_runtime_files(&snap.path(), &target)?;
    let prev: Option<InstallState> = std::fs::read(root.join("state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(p) = &prev {
        p.save(data_dir, id)?;
    }
    std::fs::remove_dir_all(&root).map_err(io)?;
    Ok((version, prev))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, version: &str) -> RegistryEntry {
        RegistryEntry {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            license: None,
            path: format!("core/{id}"),
            version: version.into(),
            tag: format!("{id}-v{version}"),
            abi_version: "0.1".into(),
            decl_version: None,
            min_host_version: None,
            kind: PluginKind::Wasm,
            targets: vec!["*".into()],
            slots: vec![SlotDecl {
                slot: "observer".into(),
                cardinality: "multi".into(),
            }],
            download_url: format!(
                "{OFFICIAL_REPOSITORY}/releases/download/{id}-v{version}/{id}-{version}.zenpie-plugin"
            ),
            sha256: "0".repeat(64),
            published_at: String::new(),
            summary: None,
            changelog_url: None,
            deprecated: None,
        }
    }

    #[test]
    fn download_url_whitelist() {
        let r = OFFICIAL_REPOSITORY;
        let ok = format!("{r}/releases/download/x-v1.0.0/x-1.0.0.zenpie-plugin");
        validate_download_url(r, "x-v1.0.0", &ok).expect("ok");
        for bad in [
            format!("{r}/releases/download/other/x.zenpie-plugin"),
            "https://evil.com/ZenAppDev/zenpie-plugins/releases/download/x-v1.0.0/x.zenpie-plugin"
                .to_string(),
            format!("{ok}?raw=1"),
            format!("{r}/releases/download/x-v1.0.0/../x.zenpie-plugin"),
            format!("{r}/releases/download/x-v1.0.0/%2e%2e.zenpie-plugin"),
            format!("{r}/releases/download/x-v1.0.0/x.tar.gz"),
        ] {
            assert!(validate_download_url(r, "x-v1.0.0", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn compatibility_and_discovery() {
        let v = Version::new(0, 1, 0);
        let p = HostPolicy::default();
        let mut e = entry("a", "1.0.0");
        assert!(compatibility(&e, v, &p).is_ok());
        e.min_host_version = Some("0.2.0".into());
        assert!(compatibility(&e, v, &p).expect_err("old").contains("0.2.0"));
        e.min_host_version = None;
        e.kind = PluginKind::RustDylib;
        e.targets = vec!["nope".into()];
        assert!(compatibility(&e, v, &p).is_err());
        assert!(
            compatibility(&e, v, &HostPolicy::headless())
                .expect_err("dylib")
                .contains("动态库")
        );

        let index = RegistryIndex {
            schema_version: 1,
            repository: OFFICIAL_REPOSITORY.into(),
            revision: 2,
            updated_at: String::new(),
            plugins: vec![
                entry("a", "1.0.0"),
                entry("b", "1.0.0"),
                entry("c", "1.0.0"),
            ],
        };
        let installed: BTreeSet<String> = ["a".to_string()].into();
        let seen: BTreeSet<String> = ["b".to_string()].into();
        let d = discover("official", &index, &installed, &seen, v, &p);
        let new: Vec<&str> = d
            .iter()
            .filter(|x| x.new_in_registry)
            .map(|x| x.entry.id.as_str())
            .collect();
        assert_eq!(new, ["c"]);
    }

    #[test]
    fn index_rejects_foreign_repository_and_duplicates() {
        let src = Sources::default().sources[0].clone();
        let good = serde_json::json!({"schema_version": 1, "repository": OFFICIAL_REPOSITORY, "plugins": [entry("aa", "1.0.0")]});
        RegistryIndex::parse(&serde_json::to_vec(&good).expect("json"), &src).expect("ok");
        let foreign = serde_json::json!({"schema_version": 1, "repository": "https://github.com/evil/x", "plugins": []});
        assert!(RegistryIndex::parse(&serde_json::to_vec(&foreign).expect("json"), &src).is_err());
        let dup = serde_json::json!({"schema_version": 1, "repository": OFFICIAL_REPOSITORY, "plugins": [entry("aa", "1.0.0"), entry("aa", "2.0.0")]});
        assert!(RegistryIndex::parse(&serde_json::to_vec(&dup).expect("json"), &src).is_err());
    }

    #[test]
    fn discovery_seen_survives_cache_clear() {
        let tmp = tempfile::tempdir().expect("tmp");
        let state = tmp.path().join("state");
        let cache = tmp.path().join("cache");
        mark_seen_state(&state, "official", &["a".into(), "b".into()]).expect("mark");
        let _ = std::fs::remove_dir_all(&cache);
        let seen = last_seen_state(&state, &cache, "official");
        assert!(seen.contains("a") && seen.contains("b"));
    }

    #[test]
    fn package_cache_verifies_digest_and_evicts_lru() {
        let tmp = tempfile::tempdir().expect("tmp");
        let cache = tmp.path().join("cache");
        let data_a = vec![b'a'; 128];
        let sha_a = package::sha256_hex(&data_a);
        let data_b = vec![b'b'; 128];
        let sha_b = package::sha256_hex(&data_b);

        package_cache_put(&cache, &sha_a, &data_a, 200).expect("put a");
        assert_eq!(
            package_cache_get(&cache, &sha_a).as_deref(),
            Some(data_a.as_slice())
        );

        // 破坏缓存字节 → 自动剔除并返回 None
        std::fs::write(package_file_path(&cache, &sha_a), b"tampered").expect("tamper");
        assert!(package_cache_get(&cache, &sha_a).is_none());
        assert!(!package_file_path(&cache, &sha_a).exists());

        // 写满上限触发 LRU 淘汰
        package_cache_put(&cache, &sha_a, &data_a, 200).expect("put a2");
        package_cache_put(&cache, &sha_b, &data_b, 200).expect("put b");
        assert!(package_cache_get(&cache, &sha_b).is_some());
        assert!(package_cache_get(&cache, &sha_a).is_none());
    }
}
