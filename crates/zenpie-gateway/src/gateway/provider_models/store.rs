//! 供应商模型目录 SWR 磁盘缓存、SingleFlight 并发去重与状态存储。

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_core::config::GatewayConfig;
use zenpie_x::now_unix_secs;

use super::models_dev::{ModelsDevCache, enrich_item_reasoning};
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
pub(super) const ROUTER_CORE_ID: &str = "router-core";

/// 手动或自动刷新的筛选与行为参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshFilter {
    /// 限定只刷新某个插件；为空时覆盖全部活跃 `provider` 插件。
    pub(crate) plugin_id: Option<String>,
    /// 限定只刷新某个 provider；为空时覆盖匹配插件下的全部已配置 provider。
    pub(crate) provider_id: Option<String>,
    /// 是否将新发现模型增量同步到 `router-core` 路由（仅追加缺失项，默认 `true`）。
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

/// 同键并发去重器（复用 `zenpie-host` 同款 `watch::channel` 模式）。
type FlightVal<T> = Option<Result<T, String>>;
type FlightsMap<T> = Mutex<BTreeMap<String, watch::Receiver<FlightVal<T>>>>;

#[derive(Debug)]
pub(super) struct SingleFlight<T>(FlightsMap<T>);

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct FlightLeader<'a, T> {
    flights: &'a FlightsMap<T>,
    key: String,
    tx: watch::Sender<FlightVal<T>>,
}

impl<T> Drop for FlightLeader<'_, T> {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx
                .send_replace(Some(Err("模型刷新任务已取消".to_string())));
        }
        self.flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl<T: Clone> SingleFlight<T> {
    pub(super) async fn run(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        let (leader, mut rx) = {
            let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = map.get(key) {
                (None, existing.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(key.to_string(), rx.clone());
                (
                    Some(FlightLeader {
                        flights: &self.0,
                        key: key.to_string(),
                        tx,
                    }),
                    rx,
                )
            }
        };
        if let Some(leader) = leader {
            let out = fetch.await;
            leader.tx.send_replace(Some(out.clone()));
            return out;
        }
        rx.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|v| v.clone())
            .unwrap_or_else(|| Err("模型刷新任务已取消".to_string()))
    }
}

