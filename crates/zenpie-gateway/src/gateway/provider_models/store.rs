use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use zenpie_api::{
    ModelPricing, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
    ProviderModelsResponse,
};
use zenpie_core::config::GatewayConfig;
use zenpie_x::{SingleFlight, now_unix_secs};

use super::reasoning::sanitize_item_schema;
use super::routes_sync::{
    apply_visibility_and_configured_state_with_anonymous, diff_model_ids, effective_entry_pool,
    has_configured_key,
};

pub(crate) const PROVIDER_MODELS_TTL_SECS: u64 = 30 * 60;
pub(crate) const AUTO_REFRESH_INITIAL_DELAY: Duration = Duration::from_secs(3);
pub(crate) const AUTO_REFRESH_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
pub(super) const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
pub(super) const PROVIDER_MODELS_BUDGET: Duration = Duration::from_secs(25);
const CACHE_SCHEMA_VERSION: u32 = 1;
pub(super) const CACHE_FILENAME: &str = "provider-models.json";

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
    entries: BTreeMap<(String, String), Arc<ProviderModelsEntry>>,
    entry_plugin_versions: BTreeMap<String, String>,
    catalog_plugin: Option<(String, String)>,
    anonymous_providers: BTreeSet<(String, String)>,
}

fn entry_version_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{plugin_id}/{provider_id}")
}

pub(super) type RawModelsFetchResult = (
    u64,
    Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
);

type CatalogPricingCache = BTreeMap<(String, String, String), (u64, Option<ModelPricing>)>;
type BillingModeCache = (u64, BTreeMap<(String, String), zenpie_api::BillingMode>);

#[derive(Debug)]
pub(crate) struct ProviderModelsStore {
    cache_path: PathBuf,
    ttl_secs: u64,
    epoch: std::sync::atomic::AtomicU64,
    persist_lock: Mutex<()>,
    state: Mutex<StoreState>,
    snapshot_cache: ArcSwap<BTreeMap<(String, String), Arc<ProviderModelsEntry>>>,
    anonymous_cache: ArcSwap<BTreeSet<(String, String)>>,
    pub(super) flights: SingleFlight<RawModelsFetchResult>,
    pub(super) catalog_refresh_flight: SingleFlight<bool>,
    pricing_lookup_cache: Mutex<CatalogPricingCache>,
    billing_mode_cache: Mutex<BillingModeCache>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderMeta<'a> {
    pub(crate) plugin_id: &'a str,
    pub(crate) provider_id: &'a str,
    pub(crate) label: &'a str,
    pub(crate) pool: &'a str,
    pub(crate) protocols: &'a [String],
}

fn sanitize_entry(entry: &mut ProviderModelsEntry) {
    let entry_protocols = entry.protocols.clone();
    for m in &mut entry.models {
        sanitize_item_schema(m, &entry_protocols);
    }
    entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
}

impl ProviderModelsStore {
    pub(crate) fn open(cache_dir: &Path) -> Self {
        Self::open_with_ttl(cache_dir, PROVIDER_MODELS_TTL_SECS)
    }

