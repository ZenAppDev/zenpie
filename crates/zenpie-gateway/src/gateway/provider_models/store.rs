//! 供应商模型目录 SWR 磁盘缓存、SingleFlight 并发去重与状态存储。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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
/// 后台自动刷新首次启动延迟（避开冷启动首帧后尽快检查缺失、过期或插件版本变更的已绑 Key 供应商）。
pub(crate) const AUTO_REFRESH_INITIAL_DELAY: Duration = Duration::from_secs(3);
/// 后台自动刷新检查周期（5 分钟扫描一次，只对过期或版本变更且已绑 Key 的供应商发请求）。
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
    /// 各 `(plugin_id, provider_id)` 上次成功拉取时的 provider 插件版本（键为 `"{plugin_id}/{provider_id}"`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    entry_plugin_versions: BTreeMap<String, String>,
    /// 上次参与批量富化的活跃 `model-catalog` 工具插件 `(plugin_id, version)`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_plugin: Option<(String, String)>,
}

#[derive(Debug, Default)]
struct StoreState {
    entries: BTreeMap<(String, String), ProviderModelsEntry>,
    entry_plugin_versions: BTreeMap<String, String>,
    catalog_plugin: Option<(String, String)>,
}

fn entry_version_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{plugin_id}/{provider_id}")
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
    persist_lock: Mutex<()>,
    state: Mutex<StoreState>,
    snapshot_cache: ArcSwap<BTreeMap<(String, String), ProviderModelsEntry>>,
    pub(super) flights: SingleFlight<RawModelsFetchResult>,
    pub(super) catalog_refresh_flight: SingleFlight<bool>,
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
        let mut entry_plugin_versions = BTreeMap::new();
        let mut catalog_plugin = None;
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
            for (k, v) in parsed.entry_plugin_versions {
                if !k.is_empty() && !v.is_empty() {
                    entry_plugin_versions.insert(k, v);
                }
            }
            catalog_plugin = parsed
                .catalog_plugin
                .filter(|(pid, ver)| !pid.is_empty() && !ver.is_empty());
        }
        let snapshot_cache = ArcSwap::from_pointee(entries.clone());
        Self {
            cache_path,
            ttl_secs,
            persist_lock: Mutex::new(()),
            state: Mutex::new(StoreState {
                entries,
                entry_plugin_versions,
                catalog_plugin,
            }),
            snapshot_cache,
            flights: SingleFlight::default(),
            catalog_refresh_flight: SingleFlight::default(),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, StoreState> {
        crate::gateway::lock(&self.state)
    }

    /// 清空全部内存模型目录缓存与磁盘缓存文件（供管理面 `clear_cache` 保持内存与磁盘一致）。
    pub(crate) fn clear(&self) {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let mut state = self.lock_state();
        state.entries.clear();
        state.entry_plugin_versions.clear();
        state.catalog_plugin = None;
        self.publish_snapshot(&state.entries);
        drop(state);
        let _ = zenpie_x::remove_if_exists(&self.cache_path);
    }

    /// 计算下一次需要执行模型目录刷新的精确等待时长（紧跟 `refresh_models()` 之后调用）：
    /// - 无任何已配置密钥的活跃 provider 插件时返回 `None`（后台任务纯事件挂起，零轮询）；
    /// - 存在非 `Ok`（`Error` / `Unconfigured` / `Unsupported`）、`fetched_at == 0` 或仍处于过期态（本次刷新未覆盖）的条目时按 `AUTO_REFRESH_POLL_INTERVAL` 退避，避免 1 Hz 空转；
    /// - 否则精确休眠至最早过期的 Fresh TTL 时刻。
    pub(super) fn next_refresh_delay(
        &self,
        now: u64,
        active_plugins: &BTreeSet<String>,
        cfg: &GatewayConfig,
    ) -> Option<Duration> {
        let configured_plugins: BTreeSet<&String> = active_plugins
            .iter()
            .filter(|pid| {
                cfg.keypools
                    .get(*pid)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()))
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
                || !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry))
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

    fn publish_snapshot(&self, entries: &BTreeMap<(String, String), ProviderModelsEntry>) {
        self.snapshot_cache.store(Arc::new(entries.clone()));
    }

    fn build_cache_file(state: &StoreState, now: u64) -> CacheFile {
        CacheFile {
            schema_version: CACHE_SCHEMA_VERSION,
            updated_at: now,
            entries: state.entries.values().cloned().collect(),
            entry_plugin_versions: state.entry_plugin_versions.clone(),
            catalog_plugin: state.catalog_plugin.clone(),
        }
    }

    fn write_cache_file(&self, snapshot: &CacheFile) {
        if let Ok(bytes) = serde_json::to_vec_pretty(snapshot) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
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

    /// 判断本次拉取的模型列表中是否包含缓存里尚未出现的新模型 ID（含首次发现该供应商）。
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
    ///
    /// 返回实际发生模型元数据变更的条目列表 `(plugin_id, provider_id, count, fetched_at)`，
    /// 供调用方精准发射 `provider.models_updated` SSE 事件。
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
                if let Some(entry) = state.entries.get_mut(&(plugin_id, provider_id)) {
                    let mut next = models;
                    let entry_protocols = entry.protocols.clone();
                    for m in &mut next {
                        sanitize_item_schema(m, &entry_protocols);
                    }
                    if entry.models != next {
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
        self.find_by_provider_qualified_inner(cfg, None, requested)
    }

    /// 解析 provider-qualified 模型标识，同时拒绝未激活或未配置 KeyPool 的 provider 插件条目。
    pub(crate) fn find_by_provider_qualified_for_active_plugins(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
        self.find_by_provider_qualified_inner(cfg, Some(active_plugins), requested)
    }

    fn find_by_provider_qualified_inner(
        &self,
        cfg: &GatewayConfig,
        active_plugins: Option<&BTreeSet<String>>,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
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
                            && has_configured_key(
                                cfg,
                                &entry.plugin_id,
                                effective_entry_pool(entry),
                            ))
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

    /// 判断某供应商条目是否已过期，或所属 `provider` 插件已升级到不同于上次拉取的版本。
    ///
    /// - 对尚未记录过版本的遗留缓存文件（`prev_ver == None`）保持向后兼容，仅按 Fresh TTL 判定；
    /// - 仅当已记录版本与当前活跃版本明确不一致时，才提前判为陈旧并触发后台自动刷新。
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

    /// 判断当前活跃的 `model-catalog` 工具插件（ID 或版本）是否相对上次富化发生变化。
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

    /// 记录最近一次完成批量富化的活跃 `model-catalog` 工具插件版本（仅变更时落盘）。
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

    /// 清理已卸载或已停用插件的陈旧缓存条目，返回被驱逐的 `(plugin_id, provider_id)` 列表。
    pub(crate) fn retain_plugins(
        &self,
        active_plugins: &BTreeSet<String>,
    ) -> Vec<(String, String)> {
        let _persist = crate::gateway::lock(&self.persist_lock);
        let (evicted, snapshot) = {
            let mut state = self.lock_state();
            let before_versions = state.entry_plugin_versions.len();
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
            let entries_changed = !evicted.is_empty();
            let versions_changed = state.entry_plugin_versions.len() != before_versions;
            if entries_changed {
                self.publish_snapshot(&state.entries);
            }
            let snapshot = (entries_changed || versions_changed)
                .then(|| Self::build_cache_file(&state, now_unix_secs()));
            (evicted, snapshot)
        };
        if let Some(snapshot) = snapshot {
            self.write_cache_file(&snapshot);
        }
        evicted
    }

    /// 移除指定 `(plugin_id, provider_id)` 的陈旧缓存条目（例如该供应商已清空 KeyPool）。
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

    /// 移除绑定指定 `(plugin_id, pool)` 的全部缓存条目（KeyPool 清空时调用，避免未配置供应商残留模型）。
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

    /// 写入一次拉取结果（失败时保留最近一次成功目录，计算 `added`/`removed` 差异并原子落盘）。
    ///
    /// 返回 `(最新条目, 模型列表或元数据是否发生变化)`。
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

    /// 写入一次拉取结果并可选记录当前 `provider` 插件版本号（成功时更新版本基线，失败时保持原版本基线）。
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
            state.entries.insert(key, entry.clone());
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
mod tests {
    use zenpie_core::config::NewPoolKey;
    use zenpie_core::crypto::MasterKey;

    use super::*;

    fn configured_cfg(plugin_id: &str, pool: &str) -> GatewayConfig {
        let key = MasterKey::from_bytes([9u8; 32]);
        let mut cfg = GatewayConfig::default();
        cfg.add_pool_key(
            &key,
            plugin_id,
            pool,
            NewPoolKey {
                label: "k1",
                secret: "sk-test-0001",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add key");
        cfg
    }

    #[test]
    fn next_refresh_delay_backs_off_non_ok_and_stale_entries_without_1hz_spin() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = ProviderModelsStore::open_with_ttl(tmp.path(), 900);
        let active = BTreeSet::from(["provider-alpha".to_string()]);
        let cfg = configured_cfg("provider-alpha", "alpha");

        // 0 configured active plugins -> park indefinitely (None).
        assert_eq!(
            store.next_refresh_delay(1_000, &active, &GatewayConfig::default()),
            None
        );

        let meta = ProviderMeta {
            plugin_id: "provider-alpha",
            provider_id: "alpha",
            label: "Alpha",
            pool: "alpha",
            protocols: &[],
        };
        store.record_result(
            meta,
            Ok(vec![ProviderModelItem {
                id: "m1".into(),
                enabled: true,
                ..Default::default()
            }]),
            10,
            1_000,
        );

        // Fresh Ok entry -> exact remaining TTL.
        assert_eq!(
            store.next_refresh_delay(1_100, &active, &cfg),
            Some(Duration::from_secs(800))
        );

        // Expired Ok entry left untouched by refresh_models -> back off to AUTO_REFRESH_POLL_INTERVAL (not 1s).
        assert_eq!(
            store.next_refresh_delay(2_000, &active, &cfg),
            Some(AUTO_REFRESH_POLL_INTERVAL)
        );

        // Previously-Ok entry transitioning to Unconfigured / Unsupported preserves fetched_at = 1_000;
        // must still back off to AUTO_REFRESH_POLL_INTERVAL instead of spinning at 1 Hz.
        for status in [
            ProviderModelFetchStatus::Unconfigured,
            ProviderModelFetchStatus::Unsupported,
            ProviderModelFetchStatus::Error,
        ] {
            store.record_result(meta, Err((status, "auth failed".into())), 5, 2_000);
            assert_eq!(
                store.next_refresh_delay(2_000, &active, &cfg),
                Some(AUTO_REFRESH_POLL_INTERVAL),
                "status {status:?} must back off instead of 1 Hz spin"
            );
        }
    }
}
