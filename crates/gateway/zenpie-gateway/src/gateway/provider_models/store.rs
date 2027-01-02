use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use zenpie_api::{
    BillingMode, ModelPricing, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
    ProviderModelsResponse,
};
use zenpie_core::config::GatewayConfig;
use zenpie_x::{SingleFlight, now_unix_secs};

use super::reasoning::sanitize_item_schema;
use super::routes_sync::{
    apply_visibility_and_configured_state_with_anonymous, diff_model_ids, effective_entry_pool,
    has_configured_key,
};
use crate::gateway::lock;

const PROVIDER_MODELS_TTL_SECS: u64 = 30 * 60;
pub(crate) const AUTO_REFRESH_INITIAL_DELAY: Duration = Duration::from_secs(3);
const AUTO_REFRESH_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
pub(super) const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
pub(super) const PROVIDER_MODELS_BUDGET: Duration = Duration::from_secs(25);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_FILENAME: &str = "provider-models.json";
const FLAG_SNAP: u8 = 1;
const FLAG_ANON: u8 = 2;
const FLAG_SAVE: u8 = 4;

type SnapshotFilter<'a> = (
    &'a GatewayConfig,
    &'a BTreeSet<String>,
    &'a HashSet<(String, String)>,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshFilter {
    pub(crate) plugin_id: Option<String>,
    pub(crate) provider_id: Option<String>,
    pub(crate) sync_routes: bool,
    pub(crate) force: bool,
}

impl Default for RefreshFilter {
    fn default() -> Self {
        Self {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
            force: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    entries: Vec<ProviderModelsEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    entry_plugin_versions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_plugin: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    anonymous_providers: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct StoreState {
    entries: EntryMap,
    entry_plugin_versions: HashMap<String, String>,
    catalog_plugin: Option<(String, String)>,
    anonymous_providers: HashSet<(String, String)>,
}

fn entry_key(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

fn entry_version_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{plugin_id}/{provider_id}")
}

fn pricing_key(plugin_id: &str, provider_id: &str, model_id: &str) -> (String, String, String) {
    (
        plugin_id.trim().to_ascii_lowercase(),
        provider_id.trim().to_ascii_lowercase(),
        model_id.trim().to_ascii_lowercase(),
    )
}

fn is_anon_in(anon: &HashSet<(String, String)>, plugin_id: &str, provider_id: &str) -> bool {
    anon.iter()
        .any(|(pid, prov)| pid == plugin_id && prov == provider_id)
}

fn entry_configured(
    cfg: &GatewayConfig,
    anon: &HashSet<(String, String)>,
    entry: &ProviderModelsEntry,
) -> bool {
    has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry))
        || is_anon_in(anon, &entry.plugin_id, &entry.provider_id)
}

pub(crate) fn entry_has_usable_models(entry: &ProviderModelsEntry) -> bool {
    entry.status != ProviderModelFetchStatus::Unconfigured
        && (entry.status == ProviderModelFetchStatus::Ok || !entry.models.is_empty())
}

fn is_entry_stale(entry: &ProviderModelsEntry, now: u64) -> bool {
    entry.status == ProviderModelFetchStatus::Error
        || entry.fetched_at == 0
        || now.saturating_sub(entry.fetched_at) >= PROVIDER_MODELS_TTL_SECS
}

fn non_empty_pair(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty()
}

pub(super) type RawModelsFetchResult = (
    u64,
    Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
);

type EntryMap = HashMap<(String, String), Arc<ProviderModelsEntry>>;
type ModelIndex = HashMap<(String, String, String), (String, Arc<ProviderModelItem>)>;
type CatalogPricingCache = HashMap<(String, String, String), (u64, Option<ModelPricing>)>;
type BillingModeCache = (u64, HashMap<(String, String, String), BillingMode>);

#[derive(Debug)]
pub(crate) struct ProviderModelsStore {
    cache_path: PathBuf,
    epoch: AtomicU64,
    persist_lock: Mutex<()>,
    state: Mutex<StoreState>,
    snapshot_cache: ArcSwap<EntryMap>,
    model_index: ArcSwap<ModelIndex>,
    anonymous_cache: ArcSwap<HashSet<(String, String)>>,
    pub(super) flights: SingleFlight<RawModelsFetchResult>,
    pub(super) catalog_refresh_flight: SingleFlight<bool>,
    pricing_lookup_cache: Mutex<CatalogPricingCache>,
    billing_mode_cache: Mutex<BillingModeCache>,
}

fn build_model_index(entries: &EntryMap) -> ModelIndex {
    let mut index = ModelIndex::new();
    for ((pid, prov), entry) in entries {
        let label = if entry.label.trim().is_empty() {
            &entry.provider_id
        } else {
            &entry.label
        };
        for item in &entry.models {
            index.insert(
                (pid.clone(), prov.clone(), item.id.clone()),
                (label.clone(), Arc::new(item.clone())),
            );
        }
    }
    index
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderMeta<'a> {
    pub(crate) plugin_id: &'a str,
    pub(crate) provider_id: &'a str,
    pub(crate) label: &'a str,
    pub(crate) pool: &'a str,
    pub(crate) protocols: &'a [String],
}

pub(super) struct BatchRecordInput {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) label: String,
    pub(super) pool: String,
    pub(super) protocols: Vec<String>,
    pub(super) plugin_version: Option<String>,
    pub(super) outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
    pub(super) latency_ms: u64,
}

