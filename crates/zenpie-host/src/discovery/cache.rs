use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use zenpie_x::SingleFlight;

use crate::package;
use crate::{HostPolicy, Manifest, Version};

use super::catalog::{InstallState, UpdateStatus};
use super::staging::download;
use super::{
    DEFAULT_PACKAGE_CACHE_MAX_BYTES, DEFAULT_PACKAGE_CACHE_STALE_SECS, DiscoveryError,
    RegistryEntry, RegistryIndex, SWR_SYNC_TIMEOUT, Source, io, normalize_repository,
};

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
}

fn cache_path(cache_dir: &Path, source: &str) -> PathBuf {
    cache_dir.join("discovery").join(format!("{source}.json"))
}

fn load_cache(cache_dir: &Path, source: &str) -> IndexCache {
    // 损坏缓存静默删除重建（09-persistence-and-caching.md 的「目录分工」一节）
    zenpie_x::load_cache_json(&cache_path(cache_dir, source)).unwrap_or_default()
}

fn save_cache(cache_dir: &Path, source: &str, c: &IndexCache) -> Result<(), DiscoveryError> {
    zenpie_x::atomic_write(
        &cache_path(cache_dir, source),
        &serde_json::to_vec(c).map_err(io)?,
    )
    .map_err(io)
}

/// 删除某个订阅源的索引缓存文件（删源即删，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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

/// 纯本地读取某个源的索引缓存（严禁发起任何网络请求，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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

/// 同源索引同步协调器，复用 Fresh TTL、ETag 与 Single-Flight。
#[derive(Debug, Default)]
pub struct IndexSyncCoordinator {
    in_flight: SingleFlight<FetchedIndex>,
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

