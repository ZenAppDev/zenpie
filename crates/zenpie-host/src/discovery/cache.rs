use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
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
    MAX_INDEX_BYTES, PluginDetailIndex, REGISTRY_SCHEMA_VERSION, RegistryEntry, RegistryIndex,
    SWR_SYNC_TIMEOUT, Source, check_plugin_id, io, normalize_repository, repositories_match,
    resolve_relative_url,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FetchOutcome {
    Fetched,
    NotModified,
    Cached,
    Offline,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct IndexCache {
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<RegistryIndex>,
    #[serde(default)]
    revision: u64,
    fetched_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate_limit_until: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DetailCache {
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<PluginDetailIndex>,
    fetched_at: u64,
}

fn cache_path(cache_dir: &Path, source: &str) -> PathBuf {
    cache_dir.join("discovery").join(format!("{source}.json"))
}

fn detail_cache_path(cache_dir: &Path, source: &str, plugin_id: &str) -> PathBuf {
    cache_dir
        .join("discovery")
        .join("plugins")
        .join(source)
        .join(format!("{plugin_id}.json"))
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: u64,
    url: &str,
) -> Result<Vec<u8>, DiscoveryError> {
    if resp.content_length().is_some_and(|n| n > max_bytes) {
        return Err(DiscoveryError::Index(format!(
            "{url} 超过大小上限 {max_bytes} 字节"
        )));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?
    {
        if (out.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(DiscoveryError::Index(format!(
                "{url} 超过大小上限 {max_bytes} 字节"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), DiscoveryError> {
    zenpie_x::atomic_write(path, &zenpie_x::json::to_vec(value).map_err(io)?).map_err(io)
}

fn load_cache(cache_dir: &Path, source: &str) -> IndexCache {
    zenpie_x::load_cache_json(&cache_path(cache_dir, source)).unwrap_or_default()
}

pub fn remove_source_cache(cache_dir: &Path, source: &str) {
    let _ = zenpie_x::remove_if_exists(&cache_path(cache_dir, source));
}

#[derive(Debug, Clone)]
pub struct CachedIndex {
    pub index: RegistryIndex,
    pub fetched_at: u64,
    pub stale: bool,
    pub rate_limit_until: Option<u64>,
    pub etag: Option<String>,
}

pub fn read_cached_index(
    source: &Source,
    cache_dir: &Path,
    now: u64,
    fresh_ttl_secs: u64,
) -> Option<CachedIndex> {
    let cache = load_cache(cache_dir, &source.id);
    let index = cache.index?;
    if index.schema_version != REGISTRY_SCHEMA_VERSION
        || !repositories_match(&index.repository, &source.repository)
    {
        remove_source_cache(cache_dir, &source.id);
        return None;
    }
    Some(CachedIndex {
        index,
        fetched_at: cache.fetched_at,
        stale: now.saturating_sub(cache.fetched_at) >= fresh_ttl_secs,
        rate_limit_until: cache.rate_limit_until,
        etag: cache.etag,
    })
}

pub fn read_cached_detail(
    source: &Source,
    plugin_id: &str,
    cache_dir: &Path,
) -> Option<PluginDetailIndex> {
    check_plugin_id(plugin_id).ok()?;
    let cache: DetailCache =
        zenpie_x::load_cache_json(&detail_cache_path(cache_dir, &source.id, plugin_id))?;
    let detail = cache.detail?;
    if detail.schema_version != REGISTRY_SCHEMA_VERSION
        || detail.id != plugin_id
        || !repositories_match(&detail.repository, &source.repository)
    {
        let _ = zenpie_x::remove_if_exists(&detail_cache_path(cache_dir, &source.id, plugin_id));
        return None;
    }
    Some(detail)
}

pub async fn fetch_plugin_detail(
    client: &reqwest::Client,
    source: &Source,
    entry: &RegistryEntry,
    cache_dir: &Path,
    timeout: Duration,
) -> Result<PluginDetailIndex, DiscoveryError> {
    check_plugin_id(&entry.id)?;
    let url = resolve_relative_url(&source.index_url, &entry.detail)?;
    let path = detail_cache_path(cache_dir, &source.id, &entry.id);
    let mut cache: DetailCache = zenpie_x::load_cache_json(&path).unwrap_or_default();
    let cached_valid = cache.detail.as_ref().is_some_and(|d| {
        d.schema_version == REGISTRY_SCHEMA_VERSION
            && d.id == entry.id
            && repositories_match(&d.repository, &source.repository)
    });
    if !cached_valid {
        cache.detail = None;
        cache.etag = None;
    }
    let mut req = client.get(&url).timeout(timeout);
    if let Some(etag) = cache.etag.as_deref().filter(|_| cache.detail.is_some()) {
        req = req.header("if-none-match", etag);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if let Some(detail) = cache.detail {
                tracing::warn!(source = %source.id, plugin = %entry.id, "插件详情拉取失败，使用缓存：{e}");
                return Ok(detail);
            }
            return Err(DiscoveryError::Http(e.to_string()));
        }
    };
    let status = resp.status().as_u16();
    let now = zenpie_x::now_unix_secs();
    if status == 304
        && let Some(detail) = cache.detail
    {
        let _ = save_json(
            &path,
            &DetailCache {
                etag: cache.etag,
                detail: Some(detail.clone()),
                fetched_at: now,
            },
        );
        return Ok(detail);
    }
    if !(200..300).contains(&status) {
        if let Some(detail) = cache.detail {
            return Ok(detail);
        }
        return Err(DiscoveryError::Http(format!("{url} 返回 {status}")));
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = read_bounded_bytes(resp, MAX_INDEX_BYTES, &url).await?;
    let detail = PluginDetailIndex::parse(&body, source, &entry.id)?;
    let _ = save_json(
        &path,
        &DetailCache {
            etag,
            detail: Some(detail.clone()),
            fetched_at: now,
        },
    );
    Ok(detail)
}

#[derive(Debug, Clone)]
pub struct FetchedIndex {
    pub index: RegistryIndex,
    pub outcome: FetchOutcome,
    pub fetched_at: u64,
    pub rate_limit_until: Option<u64>,
}

#[derive(Debug, Default)]
pub struct IndexSyncCoordinator {
    in_flight: SingleFlight<FetchedIndex>,
}

impl IndexSyncCoordinator {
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

fn header_u64(resp: &reqwest::Response, name: &str) -> Option<u64> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
}

async fn fetch_index_inner(
    client: &reqwest::Client,
    source: &Source,
    cache_dir: &Path,
    now: u64,
    timeout: Duration,
) -> Result<FetchedIndex, DiscoveryError> {
    let mut cache = load_cache(cache_dir, &source.id);
    let cached_valid = cache.index.as_ref().is_some_and(|idx| {
        idx.schema_version == REGISTRY_SCHEMA_VERSION
            && repositories_match(&idx.repository, &source.repository)
    });
    if !cached_valid {
        cache.index = None;
        cache.etag = None;
    }
    let from_cache = |c: &IndexCache, outcome| -> Option<FetchedIndex> {
        Some(FetchedIndex {
            index: c.index.clone()?,
            outcome,
            fetched_at: c.fetched_at,
            rate_limit_until: c.rate_limit_until,
        })
    };
    if let Some(until) = cache.rate_limit_until
        && now < until
        && let Some(hit) = from_cache(&cache, FetchOutcome::Offline)
    {
        return Ok(hit);
    }
    let mut req = client.get(&source.index_url).timeout(timeout);
    if let Some(etag) = cache.etag.as_deref().filter(|_| cache.index.is_some()) {
        req = req.header("if-none-match", etag);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if let Some(hit) = from_cache(&cache, FetchOutcome::Offline) {
                tracing::warn!(source = %source.id, "索引拉取失败，使用缓存：{e}");
                return Ok(hit);
            }
            return Err(DiscoveryError::Http(e.to_string()));
        }
    };
    let status = resp.status().as_u16();
    let path = cache_path(cache_dir, &source.id);
    if status == 304
        && let Some(hit) = from_cache(&cache, FetchOutcome::NotModified)
    {
        cache.fetched_at = now;
        cache.rate_limit_until = None;
        let _ = save_json(&path, &cache);
        return Ok(hit);
    }
    if status == 403 || status == 429 {
        let reset_at = header_u64(&resp, "x-ratelimit-reset")
            .or_else(|| header_u64(&resp, "retry-after").map(|s| now.saturating_add(s)));
        if cache.index.is_some() {
            cache.rate_limit_until = Some(reset_at.unwrap_or_else(|| now.saturating_add(60)));
            let _ = save_json(&path, &cache);
            if let Some(fallback) = from_cache(&cache, FetchOutcome::Offline) {
                return Ok(fallback);
            }
        }
        return Err(DiscoveryError::RateLimited { status, reset_at });
    }
    if !(200..300).contains(&status) {
        if let Some(fallback) = from_cache(&cache, FetchOutcome::Offline) {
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
    let body = read_bounded_bytes(resp, MAX_INDEX_BYTES, &source.index_url).await?;
    let index = RegistryIndex::parse(&body, source)?;
    cache = IndexCache {
        etag,
        index: Some(index.clone()),
        revision: index.revision,
        fetched_at: now,
        rate_limit_until: None,
    };
    save_json(&path, &cache)?;
    Ok(FetchedIndex {
        index,
        outcome: FetchOutcome::Fetched,
        fetched_at: now,
        rate_limit_until: None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverySeen {
    #[serde(default = "seen_schema")]
    pub schema_version: u32,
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
    pub fn load(state_dir: &Path) -> Self {
        let (seen, quarantined) =
            zenpie_x::load_json_or_quarantine::<Self>(&seen_state_path(state_dir));
        if let Some(backup) = quarantined {
            tracing::warn!(backup = %backup.display(), "discovery-seen.json 损坏，已备份并回退为空基线");
        }
        seen
    }

    pub fn save(&self, state_dir: &Path) -> Result<(), DiscoveryError> {
        let bytes = zenpie_x::json::to_vec_pretty(self).map_err(io)?;
        zenpie_x::atomic_write(&seen_state_path(state_dir), &bytes).map_err(io)
    }
}

pub fn last_seen_state(state_dir: &Path, source: &str) -> BTreeSet<String> {
    DiscoverySeen::load(state_dir)
        .sources
        .remove(source)
        .unwrap_or_default()
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSummaryCache {
    #[serde(default = "seen_schema")]
    pub schema_version: u32,
    pub fingerprint: String,
    pub computed_at: u64,
    #[serde(default)]
    pub updates: Vec<UpdateStatus>,
}

fn update_summary_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("discovery").join("update-summary.json")
}

impl UpdateSummaryCache {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn fingerprint_inputs(
        installed: &[(&Manifest, Option<&InstallState>)],
        indexes: &BTreeMap<String, RegistryIndex>,
        host_version: Version,
        policy: &HostPolicy,
    ) -> String {
        let mut s = String::with_capacity(512);
        let _ = writeln!(
            s,
            "schema:{}\nhost:{host_version}|dylib:{}",
            Self::SCHEMA_VERSION,
            u8::from(policy.allow_dylib_plugins)
        );
        let mut sorted = installed.to_vec();
        sorted.sort_by(|(a, _), (b, _)| a.id.cmp(&b.id).then(a.version.cmp(&b.version)));
        for (m, state) in sorted {
            let slots: BTreeSet<_> = m
                .modules
                .iter()
                .map(|md| {
                    (
                        md.slot.as_str(),
                        format!("{:?}", md.cardinality).to_lowercase(),
                    )
                })
                .collect();
            let _ = write!(
                s,
                "p:{}|{}|{}|slots:",
                m.id,
                m.version,
                normalize_repository(&m.repository)
            );
            for (slot, card) in slots {
                let _ = write!(s, "{slot}:{card},");
            }
            match state {
                Some(st) => {
                    let _ = writeln!(
                        s,
                        "|st:{}|{}|{}|pin:{}",
                        st.origin_kind,
                        st.source_id.as_deref().unwrap_or(""),
                        normalize_repository(&st.repository),
                        u8::from(st.pinned)
                    );
                }
                None => {
                    let _ = writeln!(s, "|st:none");
                }
            }
        }
        for (src_id, idx) in indexes {
            let _ = writeln!(
                s,
                "s:{src_id}|{}|{}",
                normalize_repository(&idx.repository),
                idx.revision
            );
            let mut entries: Vec<&RegistryEntry> = idx.plugins.iter().collect();
            entries.sort_by(|a, b| a.id.cmp(&b.id));
            for e in entries {
                let mut targets: Vec<&str> = e.targets.iter().map(String::as_str).collect();
                targets.sort_unstable();
                let slots: BTreeSet<(&str, &str)> = e
                    .slots
                    .iter()
                    .map(|sl| (sl.slot.as_str(), sl.cardinality.as_str()))
                    .collect();
                let _ = write!(
                    s,
                    "e:{}|{}|{}|{}|{:?}|t:{}|sl:",
                    e.id,
                    e.version,
                    e.abi_version,
                    e.min_host_version.as_deref().unwrap_or(""),
                    e.kind,
                    targets.join(",")
                );
                for (slot, card) in slots {
                    let _ = write!(s, "{slot}:{card},");
                }
                let _ = writeln!(
                    s,
                    "|dt:{}|sum:{}|cl:{}",
                    e.detail,
                    e.summary.as_deref().unwrap_or(""),
                    e.changelog_url.as_deref().unwrap_or("")
                );
            }
        }
        package::sha256_hex(s.as_bytes())
    }

    pub fn load_matching(cache_dir: &Path, fingerprint: &str) -> Option<Self> {
        let cached: Self = zenpie_x::load_cache_json(&update_summary_path(cache_dir))?;
        (cached.schema_version == Self::SCHEMA_VERSION && cached.fingerprint == fingerprint)
            .then_some(cached)
    }

    pub fn save(&self, cache_dir: &Path) -> Result<(), DiscoveryError> {
        save_json(&update_summary_path(cache_dir), self)
    }

    pub fn invalidate(cache_dir: &Path) {
        let _ = zenpie_x::remove_if_exists(&update_summary_path(cache_dir));
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PackageLruIndex {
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

fn load_lru(cache_dir: &Path) -> PackageLruIndex {
    zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default()
}

fn save_lru(cache_dir: &Path, lru: &PackageLruIndex) {
    let _ = save_json(&package_lru_path(cache_dir), lru);
}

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
        let mut lru = load_lru(cache_dir);
        lru.entries.remove(&sha);
        save_lru(cache_dir, &lru);
        return None;
    }
    let now = zenpie_x::now_unix_secs();
    let mut lru = load_lru(cache_dir);
    if lru
        .entries
        .get(&sha)
        .is_none_or(|(ts, len)| now.saturating_sub(*ts) >= 3600 || *len != bytes.len() as u64)
    {
        lru.entries.insert(sha, (now, bytes.len() as u64));
        save_lru(cache_dir, &lru);
    }
    Some(bytes)
}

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
    zenpie_x::atomic_write(&package_file_path(cache_dir, &sha), bytes).map_err(io)?;
    let now = zenpie_x::now_unix_secs();
    let mut lru = load_lru(cache_dir);
    lru.entries.insert(sha.clone(), (now, bytes.len() as u64));
    lru.entries
        .retain(|k, _| package_file_path(cache_dir, k).is_file());
    let mut total: u64 = lru.entries.values().map(|(_, len)| *len).sum();
    let mut victims: Vec<(u64, String, u64)> = lru
        .entries
        .iter()
        .filter(|(k, _)| *k != &sha)
        .map(|(k, (ts, len))| (*ts, k.clone(), *len))
        .collect();
    victims.sort_by_key(|(ts, _, _)| *ts);
    for (ts, k, len) in victims {
        if now.saturating_sub(ts) <= DEFAULT_PACKAGE_CACHE_STALE_SECS && total <= max_bytes {
            break;
        }
        let _ = zenpie_x::remove_if_exists(&package_file_path(cache_dir, &k));
        lru.entries.remove(&k);
        total = total.saturating_sub(len);
    }
    save_lru(cache_dir, &lru);
    Ok(())
}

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