fn record_one_in_state(
    st: &mut StoreState,
    meta: ProviderMeta<'_>,
    plugin_version: Option<&str>,
    outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
    latency_ms: u64,
    now: u64,
) -> (ProviderModelsEntry, bool) {
    let key = entry_key(meta.plugin_id, meta.provider_id);
    let prev = st.entries.get(&key).cloned();
    let mut entry = ProviderModelsEntry {
        plugin_id: meta.plugin_id.to_string(),
        provider_id: meta.provider_id.to_string(),
        label: meta.label.to_string(),
        pool: meta.pool.to_string(),
        protocols: meta.protocols.to_vec(),
        status: ProviderModelFetchStatus::Ok,
        models: Vec::new(),
        fetched_at: now,
        stale: false,
        error: None,
        latency_ms,
        added: Vec::new(),
        removed: Vec::new(),
        selection_mode: "all".into(),
        enabled_count: 0,
        preferred_protocol: None,
        custom_models: Vec::new(),
    };
    let (changed, succeeded) = match outcome {
        Ok(mut models) => {
            for m in &mut models {
                sanitize_item_schema(m, meta.protocols);
            }
            let (added, removed) = prev.as_ref().map_or_else(
                || (models.iter().map(|m| m.id.clone()).collect(), Vec::new()),
                |p| diff_model_ids(&p.models, &models),
            );
            let changed = !added.is_empty()
                || !removed.is_empty()
                || prev
                    .as_ref()
                    .is_none_or(|p| p.status != ProviderModelFetchStatus::Ok || p.models != models);
            entry.models = models;
            entry.added = added;
            entry.removed = removed;
            (changed, true)
        }
        Err((status, message)) => {
            entry.status = status;
            entry.stale = true;
            entry.error = Some(message);
            if let Some(p) = prev.as_ref() {
                entry.models = p.models.clone();
                entry.fetched_at = p.fetched_at;
                entry.selection_mode = p.selection_mode.clone();
            } else {
                entry.fetched_at = 0;
            }
            (false, false)
        }
    };
    if !succeeded {
        sanitize_entry(&mut entry);
    }
    st.entries.insert(key, Arc::new(entry.clone()));
    if succeeded && let Some(v) = plugin_version.map(str::trim).filter(|v| !v.is_empty()) {
        st.entry_plugin_versions.insert(
            entry_version_key(meta.plugin_id, meta.provider_id),
            v.to_string(),
        );
    }
    (entry, changed)
}

fn sanitize_entry(entry: &mut ProviderModelsEntry) {
    let protocols = entry.protocols.clone();
    for m in &mut entry.models {
        sanitize_item_schema(m, &protocols);
    }
    entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
}