        self.in_flight
            .run(
                &source.id,
                fetch_index_inner(client, source, cache_dir, now, SWR_SYNC_TIMEOUT),
                DiscoveryError::Http,
            )
            .await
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
        zenpie_x::now_unix_secs(),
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

/// 独立于 `cache/` 的订阅源已读基线（09-persistence-and-caching.md 的「目录分工」一节）。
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
    /// 读取 `state/discovery-seen.json`；文件损坏时留证备份 `.corrupt.<ts>` 并回退默认值（09-persistence-and-caching.md 的「目录分工」一节）。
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

/// 读取某个源已经看过的插件 id（`state/discovery-seen.json`）。
pub fn last_seen_state(state_dir: &Path, source: &str) -> BTreeSet<String> {
    DiscoverySeen::load(state_dir)
        .sources
        .remove(source)
        .unwrap_or_default()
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

// ------------------------------------------------------------------ L2 更新比对快照缓存

/// 双宿主更新比对汇总快照（`cache/discovery/update-summary.json`，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSummaryCache {
    /// 格式版本（`1`：纳入宿主版本/策略、安装来源/锁定态与完整索引内容）。
    #[serde(default = "seen_schema")]
    pub schema_version: u32,
    /// 输入指纹：`sha256(宿主版本/策略 + 已装插件清单/来源/锁定态 + 各源索引快照)`。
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
    /// Current `update-summary.json` schema version.
    pub const SCHEMA_VERSION: u32 = 1;

    /// Compute a complete deterministic fingerprint covering every input read by [`super::check_update`]:
    /// host version, host policy, each installed manifest (`id`, `version`, `repository`, slots),
    /// its `InstallState` (`origin_kind`, `source_id`, `repository`, `pinned`), and each enabled
    /// source's repository, revision, and plugin entries.
    pub fn fingerprint_inputs(
        installed: &[(&Manifest, Option<&InstallState>)],
        indexes: &BTreeMap<String, RegistryIndex>,
        host_version: Version,
        policy: &HostPolicy,
    ) -> String {
        let mut buf = Vec::with_capacity(512);
        buf.extend_from_slice(b"schema:");
        buf.extend_from_slice(&Self::SCHEMA_VERSION.to_le_bytes());
        buf.extend_from_slice(b"\nhost:");
        buf.extend_from_slice(host_version.to_string().as_bytes());
        buf.extend_from_slice(if policy.allow_dylib_plugins {
            b"|dylib:1\n"
        } else {
            b"|dylib:0\n"
        });

        let mut sorted_installed: Vec<(&Manifest, Option<&InstallState>)> = installed.to_vec();
        sorted_installed.sort_by(|(a, _), (b, _)| a.id.cmp(&b.id).then(a.version.cmp(&b.version)));
        for (m, state) in sorted_installed {
            buf.extend_from_slice(b"p:");
            buf.extend_from_slice(m.id.as_bytes());
            buf.extend_from_slice(b"|");
            buf.extend_from_slice(m.version.as_bytes());
            buf.extend_from_slice(b"|");
            buf.extend_from_slice(normalize_repository(&m.repository).as_bytes());
            buf.extend_from_slice(b"|slots:");
            let slots: BTreeSet<(String, String)> = m
                .modules
                .iter()
                .map(|md| {
                    (
                        md.slot.as_str().to_string(),
                        format!("{:?}", md.cardinality).to_lowercase(),
                    )
                })
                .collect();
            for (slot, card) in slots {
                buf.extend_from_slice(slot.as_bytes());
                buf.extend_from_slice(b":");
                buf.extend_from_slice(card.as_bytes());
                buf.extend_from_slice(b",");
            }
            match state {
                Some(st) => {
                    buf.extend_from_slice(b"|st:");
                    buf.extend_from_slice(st.origin_kind.as_bytes());
                    buf.extend_from_slice(b"|");
                    buf.extend_from_slice(st.source_id.as_deref().unwrap_or("").as_bytes());
                    buf.extend_from_slice(b"|");
                    buf.extend_from_slice(normalize_repository(&st.repository).as_bytes());
                    buf.extend_from_slice(if st.pinned { b"|pin:1\n" } else { b"|pin:0\n" });
                }
                None => buf.extend_from_slice(b"|st:none\n"),
            }
        }

        for (src_id, idx) in indexes {
            buf.extend_from_slice(b"s:");
            buf.extend_from_slice(src_id.as_bytes());
            buf.extend_from_slice(b"|");
            buf.extend_from_slice(normalize_repository(&idx.repository).as_bytes());
            buf.extend_from_slice(b"|");
            buf.extend_from_slice(&idx.revision.to_le_bytes());
            buf.extend_from_slice(b"\n");
            let mut entries: Vec<&RegistryEntry> = idx.plugins.iter().collect();
            entries.sort_by(|a, b| a.id.cmp(&b.id));
            for e in entries {
                buf.extend_from_slice(b"e:");
                buf.extend_from_slice(e.id.as_bytes());
                buf.extend_from_slice(b"|");
                buf.extend_from_slice(e.version.as_bytes());
                buf.extend_from_slice(b"|");
                buf.extend_from_slice(e.abi_version.as_bytes());
                buf.extend_from_slice(b"|");
                buf.extend_from_slice(e.min_host_version.as_deref().unwrap_or("").as_bytes());
                buf.extend_from_slice(b"|");
                buf.extend_from_slice(format!("{:?}", e.kind).as_bytes());
                buf.extend_from_slice(b"|t:");
                let mut targets: Vec<&str> = e.targets.iter().map(String::as_str).collect();
                targets.sort_unstable();
                for t in targets {
                    buf.extend_from_slice(t.as_bytes());
                    buf.extend_from_slice(b",");
                }
                buf.extend_from_slice(b"|sl:");
                let slots: BTreeSet<(&str, &str)> = e
                    .slots
                    .iter()
                    .map(|s| (s.slot.as_str(), s.cardinality.as_str()))
                    .collect();
                for (slot, card) in slots {
                    buf.extend_from_slice(slot.as_bytes());
                    buf.extend_from_slice(b":");
                    buf.extend_from_slice(card.as_bytes());
                    buf.extend_from_slice(b",");
                }
                buf.extend_from_slice(b"|sum:");
                buf.extend_from_slice(e.summary.as_deref().unwrap_or("").as_bytes());
                buf.extend_from_slice(b"|cl:");
                buf.extend_from_slice(e.changelog_url.as_deref().unwrap_or("").as_bytes());
                buf.extend_from_slice(b"\n");
            }
        }
        package::sha256_hex(&buf)
    }

    /// 仅当格式版本与输入指纹均一致时命中快照；损坏静默删除。
    pub fn load_matching(cache_dir: &Path, fingerprint: &str) -> Option<Self> {
        let cached: Self = zenpie_x::load_cache_json(&update_summary_path(cache_dir))?;
        (cached.schema_version == Self::SCHEMA_VERSION && cached.fingerprint == fingerprint)
            .then_some(cached)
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

pub(super) fn package_file_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir
        .join("packages")
        .join(format!("{}.zenpie-plugin", sha256.to_ascii_lowercase()))
}

fn package_lru_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("packages").join(".lru.json")
}

/// 从内容寻址归档缓存读取并**强制复算 SHA-256**（09-persistence-and-caching.md 的「缓存怎么刷新」一节，`E2E-PERSIST-005`）。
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
    let now = zenpie_x::now_unix_secs();
    let mut lru: PackageLruIndex =
        zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default();
    let needs_lru_update = lru.entries.get(&sha).is_none_or(|(last_ts, len)| {
        now.saturating_sub(*last_ts) >= 3600 || *len != bytes.len() as u64
    });
    if needs_lru_update {
        lru.entries.insert(sha, (now, bytes.len() as u64));
        if let Ok(b) = serde_json::to_vec(&lru) {
            let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
        }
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

    let now = zenpie_x::now_unix_secs();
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
