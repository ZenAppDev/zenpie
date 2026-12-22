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
    zenpie_x::load_cache_json(&cache_path(cache_dir, source)).unwrap_or_default()
}

fn save_cache(cache_dir: &Path, source: &str, c: &IndexCache) -> Result<(), DiscoveryError> {
    zenpie_x::atomic_write(
        &cache_path(cache_dir, source),
        &zenpie_x::json::to_vec(c).map_err(io)?,
    )
    .map_err(io)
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

async fn fetch_index_inner(
    client: &reqwest::Client,
    source: &Source,
    cache_dir: &Path,
    now: u64,
    timeout: Duration,
) -> Result<FetchedIndex, DiscoveryError> {
    let mut cache = load_cache(cache_dir, &source.id);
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

    pub fn load_matching(cache_dir: &Path, fingerprint: &str) -> Option<Self> {
        let cached: Self = zenpie_x::load_cache_json(&update_summary_path(cache_dir))?;
        (cached.schema_version == Self::SCHEMA_VERSION && cached.fingerprint == fingerprint)
            .then_some(cached)
    }

    pub fn save(&self, cache_dir: &Path) -> Result<(), DiscoveryError> {
        let bytes = zenpie_x::json::to_vec(self).map_err(io)?;
        zenpie_x::atomic_write(&update_summary_path(cache_dir), &bytes).map_err(io)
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
        if let Ok(b) = zenpie_x::json::to_vec(&lru) {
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
        if let Ok(b) = zenpie_x::json::to_vec(&lru) {
            let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
        }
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
    let path = package_file_path(cache_dir, &sha);
    zenpie_x::atomic_write(&path, bytes).map_err(io)?;

    let now = zenpie_x::now_unix_secs();
    let mut lru: PackageLruIndex =
        zenpie_x::load_cache_json(&package_lru_path(cache_dir)).unwrap_or_default();
    lru.entries.insert(sha.clone(), (now, bytes.len() as u64));

    lru.entries
        .retain(|k, _| package_file_path(cache_dir, k).is_file());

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

    if let Ok(b) = zenpie_x::json::to_vec(&lru) {
        let _ = zenpie_x::atomic_write(&package_lru_path(cache_dir), &b);
    }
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