/// 网关级供应商模型目录缓存与去重管理器。
#[derive(Debug)]
pub(crate) struct ProviderModelsStore {
    cache_path: PathBuf,
    ttl_secs: u64,
    entries: Mutex<BTreeMap<(String, String), ProviderModelsEntry>>,
    pub(super) flights: SingleFlight<ProviderModelsEntry>,
    pub(super) models_dev: Arc<ModelsDevCache>,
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
            for entry in parsed.entries {
                if !entry.plugin_id.is_empty() && !entry.provider_id.is_empty() {
                    entries.insert((entry.plugin_id.clone(), entry.provider_id.clone()), entry);
                }
            }
        }
        Self {
            cache_path,
            ttl_secs,
            entries: Mutex::new(entries),
            flights: SingleFlight::default(),
            models_dev: Arc::new(ModelsDevCache::open(cache_dir)),
        }
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), ProviderModelsEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 零阻塞读取当前磁盘/内存缓存快照，实时计算 `stale` 标记，并应用 Tier 2 推理档位兜底。
    pub(crate) fn snapshot(&self, now: u64) -> ProviderModelsResponse {
        let entries = self.lock_entries();
        let mut updated_at = 0u64;
        let providers: Vec<ProviderModelsEntry> = entries
            .values()
            .cloned()
            .map(|mut e| {
                updated_at = updated_at.max(e.fetched_at);
                e.stale = e.status == ProviderModelFetchStatus::Error
                    || e.fetched_at == 0
                    || now.saturating_sub(e.fetched_at) >= self.ttl_secs;
                let entry_plugin_id = e.plugin_id.clone();
                let entry_provider_id = e.provider_id.clone();
                let entry_protocols = e.protocols.clone();
                for m in &mut e.models {
                    enrich_item_reasoning(
                        m,
                        &entry_plugin_id,
                        &entry_provider_id,
                        &entry_protocols,
                        Some(&self.models_dev),
                    );
                }
                e.enabled_count = e.models.iter().filter(|m| m.enabled).count();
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

    /// 按 `provider_id` 反查所属 `plugin_id`（用于兼容缺省 `plugin` 字段的旧路由候选）。
    pub(crate) fn resolve_plugin_for_provider(&self, provider_id: &str) -> Option<String> {
        let trimmed = provider_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let entries = self.lock_entries();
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
        let entries = self.lock_entries();
        let entry = entries
            .get(&(plugin_id.to_string(), provider_id.to_string()))
            .or_else(|| {
                entries.values().find(|e| {
                    e.provider_id == provider_id
                        && (plugin_id.is_empty() || e.plugin_id == plugin_id)
                })
            })?;
        let mut item = entry.models.iter().find(|m| m.id == model_id)?.clone();
        enrich_item_reasoning(
            &mut item,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.protocols,
            Some(&self.models_dev),
        );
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
        let entries = self.lock_entries();
        let is_entry_active = |entry: &ProviderModelsEntry| -> bool {
            entry.status == ProviderModelFetchStatus::Ok
                && !(active_plugins.contains(&entry.plugin_id)
                    && !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry)))
        };
        // 1. Primary unambiguous match: `{provider_id}/{model_id}` (works even when `model_id` contains `/`)
        for entry in entries.values() {
            if !is_entry_active(entry) {
                continue;
            }
            if (entry.provider_id == first || entry.pool == first)
                && let Some(model) = entry.models.iter().find(|m| m.id == rest)
                && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
            {
                let mut m = model.clone();
                enrich_item_reasoning(
                    &mut m,
                    &entry.plugin_id,
                    &entry.provider_id,
                    &entry.protocols,
                    Some(&self.models_dev),
                );
                return Some((entry.clone(), m));
            }
        }
        // 2. Secondary explicit match: `{plugin_id}/{provider_id}/{model_id}`
        if let Some((provider_id, model_id)) = rest.split_once('/')
            && !provider_id.is_empty()
            && !model_id.is_empty()
            && let Some(entry) = entries.get(&(first.to_string(), provider_id.to_string()))
            && is_entry_active(entry)
            && let Some(model) = entry.models.iter().find(|m| m.id == model_id)
            && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
        {
            let mut m = model.clone();
            enrich_item_reasoning(
                &mut m,
                &entry.plugin_id,
                &entry.provider_id,
                &entry.protocols,
                Some(&self.models_dev),
            );
            return Some((entry.clone(), m));
        }
        None
    }

    /// 判断某供应商条目是否已缺失或超过 Fresh TTL。
    pub(crate) fn is_stale(&self, plugin_id: &str, provider_id: &str, now: u64) -> bool {
        let entries = self.lock_entries();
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
            entries.len() != before
        };
        if changed {
            self.persist(now_unix_secs());
        }
    }

    /// 移除指定 `(plugin_id, provider_id)` 的陈旧缓存条目（例如该供应商已清空 KeyPool）。
    pub(crate) fn remove_entry(&self, plugin_id: &str, provider_id: &str) -> bool {
        let changed = {
            let mut entries = self.lock_entries();
            entries
                .remove(&(plugin_id.to_string(), provider_id.to_string()))
                .is_some()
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
            before.saturating_sub(entries.len())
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
            let (entry, changed) = match outcome {
                Ok(models) => {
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
                        },
                        false,
                    )
                }
            };
            entries.insert(key, entry.clone());
            (entry, changed)
        };
        self.persist(now);
        (entry, changed)
    }

    fn persist(&self, now: u64) {
        let snapshot = {
            let entries = self.lock_entries();
            CacheFile {
                schema_version: CACHE_SCHEMA_VERSION,
                updated_at: now,
                entries: entries.values().cloned().collect(),
            }
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }
}
