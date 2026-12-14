//! 供应商模型目录 SWR 磁盘缓存、SingleFlight 并发去重与状态存储。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_core::config::GatewayConfig;
use zenpie_x::{SingleFlight, now_unix_secs};

use super::reasoning::sanitize_item_schema;
use super::routes_sync::{
    apply_visibility_and_configured_state, diff_model_ids, effective_entry_pool, has_configured_key,
};

/// 模型目录缓存的 Fresh TTL（30 分钟）。
pub(crate) const PROVIDER_MODELS_TTL_SECS: u64 = 30 * 60;
/// 后台自动刷新检查周期（5 分钟扫描一次，首次扫描在启动满一个周期后执行，只对过期且已绑 Key 的供应商发请求）。
pub(crate) const AUTO_REFRESH_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// 单个插件 `provider.list-providers` 超时预算。
pub(super) const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 单个供应商 `provider.models` 超时预算（单供应商隔离，避免慢上游拖垮全局刷新）。
pub(super) const PROVIDER_MODELS_BUDGET: Duration = Duration::from_secs(15);
const CACHE_SCHEMA_VERSION: u32 = 1;
pub(super) const CACHE_FILENAME: &str = "provider-models.json";

/// 手动或自动刷新的筛选与行为参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshFilter {
    /// 限定只刷新某个插件；为空时覆盖全部活跃 `provider` 插件。
    pub(crate) plugin_id: Option<String>,
    /// 限定只刷新某个 provider；为空时覆盖匹配插件下的全部已配置 provider。
    pub(crate) provider_id: Option<String>,
    /// 是否将新发现模型增量同步到 `Slot::Router` 路由（仅追加缺失项，默认 `true`）。
    pub(crate) sync_routes: bool,
    /// 为 `true` 时绕过 Fresh TTL 强制向上游拉取；自动刷新设为 `false`。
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
}

pub(super) type RawModelsFetchResult = (
    u64,
    Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
);

/// 网关级供应商模型目录缓存与去重管理器（写时规范化 + `ArcSwap` 无锁读快照）。
#[derive(Debug)]
pub(crate) struct ProviderModelsStore {
    cache_path: PathBuf,
    ttl_secs: u64,
    entries: Mutex<BTreeMap<(String, String), ProviderModelsEntry>>,
    snapshot_cache: ArcSwap<BTreeMap<(String, String), ProviderModelsEntry>>,
    pub(super) flights: SingleFlight<RawModelsFetchResult>,
    pub(super) catalog_refresh_flight: SingleFlight<()>,
}