impl ProviderModelsStore {
    pub(crate) fn open(cache_dir: &Path) -> Self {
        let cache_path = cache_dir.join(CACHE_FILENAME);
        let mut st = StoreState::default();
        if let Ok(raw) = std::fs::read(&cache_path)
            && let Ok(parsed) = zenpie_x::json::from_slice::<CacheFile>(&raw)
            && parsed.schema_version == CACHE_SCHEMA_VERSION
        {
            for mut entry in parsed.entries {
                if non_empty_pair(&entry.plugin_id, &entry.provider_id) {
                    sanitize_entry(&mut entry);
                    let key = entry_key(&entry.plugin_id, &entry.provider_id);
                    st.entries.insert(key, Arc::new(entry));
                }
            }
            st.entry_plugin_versions = parsed
                .entry_plugin_versions
                .into_iter()
                .filter(|(k, v)| non_empty_pair(k, v))
                .collect();
            st.catalog_plugin = parsed.catalog_plugin.filter(|(p, v)| non_empty_pair(p, v));
            st.anonymous_providers = parsed
                .anonymous_providers
                .into_iter()
                .filter(|(p, pr)| non_empty_pair(p, pr))
                .collect();
        }
        let snapshot_cache = ArcSwap::from_pointee(st.entries.clone());
        let model_index = ArcSwap::from_pointee(build_model_index(&st.entries));
        let anonymous_cache = ArcSwap::from_pointee(st.anonymous_providers.clone());
        Self {
            cache_path,
            epoch: AtomicU64::new(0),
            persist_lock: Mutex::new(()),
            state: Mutex::new(st),
            snapshot_cache,
            model_index,
            anonymous_cache,
            flights: SingleFlight::default(),
            catalog_refresh_flight: SingleFlight::default(),
            pricing_lookup_cache: Mutex::new(HashMap::new()),
            billing_mode_cache: Mutex::new((0, HashMap::new())),
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn purge_idle_caches(&self) {
        let now = now_unix_secs();
        lock(&self.pricing_lookup_cache).retain(|_, (exp, _)| *exp > now);
    }

    pub(crate) fn resolve_provider_and_pool(
        &self,
        plugin_id: &str,
        raw_provider_id: Option<String>,
        raw_pool: Option<String>,
    ) -> (String, String) {
        let entries = self.snapshot_cache.load();
        let provider_id = raw_provider_id.unwrap_or_else(|| {
            entries
                .iter()
                .filter(|(_, e)| e.plugin_id == plugin_id && !e.provider_id.trim().is_empty())
                .min_by(|a, b| a.0.cmp(b.0))
                .map_or_else(|| plugin_id.to_string(), |(_, e)| e.provider_id.clone())
        });
        let pool = raw_pool.unwrap_or_else(|| {
            entries
                .get(&entry_key(plugin_id, &provider_id))
                .map_or_else(
                    || provider_id.clone(),
                    |e| effective_entry_pool(e).to_string(),
                )
        });
        (provider_id, pool)
    }

    fn publish_flags(&self, st: &StoreState, flags: u8) {
        if flags & (FLAG_SNAP | FLAG_ANON) != 0 {
            self.epoch.fetch_add(1, Ordering::Release);
        }
        if flags & FLAG_SNAP != 0 {
            self.model_index
                .store(Arc::new(build_model_index(&st.entries)));
            self.snapshot_cache.store(Arc::new(st.entries.clone()));
        }
        if flags & FLAG_ANON != 0 {
            self.anonymous_cache
                .store(Arc::new(st.anonymous_providers.clone()));
        }
    }

    fn update_state<R>(&self, now: u64, f: impl FnOnce(&mut StoreState) -> (R, u8)) -> R {
        let mut f = Some(f);
        let mut out = None;
        let mut step = |st: &mut StoreState| -> u8 {
            let (ret, flags) = f.take().expect("called once")(st);
            out = Some(ret);
            flags
        };
        self.update_state_dyn(now, &mut step);
        out.expect("update_state_dyn invokes callback once")
    }

    #[inline(never)]
    fn update_state_dyn(&self, now: u64, f: &mut dyn FnMut(&mut StoreState) -> u8) {
        let _persist = lock(&self.persist_lock);
        let snapshot = {
            let mut st = lock(&self.state);
            let flags = f(&mut st);
            self.publish_flags(&st, flags);
            (flags != 0).then(|| {
                let mut entries: Vec<ProviderModelsEntry> =
                    st.entries.values().map(|e| (**e).clone()).collect();
                zenpie_x::sort::sort_by(&mut entries, |a, b| {
                    (a.plugin_id.as_str(), a.provider_id.as_str())
                        .cmp(&(b.plugin_id.as_str(), b.provider_id.as_str()))
                });
                let mut anonymous_providers: Vec<(String, String)> =
                    st.anonymous_providers.iter().cloned().collect();
                zenpie_x::sort::sort_by(&mut anonymous_providers, |a, b| a.cmp(b));
                CacheFile {
                    schema_version: CACHE_SCHEMA_VERSION,
                    updated_at: now,
                    entries,
                    entry_plugin_versions: st
                        .entry_plugin_versions
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                    catalog_plugin: st.catalog_plugin.clone(),
                    anonymous_providers,
                }
            })
        };
        if let Some(snapshot) = snapshot
            && let Ok(bytes) = zenpie_x::json::to_vec(&snapshot)
        {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }

    pub(crate) fn invalidate_all(&self) {
        let _persist = lock(&self.persist_lock);
        let mut st = lock(&self.state);
        for entry_arc in st.entries.values_mut() {
            let e = Arc::make_mut(entry_arc);
            e.fetched_at = 0;
            e.stale = true;
        }
        st.entry_plugin_versions.clear();
        st.catalog_plugin = None;
        self.publish_flags(&st, FLAG_SNAP);
        lock(&self.pricing_lookup_cache).clear();
        lock(&self.billing_mode_cache).1.clear();
        drop(st);
        let _ = zenpie_x::remove_if_exists(&self.cache_path);
    }

    pub(crate) fn set_plugin_anonymous_providers(
        &self,
        plugin_id: &str,
        provider_ids: BTreeSet<String>,
    ) {
        self.update_state(now_unix_secs(), |st| {
            let before = st.anonymous_providers.clone();
            st.anonymous_providers.retain(|(pid, _)| pid != plugin_id);
            st.anonymous_providers.extend(
                provider_ids
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| entry_key(plugin_id, &p)),
            );
            (
                (),
                if st.anonymous_providers == before {
                    0
                } else {
                    FLAG_ANON
                },
            )
        });
    }

    pub(crate) fn is_anonymous(&self, plugin_id: &str, provider_id: &str) -> bool {
        is_anon_in(&self.anonymous_snapshot(), plugin_id, provider_id)
    }

    pub(crate) fn anonymous_snapshot(&self) -> Arc<HashSet<(String, String)>> {
        self.anonymous_cache.load_full()
    }

    pub(crate) fn invalidate_plugin(&self, plugin_id: &str) {
        self.update_state(now_unix_secs(), |st| {
            let mut flags = 0;
            for ((pid, _), entry_arc) in &mut st.entries {
                if pid == plugin_id && (entry_arc.fetched_at != 0 || !entry_arc.stale) {
                    let e = Arc::make_mut(entry_arc);
                    e.fetched_at = 0;
                    e.stale = true;
                    flags |= FLAG_SNAP;
                }
            }
            let bv = st.entry_plugin_versions.len();
            st.entry_plugin_versions
                .retain(|k, _| k.split_once('/').is_none_or(|(p, _)| p != plugin_id));
            if st.entry_plugin_versions.len() != bv {
                flags |= FLAG_SAVE;
            }
            if st
                .catalog_plugin
                .as_ref()
                .is_some_and(|(p, _)| p == plugin_id)
            {
                st.catalog_plugin = None;
                flags |= FLAG_SAVE;
            }
            ((), flags)
        });
        lock(&self.billing_mode_cache)
            .1
            .retain(|(pid, _, _), _| pid != plugin_id);
    }

    pub(crate) fn cached_billing_mode(
        &self,
        revision: u64,
        plugin_id: &str,
        provider_id: &str,
        pool_id: &str,
    ) -> Option<BillingMode> {
        let cache = lock(&self.billing_mode_cache);
        (cache.0 == revision)
            .then(|| {
                cache
                    .1
                    .get(&(
                        plugin_id.to_string(),
                        provider_id.to_string(),
                        pool_id.to_string(),
                    ))
                    .copied()
            })
            .flatten()
    }

    pub(crate) fn store_billing_mode(
        &self,
        revision: u64,
        plugin_id: &str,
        provider_id: &str,
        pool_id: &str,
        mode: BillingMode,
    ) {
        let mut cache = lock(&self.billing_mode_cache);
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        cache.1.insert(
            (
                plugin_id.to_string(),
                provider_id.to_string(),
                pool_id.to_string(),
            ),
            mode,
        );
    }

    pub(super) fn next_refresh_delay(
        &self,
        now: u64,
        active_plugins: &BTreeSet<String>,
        cfg: &GatewayConfig,
    ) -> Option<Duration> {
        let anon = self.anonymous_snapshot();
        let configured: HashSet<&String> = active_plugins
            .iter()
            .filter(|pid| {
                cfg.keypools
                    .get(*pid)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()))
                    || anon.iter().any(|(apid, _)| apid == *pid)
            })
            .collect();
        if configured.is_empty() {
            return None;
        }
        let mut earliest: Option<Duration> = None;
        for entry in self.snapshot_cache.load().values() {
            if !configured.contains(&entry.plugin_id) || !entry_configured(cfg, &anon, entry) {
                continue;
            }
            let delay = if entry.status != ProviderModelFetchStatus::Ok
                || is_entry_stale(entry, now)
            {
                AUTO_REFRESH_POLL_INTERVAL
            } else {
                Duration::from_secs(PROVIDER_MODELS_TTL_SECS - now.saturating_sub(entry.fetched_at))
            };
            earliest = Some(earliest.map_or(delay, |cur| cur.min(delay)));
        }
        earliest.or(Some(AUTO_REFRESH_POLL_INTERVAL))
    }