    pub(crate) fn open_with_ttl(cache_dir: &Path, ttl_secs: u64) -> Self {
        let cache_path = cache_dir.join(CACHE_FILENAME);
        let mut entries = BTreeMap::new();
        let mut entry_plugin_versions = BTreeMap::new();
        let mut catalog_plugin = None;
        let mut anonymous_providers = BTreeSet::new();
        if let Ok(raw) = std::fs::read(&cache_path)
            && let Ok(parsed) = zenpie_x::json::from_slice::<CacheFile>(&raw)
            && parsed.schema_version == CACHE_SCHEMA_VERSION
        {
            for mut entry in parsed.entries {
                if !entry.plugin_id.is_empty() && !entry.provider_id.is_empty() {
                    sanitize_entry(&mut entry);
                    entries.insert(
                        (entry.plugin_id.clone(), entry.provider_id.clone()),
                        Arc::new(entry),
                    );
                }
            }
            for (k, v) in parsed.entry_plugin_versions {
                if !k.is_empty() && !v.is_empty() {
                    entry_plugin_versions.insert(k, v);
                }
            }
            catalog_plugin = parsed
                .catalog_plugin
                .filter(|(pid, ver)| !pid.is_empty() && !ver.is_empty());
            for (pid, prov) in parsed.anonymous_providers {
                if !pid.is_empty() && !prov.is_empty() {
                    anonymous_providers.insert((pid, prov));
                }
            }
        }
        let snapshot_cache = ArcSwap::from_pointee(entries.clone());
        let anonymous_cache = ArcSwap::from_pointee(anonymous_providers.clone());
        Self {
            cache_path,
            ttl_secs,
            epoch: std::sync::atomic::AtomicU64::new(0),
            persist_lock: Mutex::new(()),
            state: Mutex::new(StoreState {
                entries,
                entry_plugin_versions,
                catalog_plugin,
                anonymous_providers,
            }),
            snapshot_cache,
            anonymous_cache,
            flights: SingleFlight::default(),
            catalog_refresh_flight: SingleFlight::default(),
            pricing_lookup_cache: Mutex::new(BTreeMap::new()),
            billing_mode_cache: Mutex::new((0, BTreeMap::new())),
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn purge_idle_caches(&self) {
        let now = now_unix_secs();
        crate::gateway::lock(&self.pricing_lookup_cache).retain(|_, (exp, _)| *exp > now);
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
                .values()
                .find(|e| e.plugin_id == plugin_id && !e.provider_id.trim().is_empty())
                .map(|e| e.provider_id.clone())
                .unwrap_or_else(|| plugin_id.to_string())
        });
        let pool = raw_pool.unwrap_or_else(|| {
            entries
                .get(&(plugin_id.to_string(), provider_id.clone()))
                .map(|e| {
                    let p = e.pool.trim();
                    if p.is_empty() {
                        e.provider_id.clone()
                    } else {
                        p.to_string()
                    }
                })
                .unwrap_or_else(|| provider_id.clone())
        });
        (provider_id, pool)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, StoreState> {
        crate::gateway::lock(&self.state)
    }

    pub(crate) fn clear(&self) {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let mut state = self.lock_state();
        state.entries.clear();
        state.entry_plugin_versions.clear();
        state.catalog_plugin = None;
        state.anonymous_providers.clear();
        self.publish_snapshot(&state.entries);
        self.publish_anonymous(&state.anonymous_providers);
        crate::gateway::lock(&self.pricing_lookup_cache).clear();
        crate::gateway::lock(&self.billing_mode_cache).1.clear();
        drop(state);
        let _ = zenpie_x::remove_if_exists(&self.cache_path);
    }

    pub(crate) fn set_plugin_anonymous_providers(
        &self,
        plugin_id: &str,
        provider_ids: BTreeSet<String>,
    ) {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let snapshot = {
            let mut state = self.lock_state();
            let before = state.anonymous_providers.clone();
            state
                .anonymous_providers
                .retain(|(pid, _)| pid != plugin_id);
            for prov in provider_ids {
                if !prov.is_empty() {
                    state
                        .anonymous_providers
                        .insert((plugin_id.to_string(), prov));
                }
            }
            if state.anonymous_providers == before {
                None
            } else {
                self.publish_anonymous(&state.anonymous_providers);
                Some(Self::build_cache_file(&state, now_unix_secs()))
            }
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
    }

    pub(crate) fn is_anonymous(&self, plugin_id: &str, provider_id: &str) -> bool {
        self.anonymous_snapshot()
            .contains(&(plugin_id.to_string(), provider_id.to_string()))
    }

    pub(crate) fn anonymous_snapshot(&self) -> Arc<BTreeSet<(String, String)>> {
        self.anonymous_cache.load_full()
    }

    pub(crate) fn invalidate_plugin(&self, plugin_id: &str) {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let snapshot = {
            let mut state = self.lock_state();
            let mut changed = false;
            for ((pid, _), entry_arc) in &mut state.entries {
                if pid == plugin_id && (entry_arc.fetched_at != 0 || !entry_arc.stale) {
                    let entry = Arc::make_mut(entry_arc);
                    entry.fetched_at = 0;
                    entry.stale = true;
                    changed = true;
                }
            }
            let before_versions = state.entry_plugin_versions.len();
            state
                .entry_plugin_versions
                .retain(|k, _| k.split_once('/').is_none_or(|(pid, _)| pid != plugin_id));
            if state.entry_plugin_versions.len() != before_versions {
                changed = true;
            }
            if state
                .catalog_plugin
                .as_ref()
                .is_some_and(|(pid, _)| pid == plugin_id)
            {
                state.catalog_plugin = None;
                changed = true;
            }
            if changed {
                self.publish_snapshot(&state.entries);
                Some(Self::build_cache_file(&state, now_unix_secs()))
            } else {
                None
            }
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        crate::gateway::lock(&self.billing_mode_cache)
            .1
            .retain(|(pid, _), _| pid != plugin_id);
    }

    pub(crate) fn cached_billing_mode(
        &self,
        revision: u64,
        plugin_id: &str,
        provider_id: &str,
    ) -> Option<zenpie_api::BillingMode> {
        let cache = crate::gateway::lock(&self.billing_mode_cache);
        if cache.0 != revision {
            return None;
        }
        cache
            .1
            .get(&(plugin_id.to_string(), provider_id.to_string()))
            .copied()
    }

    pub(crate) fn store_billing_mode(
        &self,
        revision: u64,
        plugin_id: &str,
        provider_id: &str,
        mode: zenpie_api::BillingMode,
    ) {
        let mut cache = crate::gateway::lock(&self.billing_mode_cache);
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        cache
            .1
            .insert((plugin_id.to_string(), provider_id.to_string()), mode);
    }

    pub(super) fn next_refresh_delay(
        &self,
        now: u64,
        active_plugins: &BTreeSet<String>,
        cfg: &GatewayConfig,
    ) -> Option<Duration> {
        let anonymous = self.anonymous_snapshot();
        let configured_plugins: BTreeSet<&String> = active_plugins
            .iter()
            .filter(|pid| {
                cfg.keypools
                    .get(*pid)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()))
                    || anonymous.iter().any(|(apid, _)| apid == *pid)
            })
            .collect();
        if configured_plugins.is_empty() {
            return None;
        }
        let entries = self.snapshot_cache.load();
        let mut earliest: Option<Duration> = None;
        let mut saw_any_entry = false;
        for entry in entries.values() {
            if !configured_plugins.contains(&entry.plugin_id)
                || !(has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry))
                    || self.is_anonymous(&entry.plugin_id, &entry.provider_id))
            {
                continue;
            }
            saw_any_entry = true;
            let age = now.saturating_sub(entry.fetched_at);
            let delay = if entry.status != ProviderModelFetchStatus::Ok
                || entry.fetched_at == 0
                || age >= self.ttl_secs
            {
                AUTO_REFRESH_POLL_INTERVAL
            } else {
                Duration::from_secs(self.ttl_secs - age)
            };
            earliest = Some(earliest.map_or(delay, |cur| cur.min(delay)));
        }
        if !saw_any_entry {
            return Some(AUTO_REFRESH_POLL_INTERVAL);
        }
        earliest
    }

    fn publish_snapshot(&self, entries: &BTreeMap<(String, String), Arc<ProviderModelsEntry>>) {
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.snapshot_cache.store(Arc::new(entries.clone()));
    }

    fn publish_anonymous(&self, anonymous: &BTreeSet<(String, String)>) {
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.anonymous_cache.store(Arc::new(anonymous.clone()));
    }

    fn build_cache_file(state: &StoreState, now: u64) -> CacheFile {
        CacheFile {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            entries: state.entries.values().map(|e| (**e).clone()).collect(),
            entry_plugin_versions: state.entry_plugin_versions.clone(),
            catalog_plugin: state.catalog_plugin.clone(),
            anonymous_providers: state.anonymous_providers.iter().cloned().collect(),
        }
    }

    fn write_cache_file(&self, snapshot: &CacheFile) {
        if let Ok(bytes) = zenpie_x::json::to_vec(snapshot) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }

    pub(crate) fn snapshot(&self, now: u64) -> ProviderModelsResponse {
        let entries = self.snapshot_cache.load();
        let mut updated_at = 0u64;
        let providers: Vec<ProviderModelsEntry> = entries
            .values()
            .map(|e| {
                let mut cloned = (**e).clone();
                updated_at = updated_at.max(cloned.fetched_at);
                cloned.stale = cloned.status == ProviderModelFetchStatus::Error
                    || cloned.fetched_at == 0
                    || now.saturating_sub(cloned.fetched_at) >= self.ttl_secs;
                cloned
            })
            .collect();
        ProviderModelsResponse {
            ttl_secs: self.ttl_secs,
            updated_at,
            providers,
            routes_added: Vec::new(),
        }
    }

    pub(crate) fn snapshot_for_active_plugins(
        &self,
        now: u64,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
    ) -> ProviderModelsResponse {
        let entries = self.snapshot_cache.load();
        let anonymous = self.anonymous_snapshot();
        let mut updated_at = 0u64;
        let mut providers = Vec::new();
        for entry in entries.values() {
            updated_at = updated_at.max(entry.fetched_at);
            if entry.status != ProviderModelFetchStatus::Unconfigured
                && !active_plugins.is_empty()
                && (!active_plugins.contains(&entry.plugin_id)
                    || !super::is_provider_configured(
                        cfg,
                        &entry.plugin_id,
                        effective_entry_pool(entry),
                        anonymous.contains(&(entry.plugin_id.clone(), entry.provider_id.clone())),
                    ))
            {
                continue;
            }
            let mut cloned = (**entry).clone();
            cloned.stale = cloned.status == ProviderModelFetchStatus::Error
                || cloned.fetched_at == 0
                || now.saturating_sub(cloned.fetched_at) >= self.ttl_secs;
            providers.push(cloned);
        }
        let mut resp = ProviderModelsResponse {
            ttl_secs: self.ttl_secs,
            updated_at,
            providers,
            routes_added: Vec::new(),
        };
        apply_visibility_and_configured_state_with_anonymous(
            &mut resp,
            cfg,
            active_plugins,
            &anonymous,
        );
        resp
    }

    pub(super) fn has_cached_models(&self, plugin_id: &str, provider_id: &str) -> bool {
        let entries = self.snapshot_cache.load();
        entries
            .get(&(plugin_id.to_string(), provider_id.to_string()))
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
        let Some(prev) = entries.get(&(plugin_id.to_string(), provider_id.to_string())) else {
            return true;
        };
        let prev_ids: BTreeSet<&str> = prev.models.iter().map(|m| m.id.as_str()).collect();
        models.iter().any(|m| !prev_ids.contains(m.id.as_str()))
    }

    pub(super) fn cached_entries_for_enrichment(
        &self,
        active_plugins: &BTreeSet<String>,
        skip_keys: &BTreeSet<(String, String)>,
    ) -> Vec<ProviderModelsEntry> {
        let entries = self.snapshot_cache.load();
        entries
            .values()
            .filter(|e| {
                active_plugins.contains(&e.plugin_id)
                    && !e.models.is_empty()
                    && !skip_keys.contains(&(e.plugin_id.clone(), e.provider_id.clone()))
            })
            .map(|e| (**e).clone())
            .collect()
    }

    pub(super) fn apply_enriched_entries(
        &self,
        updated: Vec<(String, String, Vec<ProviderModelItem>)>,
        now: u64,
    ) -> Vec<(String, String, usize, u64)> {
        if updated.is_empty() {
            return Vec::new();
        }
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (changed_entries, snapshot) = {
            let mut state = self.lock_state();
            let mut changed_entries = Vec::new();
            for (plugin_id, provider_id, models) in updated {
                if let Some(entry_arc) = state.entries.get_mut(&(plugin_id, provider_id)) {
                    let mut next = models;
                    let entry_protocols = entry_arc.protocols.clone();
                    for m in &mut next {
                        sanitize_item_schema(m, &entry_protocols);
                    }
                    if entry_arc.models != next {
                        let entry = Arc::make_mut(entry_arc);
                        entry.enabled_count = next.iter().filter(|m| m.enabled).count();
                        entry.models = next;
                        changed_entries.push((
                            entry.plugin_id.clone(),
                            entry.provider_id.clone(),
                            entry.models.len(),
                            entry.fetched_at,
                        ));
                    }
                }
            }
            let snapshot = if !changed_entries.is_empty() {
                self.publish_snapshot(&state.entries);
                Some(Self::build_cache_file(&state, now))
            } else {
                None
            };
            (changed_entries, snapshot)
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        changed_entries
    }

    pub(crate) fn resolve_plugin_for_provider(&self, provider_id: &str) -> Option<String> {
        let trimmed = provider_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let entries = self.snapshot_cache.load();
        entries
            .values()
            .find(|e| e.provider_id == trimmed)
            .map(|e| e.plugin_id.clone())
    }

    pub(crate) fn find_fallback_pricing(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        model_id: &str,
    ) -> Option<ModelPricing> {
        let entries = self.snapshot_cache.load();
        for entry in entries.values() {
            if !active_plugins.is_empty() && !active_plugins.contains(&entry.plugin_id) {
                continue;
            }
            if !cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, model_id) {
                continue;
            }
            for item in &entry.models {
                if item.id.eq_ignore_ascii_case(model_id)
                    && let Some(p) = item.pricing()
                {
                    return Some(p);
                }
            }
        }
        None
    }

    pub(crate) fn has_enabled_model(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        model_id: &str,
    ) -> bool {
        let anonymous = self.anonymous_snapshot();
        let entries = self.snapshot_cache.load();
        entries.values().any(|entry| {
            entry.status == ProviderModelFetchStatus::Ok
                && (active_plugins.is_empty()
                    || (active_plugins.contains(&entry.plugin_id)
                        && (has_configured_key(
                            cfg,
                            &entry.plugin_id,
                            effective_entry_pool(entry),
                        ) || anonymous
                            .contains(&(entry.plugin_id.clone(), entry.provider_id.clone())))))
                && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, model_id)
                && entry.models.iter().any(|m| m.id == model_id)
        })
    }

    pub(crate) fn find_model(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> Option<(String, ProviderModelItem)> {
        let entries = self.snapshot_cache.load();
        let entry = entries
            .get(&(plugin_id.to_string(), provider_id.to_string()))
            .or_else(|| {
                entries.values().find(|e| {
                    e.provider_id == provider_id
                        && (plugin_id.is_empty() || e.plugin_id == plugin_id)
                })
            })?;
        let item = entry.models.iter().find(|m| m.id == model_id)?.clone();
        let label = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        Some((label, item))
    }

    pub(crate) fn cached_catalog_pricing(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        now: u64,
    ) -> Option<Option<ModelPricing>> {
        let key = (
            plugin_id.trim().to_ascii_lowercase(),
            provider_id.trim().to_ascii_lowercase(),
            model_id.trim().to_ascii_lowercase(),
        );
        let cache = crate::gateway::lock(&self.pricing_lookup_cache);
        cache
            .get(&key)
            .filter(|(exp, _)| *exp > now)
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
        let key = (
            plugin_id.trim().to_ascii_lowercase(),
            provider_id.trim().to_ascii_lowercase(),
            model_id.trim().to_ascii_lowercase(),
        );
        let now = now_unix_secs();
        let mut cache = crate::gateway::lock(&self.pricing_lookup_cache);
        if cache.len() >= 4096 {
            cache.retain(|_, (exp, _)| *exp > now);
        }
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(key, (expires_at, pricing));
    }

    #[cfg(test)]
    pub(crate) fn find_by_provider_qualified(
        &self,
        cfg: &GatewayConfig,
        requested: &str,
    ) -> Option<(Arc<ProviderModelsEntry>, ProviderModelItem)> {
        self.find_by_provider_qualified_inner(cfg, None, requested)
    }

    pub(crate) fn find_by_provider_qualified_for_active_plugins(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        requested: &str,
    ) -> Option<(Arc<ProviderModelsEntry>, ProviderModelItem)> {
        self.find_by_provider_qualified_inner(cfg, Some(active_plugins), requested)
    }

    fn find_by_provider_qualified_inner(
        &self,
        cfg: &GatewayConfig,
        active_plugins: Option<&BTreeSet<String>>,
        requested: &str,
    ) -> Option<(Arc<ProviderModelsEntry>, ProviderModelItem)> {
        let (first, rest) = requested.trim().split_once('/')?;
        if first.is_empty() || rest.is_empty() {
            return None;
        }
        let entries = self.snapshot_cache.load();
        let is_entry_active = |entry: &ProviderModelsEntry| -> bool {
            entry.status == ProviderModelFetchStatus::Ok
                && active_plugins.is_none_or(|active| {
                    active.is_empty()
                        || (active.contains(&entry.plugin_id)
                            && (has_configured_key(
                                cfg,
                                &entry.plugin_id,
                                effective_entry_pool(entry),
                            ) || self.is_anonymous(&entry.plugin_id, &entry.provider_id)))
                })
        };
        for entry in entries.values() {
            if !is_entry_active(entry) {
                continue;
            }
            if (entry.provider_id == first || entry.pool == first)
                && let Some(model) = entry.models.iter().find(|m| m.id == rest)
                && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
            {
                return Some((Arc::clone(entry), model.clone()));
            }
        }
        if let Some((provider_id, model_id)) = rest.split_once('/')
            && !provider_id.is_empty()
            && !model_id.is_empty()
            && let Some(entry) = entries.get(&(first.to_string(), provider_id.to_string()))
            && is_entry_active(entry)
            && let Some(model) = entry.models.iter().find(|m| m.id == model_id)
            && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
        {
            return Some((Arc::clone(entry), model.clone()));
        }
        None
    }

    pub(crate) fn is_stale(&self, plugin_id: &str, provider_id: &str, now: u64) -> bool {
        let entries = self.snapshot_cache.load();
        let Some(entry) = entries.get(&(plugin_id.to_string(), provider_id.to_string())) else {
            return true;
        };
        entry.fetched_at == 0
            || now.saturating_sub(entry.fetched_at) >= self.ttl_secs
            || entry.status == ProviderModelFetchStatus::Error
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
        let Some(cur_ver) = current_plugin_version
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            return false;
        };
        let state = self.lock_state();
        state
            .entry_plugin_versions
            .get(&entry_version_key(plugin_id, provider_id))
            .is_some_and(|prev_ver| prev_ver != cur_ver)
    }

    pub(crate) fn catalog_plugin_changed(&self, plugin_id: &str, version: &str) -> bool {
        let pid = plugin_id.trim();
        let ver = version.trim();
        if pid.is_empty() || ver.is_empty() {
            return false;
        }
        let state = self.lock_state();
        state
            .catalog_plugin
            .as_ref()
            .is_none_or(|(prev_id, prev_ver)| prev_id != pid || prev_ver != ver)
    }

    pub(crate) fn record_catalog_plugin(&self, plugin_id: &str, version: &str, now: u64) {
        let pid = plugin_id.trim();
        let ver = version.trim();
        if pid.is_empty() || ver.is_empty() {
            return;
        }
        let next = Some((pid.to_string(), ver.to_string()));
        let _persist = crate::gateway::lock(&self.persist_lock);
        let snapshot = {
            let mut state = self.lock_state();
            if state.catalog_plugin == next {
                return;
            }
            state.catalog_plugin = next;
            Self::build_cache_file(&state, now)
        };
        self.write_cache_file(&snapshot);
    }

    pub(crate) fn retain_plugins(
        &self,
        active_plugins: &BTreeSet<String>,
    ) -> Vec<(String, String)> {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (evicted, snapshot) = {
            let mut state = self.lock_state();
            let before_versions = state.entry_plugin_versions.len();
            let before_anon = state.anonymous_providers.len();
            let mut evicted = Vec::new();
            state.entries.retain(|(plugin_id, provider_id), _| {
                let keep = active_plugins.contains(plugin_id);
                if !keep {
                    evicted.push((plugin_id.clone(), provider_id.clone()));
                }
                keep
            });
            state.entry_plugin_versions.retain(|key, _| {
                key.split_once('/')
                    .is_some_and(|(plugin_id, _)| active_plugins.contains(plugin_id))
            });
            state
                .anonymous_providers
                .retain(|(plugin_id, _)| active_plugins.contains(plugin_id));
            let entries_changed = !evicted.is_empty();
            let versions_changed = state.entry_plugin_versions.len() != before_versions;
            let anon_changed = state.anonymous_providers.len() != before_anon;
            if entries_changed {
                self.publish_snapshot(&state.entries);
            }
            if anon_changed {
                self.publish_anonymous(&state.anonymous_providers);
            }
            let snapshot = (entries_changed || versions_changed || anon_changed)
                .then(|| Self::build_cache_file(&state, now_unix_secs()));
            (evicted, snapshot)
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        evicted
    }

    pub(crate) fn remove_entry(&self, plugin_id: &str, provider_id: &str) -> bool {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (changed, snapshot) = {
            let mut state = self.lock_state();
            let changed = state
                .entries
                .remove(&(plugin_id.to_string(), provider_id.to_string()))
                .is_some();
            let version_removed = state
                .entry_plugin_versions
                .remove(&entry_version_key(plugin_id, provider_id))
                .is_some();
            if changed {
                self.publish_snapshot(&state.entries);
            }
            let snapshot = (changed || version_removed)
                .then(|| Self::build_cache_file(&state, now_unix_secs()));
            (changed, snapshot)
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        changed
    }

    pub(crate) fn remove_pool(&self, plugin_id: &str, pool: &str) -> usize {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (removed, snapshot) = {
            let mut state = self.lock_state();
            let before = state.entries.len();
            let mut removed_keys = Vec::new();
            state.entries.retain(|(pid, prov), entry| {
                let drop = entry.plugin_id == plugin_id
                    && (effective_entry_pool(entry) == pool || entry.provider_id == pool);
                if drop {
                    removed_keys.push(entry_version_key(pid, prov));
                }
                !drop
            });
            for key in removed_keys {
                state.entry_plugin_versions.remove(&key);
            }
            let removed = before.saturating_sub(state.entries.len());
            let snapshot = if removed > 0 {
                self.publish_snapshot(&state.entries);
                Some(Self::build_cache_file(&state, now_unix_secs()))
            } else {
                None
            };
            (removed, snapshot)
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        removed
    }

    #[cfg(test)]
    pub(crate) fn record_result(
        &self,
        meta: ProviderMeta<'_>,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
        latency_ms: u64,
        now: u64,
    ) -> (ProviderModelsEntry, bool) {
        self.record_result_with_version(meta, None, outcome, latency_ms, now)
    }

    pub(crate) fn record_result_with_version(
        &self,
        meta: ProviderMeta<'_>,
        plugin_version: Option<&str>,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
        latency_ms: u64,
        now: u64,
    ) -> (ProviderModelsEntry, bool) {
        let key = (meta.plugin_id.to_string(), meta.provider_id.to_string());
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (entry, changed, snapshot) = {
            let mut state = self.lock_state();
            let prev = state.entries.get(&key).cloned();
            let (mut entry, changed, succeeded) = match outcome {
                Ok(mut models) => {
                    for m in &mut models {
                        sanitize_item_schema(m, meta.protocols);
                    }
                    let (added, removed) = prev
                        .as_ref()
                        .map(|p| diff_model_ids(&p.models, &models))
                        .unwrap_or_else(|| {
                            (models.iter().map(|m| m.id.clone()).collect(), Vec::new())
                        });
                    let changed = !added.is_empty()
                        || !removed.is_empty()
                        || prev.as_ref().is_none_or(|p| {
                            p.status != ProviderModelFetchStatus::Ok || p.models != models
                        });
                    let enabled_count = models.iter().filter(|m| m.enabled).count();
                    (
                        ProviderModelsEntry {
                            plugin_id: meta.plugin_id.to_string(),
                            provider_id: meta.provider_id.to_string(),
                            label: meta.label.to_string(),
                            pool: meta.pool.to_string(),
                            protocols: meta.protocols.to_vec(),
                            status: ProviderModelFetchStatus::Ok,
                            models,
                            fetched_at: now,
                            stale: false,
                            error: None,
                            latency_ms,
                            added,
                            removed,
                            selection_mode: "all".into(),
                            enabled_count,
                            preferred_protocol: None,
                        },
                        changed,
                        true,
                    )
                }
                Err((status, message)) => {
                    let preserved_models =
                        prev.as_ref().map(|p| p.models.clone()).unwrap_or_default();
                    let preserved_at = prev.as_ref().map_or(0, |p| p.fetched_at);
                    let enabled_count = preserved_models.iter().filter(|m| m.enabled).count();
                    (
                        ProviderModelsEntry {
                            plugin_id: meta.plugin_id.to_string(),
                            provider_id: meta.provider_id.to_string(),
                            label: meta.label.to_string(),
                            pool: meta.pool.to_string(),
                            protocols: meta.protocols.to_vec(),
                            status,
                            models: preserved_models,
                            fetched_at: preserved_at,
                            stale: true,
                            error: Some(message),
                            latency_ms,
                            added: Vec::new(),
                            removed: Vec::new(),
                            selection_mode: prev
                                .as_ref()
                                .map(|p| p.selection_mode.clone())
                                .unwrap_or_else(|| "all".into()),
                            enabled_count,
                            preferred_protocol: None,
                        },
                        false,
                        false,
                    )
                }
            };
            sanitize_entry(&mut entry);
            let stored = Arc::new(entry.clone());
            state.entries.insert(key, stored);
            if succeeded && let Some(ver) = plugin_version.map(str::trim).filter(|v| !v.is_empty())
            {
                state.entry_plugin_versions.insert(
                    entry_version_key(meta.plugin_id, meta.provider_id),
                    ver.to_string(),
                );
            }
            self.publish_snapshot(&state.entries);
            let snapshot = Self::build_cache_file(&state, now);
            (entry, changed, snapshot)
        };
        self.write_cache_file(&snapshot);
        (entry, changed)
    }
}

#[cfg(test)]
mod tests;