/// 记录单次模型目录拉取结果时的供应商元信息。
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
    /// 从 `<cache_dir>/provider-models.json` 加载已有缓存；缺失或损坏时平滑回退为空缓存。
    pub(crate) fn open(cache_dir: &Path) -> Self {
        Self::open_with_ttl(cache_dir, PROVIDER_MODELS_TTL_SECS)
    }

    /// 指定 Fresh TTL 打开缓存（便于测试短 TTL）。
    pub(crate) fn open_with_ttl(cache_dir: &Path, ttl_secs: u64) -> Self {
        let cache_path = cache_dir.join(CACHE_FILENAME);
        let mut entries = BTreeMap::new();
        if let Ok(raw) = std::fs::read(&cache_path)
            && let Ok(parsed) = serde_json::from_slice::<CacheFile>(&raw)
            && parsed.schema_version == CACHE_SCHEMA_VERSION
        {
            for mut entry in parsed.entries {
                if !entry.plugin_id.is_empty() && !entry.provider_id.is_empty() {
                    sanitize_entry(&mut entry);
                    entries.insert((entry.plugin_id.clone(), entry.provider_id.clone()), entry);
                }
            }
        }
        let snapshot_cache = ArcSwap::from_pointee(entries.clone());
        Self {
            cache_path,
            ttl_secs,
            entries: Mutex::new(entries),
            snapshot_cache,
            flights: SingleFlight::default(),
            catalog_refresh_flight: SingleFlight::default(),
        }
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), ProviderModelsEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish_snapshot(&self, entries: &BTreeMap<(String, String), ProviderModelsEntry>) {
        self.snapshot_cache.store(Arc::new(entries.clone()));
    }

    /// 无锁零阻塞读取当前内存缓存快照，实时计算 `stale` 标记（模型规范化已在写路径完成）。
    pub(crate) fn snapshot(&self, now: u64) -> ProviderModelsResponse {
        let entries = self.snapshot_cache.load();
        let mut updated_at = 0u64;
        let providers: Vec<ProviderModelsEntry> = entries
            .values()
            .cloned()
            .map(|mut e| {
                updated_at = updated_at.max(e.fetched_at);
                e.stale = e.status == ProviderModelFetchStatus::Error
                    || e.fetched_at == 0
                    || now.saturating_sub(e.fetched_at) >= self.ttl_secs;
                e
            })
            .collect();
        ProviderModelsResponse {
            ttl_secs: self.ttl_secs,
            updated_at,
            providers,
            routes_added: Vec::new(),
        }
    }

    /// 零阻塞读取缓存快照，同时剔除已激活 provider 插件中未配置 KeyPool 的陈旧缓存条目，
    /// 并叠加 `GatewayConfig::model_visibility` 计算每条模型的 `enabled`、`selection_mode` 与 `enabled_count`。
    pub(crate) fn snapshot_for_active_plugins(
        &self,
        now: u64,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
    ) -> ProviderModelsResponse {
        let mut resp = self.snapshot(now);
        apply_visibility_and_configured_state(&mut resp, cfg, active_plugins);
        resp
    }

    /// 判断指定 `(plugin_id, provider_id)` 在缓存中是否已存在非空模型目录。
    pub(super) fn has_cached_models(&self, plugin_id: &str, provider_id: &str) -> bool {
        let entries = self.snapshot_cache.load();
        entries
            .get(&(plugin_id.to_string(), provider_id.to_string()))
            .is_some_and(|e| !e.models.is_empty())
    }

    /// 提取需重新通过目录插件富化的活跃缓存条目（排除本次刚重新拉取的键）。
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
            .cloned()
            .collect()
    }

    /// 将经目录插件批量富化后的模型列表回写缓存并落盘。
    pub(super) fn apply_enriched_entries(
        &self,
        updated: Vec<(String, String, Vec<ProviderModelItem>)>,
        now: u64,
    ) {
        if updated.is_empty() {
            return;
        }
        let changed = {
            let mut entries = self.lock_entries();
            let mut any_changed = false;
            for (plugin_id, provider_id, models) in updated {
                if let Some(entry) = entries.get_mut(&(plugin_id, provider_id)) {
                    let mut next = models;
                    let entry_protocols = entry.protocols.clone();
                    for m in &mut next {
                        sanitize_item_schema(m, &entry_protocols);
                    }
                    if entry.models != next {
                        entry.enabled_count = next.iter().filter(|m| m.enabled).count();
                        entry.models = next;
                        any_changed = true;
                    }
                }
            }
            if any_changed {
                self.publish_snapshot(&entries);
            }
            any_changed
        };
        if changed {
            self.persist(now);
        }
    }

    /// 按 `provider_id` 反查所属 `plugin_id`（用于兼容缺省 `plugin` 字段的旧路由候选）。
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

    /// 按 `(plugin_id, provider_id, model_id)` 查找模型元数据及所属供应商展示名。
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

    /// 解析 provider-qualified 模型标识（`{provider_id}/{model_id}` 或 `{plugin_id}/{provider_id}/{model_id}`），
    /// 仅匹配当前已启用的供应商模型。
    #[cfg(test)]
    pub(crate) fn find_by_provider_qualified(
        &self,
        cfg: &GatewayConfig,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
        self.find_by_provider_qualified_for_active_plugins(cfg, &BTreeSet::new(), requested)
    }

    /// 解析 provider-qualified 模型标识，同时拒绝未配置 KeyPool 的活跃 provider 插件条目。
    pub(crate) fn find_by_provider_qualified_for_active_plugins(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
        let (first, rest) = requested.trim().split_once('/')?;
        if first.is_empty() || rest.is_empty() {
            return None;
        }
        let entries = self.snapshot_cache.load();
        let is_entry_active = |entry: &ProviderModelsEntry| -> bool {
            entry.status == ProviderModelFetchStatus::Ok
                && !(active_plugins.contains(&entry.plugin_id)
                    && !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry)))
        };
        for entry in entries.values() {
            if !is_entry_active(entry) {
                continue;
            }
            if (entry.provider_id == first || entry.pool == first)
                && let Some(model) = entry.models.iter().find(|m| m.id == rest)
                && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
            {
                return Some((entry.clone(), model.clone()));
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
            return Some((entry.clone(), model.clone()));
        }
        None
    }

    /// 判断某供应商条目是否已缺失或超过 Fresh TTL。
    pub(crate) fn is_stale(&self, plugin_id: &str, provider_id: &str, now: u64) -> bool {
        let entries = self.snapshot_cache.load();
        let Some(entry) = entries.get(&(plugin_id.to_string(), provider_id.to_string())) else {
            return true;
        };
        entry.fetched_at == 0
            || now.saturating_sub(entry.fetched_at) >= self.ttl_secs
            || entry.status == ProviderModelFetchStatus::Error
    }

    /// 清理已卸载或已停用插件的陈旧缓存条目。
    pub(crate) fn retain_plugins(&self, active_plugins: &BTreeSet<String>) {
        let changed = {
            let mut entries = self.lock_entries();
            let before = entries.len();
            entries.retain(|(plugin_id, _), _| active_plugins.contains(plugin_id));
            let changed = entries.len() != before;
            if changed {
                self.publish_snapshot(&entries);
            }
            changed
        };
        if changed {
            self.persist(now_unix_secs());
        }
    }

    /// 移除指定 `(plugin_id, provider_id)` 的陈旧缓存条目（例如该供应商已清空 KeyPool）。
    pub(crate) fn remove_entry(&self, plugin_id: &str, provider_id: &str) -> bool {
        let changed = {
            let mut entries = self.lock_entries();
            let changed = entries
                .remove(&(plugin_id.to_string(), provider_id.to_string()))
                .is_some();
            if changed {
                self.publish_snapshot(&entries);
            }
            changed
        };
        if changed {
            self.persist(now_unix_secs());
        }
        changed
    }

    /// 移除绑定指定 `(plugin_id, pool)` 的全部缓存条目（KeyPool 清空时调用，避免未配置供应商残留模型）。
    pub(crate) fn remove_pool(&self, plugin_id: &str, pool: &str) -> usize {
        let removed = {
            let mut entries = self.lock_entries();
            let before = entries.len();
            entries.retain(|_, entry| {
                !(entry.plugin_id == plugin_id
                    && (effective_entry_pool(entry) == pool || entry.provider_id == pool))
            });
            let removed = before.saturating_sub(entries.len());
            if removed > 0 {
                self.publish_snapshot(&entries);
            }
            removed
        };
        if removed > 0 {
            self.persist(now_unix_secs());
        }
        removed
    }

    /// 写入一次拉取结果（失败时保留最近一次成功目录，计算 `added`/`removed` 差异并原子落盘）。
    ///
    /// 返回 `(最新条目, 模型集合是否发生变化)`。
    pub(crate) fn record_result(
        &self,
        meta: ProviderMeta<'_>,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
        latency_ms: u64,
        now: u64,
    ) -> (ProviderModelsEntry, bool) {
        let key = (meta.plugin_id.to_string(), meta.provider_id.to_string());
        let (entry, changed) = {
            let mut entries = self.lock_entries();
            let prev = entries.get(&key).cloned();
            let (mut entry, changed) = match outcome {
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
                        || prev
                            .as_ref()
                            .is_none_or(|p| p.status != ProviderModelFetchStatus::Ok);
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
                    )
                }
            };
            sanitize_entry(&mut entry);
            entries.insert(key, entry.clone());
            self.publish_snapshot(&entries);
            (entry, changed)
        };
        self.persist(now);
        (entry, changed)
    }

    fn persist(&self, now: u64) {
        let entries = self.snapshot_cache.load();
        let snapshot = CacheFile {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            entries: entries.values().cloned().collect(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }
}