    fn build_snapshot(
        &self,
        now: u64,
        filter: Option<SnapshotFilter<'_>>,
    ) -> ProviderModelsResponse {
        let (mut updated_at, mut providers) = (0u64, Vec::new());
        for entry in self.snapshot_cache.load().values() {
            updated_at = updated_at.max(entry.fetched_at);
            if let Some((cfg, active, anon)) = filter
                && entry.status != ProviderModelFetchStatus::Unconfigured
                && !active.is_empty()
                && (!active.contains(&entry.plugin_id) || !entry_configured(cfg, anon, entry))
            {
                continue;
            }
            let mut cloned = (**entry).clone();
            cloned.stale = is_entry_stale(&cloned, now);
            providers.push(cloned);
        }
        zenpie_x::sort::sort_by(&mut providers, |a, b| {
            (a.plugin_id.as_str(), a.provider_id.as_str())
                .cmp(&(b.plugin_id.as_str(), b.provider_id.as_str()))
        });
        ProviderModelsResponse {
            ttl_secs: PROVIDER_MODELS_TTL_SECS,
            updated_at,
            providers,
            routes_added: Vec::new(),
        }
    }

    pub(crate) fn snapshot(&self, now: u64) -> ProviderModelsResponse {
        self.build_snapshot(now, None)
    }

    pub(crate) fn snapshot_for_active_plugins(
        &self,
        now: u64,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
    ) -> ProviderModelsResponse {
        let anon = self.anonymous_snapshot();
        let mut resp = self.build_snapshot(now, Some((cfg, active_plugins, &anon)));
        apply_visibility_and_configured_state_with_anonymous(&mut resp, cfg, active_plugins, &anon);
        resp
    }

    pub(super) fn has_cached_models(&self, plugin_id: &str, provider_id: &str) -> bool {
        self.snapshot_cache
            .load()
            .get(&entry_key(plugin_id, provider_id))
            .is_some_and(|e| !e.models.is_empty())
    }

    pub(super) fn has_new_model_ids(
        &self,
        plugin_id: &str,
        provider_id: &str,
        models: &[ProviderModelItem],
    ) -> bool {
        if models.is_empty() {
            return false;
        }
        let entries = self.snapshot_cache.load();
        let Some(prev) = entries.get(&entry_key(plugin_id, provider_id)) else {
            return true;
        };
        let prev_ids: HashSet<&str> = prev.models.iter().map(|m| m.id.as_str()).collect();
        models.iter().any(|m| !prev_ids.contains(m.id.as_str()))
    }

    pub(super) fn cached_entries_for_enrichment(
        &self,
        active_plugins: &BTreeSet<String>,
        skip_keys: &BTreeSet<(String, String)>,
    ) -> Vec<ProviderModelsEntry> {
        let mut entries: Vec<ProviderModelsEntry> = self
            .snapshot_cache
            .load()
            .values()
            .filter(|e| {
                active_plugins.contains(&e.plugin_id)
                    && !e.models.is_empty()
                    && !skip_keys.contains(&entry_key(&e.plugin_id, &e.provider_id))
            })
            .map(|e| (**e).clone())
            .collect();
        zenpie_x::sort::sort_by(&mut entries, |a, b| {
            (a.plugin_id.as_str(), a.provider_id.as_str())
                .cmp(&(b.plugin_id.as_str(), b.provider_id.as_str()))
        });
        entries
    }

    pub(super) fn apply_enriched_entries(
        &self,
        updated: Vec<(String, String, Vec<ProviderModelItem>)>,
        now: u64,
    ) -> Vec<(String, String, usize, u64)> {
        if updated.is_empty() {
            return Vec::new();
        }
        self.update_state(now, |st| {
            let mut changed = Vec::new();
            for (plugin_id, provider_id, mut next) in updated {
                if let Some(entry_arc) = st.entries.get_mut(&(plugin_id, provider_id)) {
                    let protocols = entry_arc.protocols.clone();
                    for m in &mut next {
                        sanitize_item_schema(m, &protocols);
                    }
                    if entry_arc.models != next {
                        let e = Arc::make_mut(entry_arc);
                        e.enabled_count = next.iter().filter(|m| m.enabled).count();
                        e.models = next;
                        let (pid, prov) = (e.plugin_id.clone(), e.provider_id.clone());
                        changed.push((pid, prov, e.models.len(), e.fetched_at));
                    }
                }
            }
            let flags = if changed.is_empty() { 0 } else { FLAG_SNAP };
            (changed, flags)
        })
    }

    pub(crate) fn resolve_plugin_for_provider(&self, provider_id: &str) -> Option<String> {
        let trimmed = provider_id.trim();
        (!trimmed.is_empty()).then_some(())?;
        self.snapshot_cache
            .load()
            .iter()
            .filter(|(_, e)| e.provider_id == trimmed)
            .min_by(|a, b| a.0.cmp(b.0))
            .map(|(_, e)| e.plugin_id.clone())
    }

    /// Look up whether `model_id` exists in any usable catalog entry (or custom
    /// models list) for `provider_id`, returning the owning `plugin_id`.
    pub(crate) fn resolve_catalog_model_plugin(
        &self,
        cfg: &GatewayConfig,
        provider_id: &str,
        model_id: &str,
    ) -> Option<String> {
        let provider = provider_id.trim();
        let model = model_id.trim();
        if provider.is_empty() || model.is_empty() {
            return None;
        }
        let entries = self.snapshot_cache.load();
        let mut items: Vec<_> = entries.iter().collect();
        zenpie_x::sort::sort_by(&mut items, |a, b| a.0.cmp(b.0));
        for (_, e) in items {
            if e.provider_id != provider {
                continue;
            }
            if (entry_has_usable_models(e) && e.models.iter().any(|m| m.id == model))
                || cfg
                    .provider_custom_models(&e.plugin_id, &e.provider_id)
                    .iter()
                    .any(|m| m == model)
            {
                return Some(e.plugin_id.clone());
            }
        }
        None
    }

    pub(crate) fn find_fallback_pricing(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        model_id: &str,
    ) -> Option<ModelPricing> {
        let entries = self.snapshot_cache.load();
        let mut items: Vec<_> = entries.iter().collect();
        zenpie_x::sort::sort_by(&mut items, |a, b| a.0.cmp(b.0));
        items.into_iter().find_map(|(_, e)| {
            ((active_plugins.is_empty() || active_plugins.contains(&e.plugin_id))
                && cfg.is_model_enabled(&e.plugin_id, &e.provider_id, model_id))
            .then(|| {
                e.models
                    .iter()
                    .find(|m| m.id.eq_ignore_ascii_case(model_id))
                    .and_then(ProviderModelItem::pricing)
            })
            .flatten()
        })
    }

    pub(crate) fn has_enabled_model(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        model_id: &str,
    ) -> bool {
        let anon = self.anonymous_snapshot();
        self.snapshot_cache.load().values().any(|e| {
            entry_has_usable_models(e)
                && (active_plugins.is_empty()
                    || (active_plugins.contains(&e.plugin_id) && entry_configured(cfg, &anon, e)))
                && cfg.is_model_enabled(&e.plugin_id, &e.provider_id, model_id)
                && e.models.iter().any(|m| m.id == model_id)
        })
    }

    pub(crate) fn find_model(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> Option<(String, Arc<ProviderModelItem>)> {
        let index = self.model_index.load();
        let key = (
            plugin_id.to_string(),
            provider_id.to_string(),
            model_id.to_string(),
        );
        if let Some((label, item)) = index.get(&key) {
            return Some((label.clone(), Arc::clone(item)));
        }
        if plugin_id.is_empty() {
            return index
                .iter()
                .filter(|((_, prov, mid), _)| prov == provider_id && mid == model_id)
                .min_by(|a, b| a.0.cmp(b.0))
                .map(|(_, (label, item))| (label.clone(), Arc::clone(item)));
        }
        None
    }

    pub(crate) fn cached_catalog_pricing(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        now: u64,
    ) -> Option<Option<ModelPricing>> {
        let key = pricing_key(plugin_id, provider_id, model_id);
        lock(&self.pricing_lookup_cache)
            .get(&key)
            .filter(|(e, _)| *e > now)
            .map(|(_, p)| p.clone())
    }

    pub(crate) fn store_catalog_pricing(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        expires_at: u64,
        pricing: Option<ModelPricing>,
    ) {
        let key = pricing_key(plugin_id, provider_id, model_id);
        let now = now_unix_secs();
        let mut cache = lock(&self.pricing_lookup_cache);
        if cache.len() >= 4096 {
            cache.retain(|_, (exp, _)| *exp > now);
        }
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(key, (expires_at, pricing));
    }

    pub(crate) fn find_by_provider_qualified_for_active_plugins(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        requested: &str,
    ) -> Option<(Arc<ProviderModelsEntry>, Arc<ProviderModelItem>)> {
        let (first, rest) = requested.trim().split_once('/')?;
        if !non_empty_pair(first, rest) {
            return None;
        }
        let (entries, index, anon) = (
            self.snapshot_cache.load(),
            self.model_index.load(),
            self.anonymous_snapshot(),
        );
        let lookup = |e: &Arc<ProviderModelsEntry>, model_id: &str| {
            (entry_has_usable_models(e)
                && (active_plugins.is_empty()
                    || (active_plugins.contains(&e.plugin_id) && entry_configured(cfg, &anon, e))))
            .then(|| {
                let k = (
                    e.plugin_id.clone(),
                    e.provider_id.clone(),
                    model_id.to_string(),
                );
                let (_, item) = index.get(&k)?;
                cfg.is_model_enabled(&e.plugin_id, &e.provider_id, &item.id)
                    .then(|| (Arc::clone(e), Arc::clone(item)))
            })
            .flatten()
        };
        let mut items: Vec<_> = entries.iter().collect();
        zenpie_x::sort::sort_by(&mut items, |a, b| a.0.cmp(b.0));
        for (_, e) in items {
            if (e.provider_id == first || e.pool == first)
                && let Some(hit) = lookup(e, rest)
            {
                return Some(hit);
            }
        }
        let (prov, model_id) = rest.split_once('/')?;
        if !non_empty_pair(prov, model_id) {
            return None;
        }
        lookup(entries.get(&entry_key(first, prov))?, model_id)
    }

    pub(crate) fn is_stale(&self, plugin_id: &str, provider_id: &str, now: u64) -> bool {
        self.snapshot_cache
            .load()
            .get(&entry_key(plugin_id, provider_id))
            .is_none_or(|e| is_entry_stale(e, now))
    }

    pub(crate) fn is_stale_for_version(
        &self,
        plugin_id: &str,
        provider_id: &str,
        now: u64,
        current_plugin_version: Option<&str>,
    ) -> bool {
        if self.is_stale(plugin_id, provider_id, now) {
            return true;
        }
        let Some(ver) = current_plugin_version
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            return false;
        };
        lock(&self.state)
            .entry_plugin_versions
            .get(&entry_version_key(plugin_id, provider_id))
            .is_some_and(|prev| prev != ver)
    }

    pub(crate) fn catalog_plugin_changed(&self, plugin_id: &str, version: &str) -> bool {
        let (pid, ver) = (plugin_id.trim(), version.trim());
        non_empty_pair(pid, ver)
            && lock(&self.state)
                .catalog_plugin
                .as_ref()
                .is_none_or(|(p, v)| p != pid || v != ver)
    }

    pub(crate) fn record_catalog_plugin(&self, plugin_id: &str, version: &str, now: u64) {
        let (pid, ver) = (plugin_id.trim(), version.trim());
        if !non_empty_pair(pid, ver) {
            return;
        }
        let next = Some(entry_key(pid, ver));
        self.update_state(now, |st| {
            if st.catalog_plugin == next {
                ((), 0)
            } else {
                st.catalog_plugin = next;
                ((), FLAG_SAVE)
            }
        });
    }

    pub(crate) fn retain_plugins(&self, active: &BTreeSet<String>) -> Vec<(String, String)> {
        self.update_state(now_unix_secs(), |st| {
            let mut evicted = Vec::new();
            st.entries.retain(|(pid, prov), _| {
                let keep = active.contains(pid);
                if !keep {
                    evicted.push((pid.clone(), prov.clone()));
                }
                keep
            });
            let (bv, ba) = (st.entry_plugin_versions.len(), st.anonymous_providers.len());
            st.entry_plugin_versions
                .retain(|k, _| k.split_once('/').is_some_and(|(p, _)| active.contains(p)));
            st.anonymous_providers.retain(|(p, _)| active.contains(p));
            zenpie_x::sort::sort_by(&mut evicted, |a, b| a.cmp(b));
            let flags = ((!evicted.is_empty() as u8) * FLAG_SNAP)
                | (((st.entry_plugin_versions.len() != bv) as u8) * FLAG_SAVE)
                | (((st.anonymous_providers.len() != ba) as u8) * FLAG_ANON);
            (evicted, flags)
        })
    }

    pub(crate) fn remove_entry(&self, plugin_id: &str, provider_id: &str) -> bool {
        self.update_state(now_unix_secs(), |st| {
            let changed = st
                .entries
                .remove(&entry_key(plugin_id, provider_id))
                .is_some();
            let ver_rm = st
                .entry_plugin_versions
                .remove(&entry_version_key(plugin_id, provider_id))
                .is_some();
            (
                changed,
                ((changed as u8) * FLAG_SNAP) | ((ver_rm as u8) * FLAG_SAVE),
            )
        })
    }

    pub(crate) fn remove_pool(&self, plugin_id: &str, pool: &str) -> usize {
        self.update_state(now_unix_secs(), |st| {
            let mut removed_keys = Vec::new();
            st.entries.retain(|(pid, prov), e| {
                let drop = e.plugin_id == plugin_id
                    && (effective_entry_pool(e) == pool || e.provider_id == pool);
                if drop {
                    removed_keys.push(entry_version_key(pid, prov));
                }
                !drop
            });
            let n = removed_keys.len();
            for key in removed_keys {
                st.entry_plugin_versions.remove(&key);
            }
            (n, (n > 0) as u8 * FLAG_SNAP)
        })
    }

    #[cfg(test)]
    pub(crate) fn seed_models_for_test(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_ids: &[&str],
    ) {
        let items = model_ids
            .iter()
            .map(|id| ProviderModelItem {
                id: (*id).to_string(),
                name: (*id).to_string(),
                protocols: vec!["openai_chat".into()],
                ..ProviderModelItem::default()
            })
            .collect();
        let _ = self.record_results_with_version(
            vec![BatchRecordInput {
                plugin_id: plugin_id.to_string(),
                provider_id: provider_id.to_string(),
                label: provider_id.to_string(),
                pool: provider_id.to_string(),
                protocols: vec!["openai_chat".into()],
                plugin_version: None,
                outcome: Ok(items),
                latency_ms: 1,
            }],
            now_unix_secs(),
        );
    }

    pub(super) fn record_results_with_version(
        &self,
        items: Vec<BatchRecordInput>,
        now: u64,
    ) -> Vec<(ProviderModelsEntry, bool)> {
        if items.is_empty() {
            return Vec::new();
        }
        self.update_state(now, |st| {
            let mut results = Vec::with_capacity(items.len());
            for item in items {
                results.push(record_one_in_state(
                    st,
                    ProviderMeta {
                        plugin_id: &item.plugin_id,
                        provider_id: &item.provider_id,
                        label: &item.label,
                        pool: &item.pool,
                        protocols: &item.protocols,
                    },
                    item.plugin_version.as_deref(),
                    item.outcome,
                    item.latency_ms,
                    now,
                ));
            }
            (results, FLAG_SNAP)
        })
    }

    pub(super) fn entry_protocols(&self, plugin_id: &str, provider_id: &str) -> Vec<String> {
        self.snapshot_cache
            .load()
            .get(&entry_key(plugin_id, provider_id))
            .map(|e| e.protocols.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| vec!["openai".into()])
    }

    pub(super) fn apply_custom_models(
        &self,
        plugin_id: &str,
        provider_id: &str,
        added_items: Vec<ProviderModelItem>,
        removed_ids: &[String],
        now: u64,
    ) {
        let key = entry_key(plugin_id, provider_id);
        self.update_state(now, |st| {
            let entry_arc = st.entries.entry(key).or_insert_with(|| {
                Arc::new(ProviderModelsEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: provider_id.to_string(),
                    label: provider_id.to_string(),
                    pool: provider_id.to_string(),
                    protocols: vec!["openai".into()],
                    status: ProviderModelFetchStatus::Ok,
                    fetched_at: now,
                    ..ProviderModelsEntry::default()
                })
            });
            let e = Arc::make_mut(entry_arc);
            if !removed_ids.is_empty() {
                e.models.retain(|m| !removed_ids.iter().any(|r| r == &m.id));
            }
            for item in added_items {
                if !e.models.iter().any(|m| m.id == item.id) {
                    e.models.push(item);
                }
            }
            if !e.models.is_empty() && e.status != ProviderModelFetchStatus::Ok {
                e.status = ProviderModelFetchStatus::Ok;
                e.error = None;
            }
            sanitize_entry(e);
            ((), FLAG_SNAP)
        });
    }
}
