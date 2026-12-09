//! 供应商模型目录自动与手动刷新引擎（SWR 磁盘缓存、SingleFlight 去重、30m TTL 与仅增量路由同步）。
//!
//! Core Wasm 插件运行在 `wasm32-unknown-unknown` 沙箱中，没有系统时钟（core-wasm-abi.md §9），
//! 因此本模块在宿主侧统一承担：
//! 1. **磁盘 SWR 缓存**：持久化至 `~/.zenpie/cache/provider-models.json`，支持零阻塞首帧读取，
//!    文件损坏自动自愈；上游失败或离线时保留最近一次成功目录（`stale = true`），绝不清空可用模型。
//! 2. **定时自动刷新（30m TTL）**：后台仅轮询「已配置 Key 且缓存缺失或过期」的活跃 `provider` 插件，
//!    未配置凭据时零网络请求。
//! 3. **事件驱动自动刷新**：在添加/轮换 KeyPool、OAuth `finish` 成功或启用/重载 `provider` 插件后
//!    异步触发刷新，目录变化时推送 `provider.models_updated` SSE 事件。
//! 4. **手动强制刷新**：绕过 TTL 并发拉取单个或全部已配置供应商，单供应商超时（15s）与报错局部隔离。
//! 5. **仅增量路由同步（Option A）**：发现新模型时仅向 `router-core` 追加尚不存在的路由条目，
//!    绝不覆盖或删除用户自定义路由与别名。

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use zenpie_api::{
    PluginState, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse, RefreshProviderModelsRequest, paths,
};
use zenpie_host::bus::CallContext;

use super::pipeline::redact_observer_text;
use super::{GatewayError, Shared, shutdown_signal};

/// 模型目录缓存的 Fresh TTL（30 分钟）。
pub(crate) const PROVIDER_MODELS_TTL_SECS: u64 = 30 * 60;
/// 后台自动刷新检查周期（5 分钟扫描一次，只对过期且已绑 Key 的供应商发请求）。
pub(crate) const AUTO_REFRESH_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// 网关启动后首次后台自动刷新的延迟（避免拖慢冷启动首帧）。
const AUTO_REFRESH_STARTUP_DELAY: Duration = Duration::from_secs(3);
/// 单个插件 `provider.list-providers` 超时预算。
const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 单个供应商 `provider.models` 超时预算（单供应商隔离，避免慢上游拖垮全局刷新）。
const PROVIDER_MODELS_BUDGET: Duration = Duration::from_secs(15);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_FILENAME: &str = "provider-models.json";
const ROUTER_CORE_ID: &str = "router-core";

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
struct SingleFlight<T>(FlightsMap<T>);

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
    async fn run(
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
    flights: SingleFlight<ProviderModelsEntry>,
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
        }
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), ProviderModelsEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 零阻塞读取当前磁盘/内存缓存快照，并实时计算 `stale` 标记。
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
            self.persist(now_secs());
        }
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
                        },
                        changed,
                    )
                }
                Err((status, message)) => {
                    let preserved_models =
                        prev.as_ref().map(|p| p.models.clone()).unwrap_or_default();
                    let preserved_at = prev.as_ref().map_or(0, |p| p.fetched_at);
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn diff_model_ids(
    prev: &[ProviderModelItem],
    next: &[ProviderModelItem],
) -> (Vec<String>, Vec<String>) {
    let prev_set: BTreeSet<&str> = prev.iter().map(|m| m.id.as_str()).collect();
    let next_set: BTreeSet<&str> = next.iter().map(|m| m.id.as_str()).collect();
    let added = next
        .iter()
        .filter(|m| !prev_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    let removed = prev
        .iter()
        .filter(|m| !next_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    (added, removed)
}

#[derive(Debug, Clone)]
struct ProviderDesc {
    id: String,
    name: String,
    pool: String,
    protocols: Vec<String>,
}

fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDesc> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let name = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let pool = item
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let mut protocols: Vec<String> = item
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|p| p.trim().to_ascii_lowercase())
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if protocols.is_empty() {
                protocols.push("openai".into());
            }
            Some(ProviderDesc {
                id,
                name,
                pool,
                protocols,
            })
        })
        .collect()
}

/// 将 `provider.models` 返回的任意插件模型数组归一化为统一结构（兼容全部官方与社区插件）。
pub(crate) fn normalize_provider_models(
    raw: &Value,
    default_protocols: &[String],
) -> Vec<ProviderModelItem> {
    let Some(items) = raw
        .as_array()
        .or_else(|| raw.get("data").and_then(Value::as_array))
        .or_else(|| raw.get("models").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && seen.insert(id.to_string())
            {
                out.push(ProviderModelItem {
                    id: id.to_string(),
                    name: id.to_string(),
                    protocols: if default_protocols.is_empty() {
                        vec!["openai".into()]
                    } else {
                        default_protocols.to_vec()
                    },
                    ..ProviderModelItem::default()
                });
            }
            continue;
        };
        let Some(id) = obj
            .get("id")
            .or_else(|| obj.get("baseModelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = obj
            .get("name")
            .or_else(|| obj.get("display_name"))
            .or_else(|| obj.get("displayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let owned_by = obj
            .get("owned_by")
            .or_else(|| obj.get("vendor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut protocols: Vec<String> = obj
            .get("protocols")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if protocols.is_empty() {
            protocols = if default_protocols.is_empty() {
                vec!["openai".into()]
            } else {
                default_protocols.to_vec()
            };
        }
        let limit = obj.get("limit").and_then(Value::as_object).and_then(|l| {
            let context = l.get("context").and_then(Value::as_u64);
            let output = l.get("output").and_then(Value::as_u64);
            (context.is_some() || output.is_some())
                .then_some(ProviderModelLimit { context, output })
        });
        let capabilities = obj.get("capabilities").cloned();
        let preferred_api = obj
            .get("preferred_api")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let supported_apis = obj
            .get("supported_apis")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        out.push(ProviderModelItem {
            id: id.to_string(),
            name,
            owned_by,
            protocols,
            limit,
            capabilities,
            preferred_api,
            supported_apis,
        });
    }
    out
}

fn unwrap_plugin_result(raw: Value) -> Result<Value, (Option<String>, String)> {
    if let Some(ok) = raw.get("ok") {
        return Ok(ok.clone());
    }
    if let Some(err) = raw.get("err") {
        let code = err.get("code").and_then(Value::as_str).map(str::to_string);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("插件返回错误")
            .to_string();
        return Err((code, msg));
    }
    Ok(raw)
}

fn classify_models_error(code: Option<&str>, message: &str) -> ProviderModelFetchStatus {
    match code {
        Some("unsupported") => ProviderModelFetchStatus::Unsupported,
        Some("invalid-input" | "not-found")
            if message.contains("KeyPool")
                || message.contains("尚未配置")
                || message.contains("未配置")
                || message.contains("为空") =>
        {
            ProviderModelFetchStatus::Unconfigured
        }
        _ => ProviderModelFetchStatus::Error,
    }
}

/// Option A 仅增量路由同步（纯函数）：
/// 仅把尚未存在于 `routes[].name` 且未与 `aliases` 冲突的新模型追加到 `router-core` 的 `routes` 数组，
/// 绝不修改或删除任何既有路由与用户自定义别名。返回本次新增的路由 ID 列表。
pub(crate) fn merge_discovered_models_into_router_settings(
    router_settings: &mut Value,
    plugin_id: &str,
    provider_id: &str,
    pool: &str,
    default_protocols: &[String],
    models: &[ProviderModelItem],
) -> Vec<String> {
    if models.is_empty() {
        return Vec::new();
    }
    if !router_settings.is_object() {
        *router_settings = Value::Object(Map::new());
    }
    let Some(obj) = router_settings.as_object_mut() else {
        return Vec::new();
    };
    let mut existing: BTreeSet<String> = BTreeSet::new();
    if let Some(routes) = obj.get("routes").and_then(Value::as_array) {
        for r in routes {
            if let Some(name) = r.get("name").and_then(Value::as_str) {
                existing.insert(name.to_string());
            }
        }
    }
    if let Some(aliases) = obj.get("aliases").and_then(Value::as_object) {
        for alias in aliases.keys() {
            existing.insert(alias.clone());
        }
    }
    let mut added = Vec::new();
    let mut new_routes = Vec::new();
    for m in models {
        if m.id.trim().is_empty() || !existing.insert(m.id.clone()) {
            continue;
        }
        let protocols = if !m.protocols.is_empty() {
            m.protocols.clone()
        } else if !default_protocols.is_empty() {
            default_protocols.to_vec()
        } else {
            vec!["openai".into()]
        };
        added.push(m.id.clone());
        new_routes.push(json!({
            "name": m.id,
            "strategy": "failover",
            "auto_discovered": true,
            "candidates": [{
                "target": "provider",
                "plugin": plugin_id,
                "provider": provider_id,
                "pool": pool,
                "model": m.id,
                "protocols": protocols,
            }],
        }));
    }
    if new_routes.is_empty() {
        return Vec::new();
    }
    let routes_entry = obj
        .entry("routes".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !routes_entry.is_array() {
        *routes_entry = Value::Array(Vec::new());
    }
    if let Some(arr) = routes_entry.as_array_mut() {
        arr.extend(new_routes);
    }
    added
}

fn sync_routes_for_entries(
    s: &Shared,
    entries: &[ProviderModelsEntry],
) -> Result<Vec<String>, GatewayError> {
    let has_router_core = s
        .plugin_infos()
        .iter()
        .any(|info| info.id == ROUTER_CORE_ID)
        || s.config().plugin_settings.contains_key(ROUTER_CORE_ID);
    if !has_router_core {
        return Ok(Vec::new());
    }
    let ok_entries: Vec<&ProviderModelsEntry> = entries
        .iter()
        .filter(|e| e.status == ProviderModelFetchStatus::Ok && !e.models.is_empty())
        .collect();
    if ok_entries.is_empty() {
        return Ok(Vec::new());
    }
    // 预演一次，若没有任何新增模型则跳过写盘，避免产生无意义的配置版本递增
    let mut preview = s.config().settings(ROUTER_CORE_ID, "default");
    let mut preview_added = Vec::new();
    for entry in &ok_entries {
        preview_added.extend(merge_discovered_models_into_router_settings(
            &mut preview,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.pool,
            &entry.protocols,
            &entry.models,
        ));
    }
    if preview_added.is_empty() {
        return Ok(Vec::new());
    }
    s.mutate_config("router.models_synced", |cfg| {
        let mut settings = cfg.settings(ROUTER_CORE_ID, "default");
        let mut added = Vec::new();
        for entry in &ok_entries {
            added.extend(merge_discovered_models_into_router_settings(
                &mut settings,
                &entry.plugin_id,
                &entry.provider_id,
                &entry.pool,
                &entry.protocols,
                &entry.models,
            ));
        }
        if !added.is_empty() {
            cfg.plugin_settings
                .entry(ROUTER_CORE_ID.to_string())
                .or_default()
                .insert("default".to_string(), settings);
        }
        Ok(added)
    })
}

fn has_configured_key(
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
) -> bool {
    cfg.keypools
        .get(plugin_id)
        .and_then(|pools| pools.get(pool))
        .is_some_and(|spec| !spec.keys.is_empty())
}

/// 并发刷新全部（或筛选后的）活跃 `provider` 插件模型目录。
///
/// - `filter.force == false`（自动刷新）：跳过未绑 Key 或尚未超过 Fresh TTL 的供应商，做到空闲零请求。
/// - `filter.force == true`（手动刷新）：绕过 TTL 强制拉取目标供应商；若未指定具体供应商，
///   仅拉取已绑 Key 的供应商（显式指定 `(plugin_id, provider_id)` 时即使未绑 Key 也执行尝试并回报明确提示）。
pub(crate) async fn refresh_models(
    s: &Arc<Shared>,
    store: &ProviderModelsStore,
    filter: RefreshFilter,
) -> ProviderModelsResponse {
    let cfg = s.config();
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    let active_set: BTreeSet<String> = provider_plugins.iter().map(|(id, _)| id.clone()).collect();
    store.retain_plugins(&active_set);

    let explicit_target = filter.plugin_id.is_some() && filter.provider_id.is_some();

    let filtered_plugins: Vec<(String, String)> = provider_plugins
        .into_iter()
        .filter(|(id, _)| filter.plugin_id.as_deref().is_none_or(|want| want == id))
        .collect();

    // 1. 并发枚举各活跃 provider 插件导出的 provider 描述符
    let list_futs = filtered_plugins.into_iter().map(|(plugin_id, _)| {
        let s = Arc::clone(s);
        async move {
            let plugin = s.loader.plugin(&plugin_id).await.ok()?;
            let out = plugin
                .call(
                    &CallContext::host().with_budget(PROVIDER_LIST_BUDGET),
                    "provider",
                    "list-providers",
                    b"{}".to_vec(),
                )
                .await
                .ok()?;
            let raw = unwrap_plugin_result(out.value.unwrap_or(Value::Null)).ok()?;
            Some((plugin_id, plugin, parse_provider_descriptors(&raw)))
        }
    });

    let now = now_secs();
    let mut tasks = Vec::new();
    for item in futures_util::future::join_all(list_futs)
        .await
        .into_iter()
        .flatten()
    {
        let (plugin_id, plugin, descriptors) = item;
        for desc in descriptors {
            if filter
                .provider_id
                .as_deref()
                .is_some_and(|want| want != desc.id)
            {
                continue;
            }
            let configured = has_configured_key(&cfg, &plugin_id, &desc.pool);
            if !configured && !explicit_target {
                continue;
            }
            if !filter.force && !store.is_stale(&plugin_id, &desc.id, now) {
                continue;
            }
            let s = Arc::clone(s);
            let plugin_id = plugin_id.clone();
            let plugin = Arc::clone(&plugin);
            tasks.push(async move {
                let flight_key = format!("{plugin_id}/{}", desc.id);
                let _ = store
                    .flights
                    .run(&flight_key, async {
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": { "pool": desc.pool },
                        }))
                        .unwrap_or_default();
                        let t0 = Instant::now();
                        let call_res = plugin
                            .call(
                                &CallContext::host().with_budget(PROVIDER_MODELS_BUDGET),
                                "provider",
                                "models",
                                args,
                            )
                            .await;
                        let latency_ms = t0.elapsed().as_millis() as u64;
                        let outcome = match call_res {
                            Ok(out) => match unwrap_plugin_result(out.value.unwrap_or(Value::Null))
                            {
                                Ok(val) => Ok(normalize_provider_models(&val, &desc.protocols)),
                                Err((code, msg)) => {
                                    let redacted = redact_observer_text(&s.keypools, &[], &msg);
                                    let status = classify_models_error(code.as_deref(), &redacted);
                                    Err((status, redacted))
                                }
                            },
                            Err(e) => {
                                let redacted =
                                    redact_observer_text(&s.keypools, &[], &e.to_string());
                                Err((ProviderModelFetchStatus::Error, redacted))
                            }
                        };
                        let fetched_now = now_secs();
                        let (entry, changed) = store.record_result(
                            ProviderMeta {
                                plugin_id: &plugin_id,
                                provider_id: &desc.id,
                                label: &desc.name,
                                pool: &desc.pool,
                                protocols: &desc.protocols,
                            },
                            outcome,
                            latency_ms,
                            fetched_now,
                        );
                        if changed {
                            s.emit(
                                "provider.models_updated",
                                json!({
                                    "plugin_id": entry.plugin_id,
                                    "provider_id": entry.provider_id,
                                    "count": entry.models.len(),
                                    "added": entry.added,
                                    "removed": entry.removed,
                                    "fetched_at": entry.fetched_at,
                                }),
                            );
                        }
                        Ok(entry)
                    })
                    .await;
            });
        }
    }

    futures_util::future::join_all(tasks).await;

    let mut snap = store.snapshot(now_secs());
    if filter.sync_routes {
        match sync_routes_for_entries(s, &snap.providers) {
            Ok(added) if !added.is_empty() => {
                snap.routes_added = added;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "增量同步新发现模型至 router-core 失败");
            }
        }
    }
    snap
}

/// 网关后台定时自动刷新循环（仅在存在已绑 Key 且过期的供应商时发出请求，随关停信号优雅退出）。
pub(crate) async fn auto_refresh_loop(s: Arc<Shared>, store: Arc<ProviderModelsStore>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    tokio::select! {
        () = &mut stop => return,
        () = tokio::time::sleep(AUTO_REFRESH_STARTUP_DELAY) => {}
    }

    let _ = refresh_models(
        &s,
        &store,
        RefreshFilter {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
            force: false,
        },
    )
    .await;

    let mut tick = tokio::time::interval(AUTO_REFRESH_POLL_INTERVAL);
    tick.tick().await;
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let _ = refresh_models(
                    &s,
                    &store,
                    RefreshFilter {
                        plugin_id: None,
                        provider_id: None,
                        sync_routes: true,
                        force: false,
                    },
                )
                .await;
            }
        }
    }
}

/// 事件驱动的非阻塞刷新触发器（添加/修改 Key、OAuth 登录完成、启用/重载/安装 provider 插件后调用）。
pub(crate) fn trigger_background_refresh(
    s: Arc<Shared>,
    plugin_id: Option<String>,
    provider_id: Option<String>,
) {
    let store = Arc::clone(&s.provider_models);
    tokio::spawn(async move {
        let _ = refresh_models(
            &s,
            &store,
            RefreshFilter {
                plugin_id,
                provider_id,
                sync_routes: true,
                force: true,
            },
        )
        .await;
    });
}

/// 管理面路由：`GET /api/v1/providers/models`（零阻塞读缓存）与 `POST /api/v1/providers/models/refresh`（手动强刷）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::PROVIDERS_MODELS, get(get_provider_models))
        .route(
            paths::PROVIDERS_MODELS_REFRESH,
            post(refresh_provider_models),
        )
}

async fn get_provider_models(State(s): State<Arc<Shared>>) -> Json<ProviderModelsResponse> {
    Json(s.provider_models.snapshot(now_secs()))
}

async fn refresh_provider_models(
    State(s): State<Arc<Shared>>,
    req: Option<Json<RefreshProviderModelsRequest>>,
) -> Json<ProviderModelsResponse> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let filter = RefreshFilter {
        plugin_id: req.plugin_id.filter(|v| !v.trim().is_empty()),
        provider_id: req.provider_id.filter(|v| !v.trim().is_empty()),
        sync_routes: req.sync_routes,
        force: true,
    };
    Json(refresh_models(&s, &s.provider_models, filter).await)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn item(id: &str, protocols: &[&str]) -> ProviderModelItem {
        ProviderModelItem {
            id: id.to_string(),
            name: id.to_string(),
            protocols: protocols.iter().map(|s| (*s).to_string()).collect(),
            ..ProviderModelItem::default()
        }
    }

    #[test]
    fn normalize_handles_all_plugin_formats_and_deduplicates() {
        let raw = json!([
            {
                "id": "MiniMax-M4",
                "name": "MiniMax M4",
                "protocols": ["openai", "anthropic"],
                "limit": {"context": 1048536, "output": 262144},
                "preferred_api": "messages",
                "supported_apis": ["chat.completions", "messages"]
            },
            {"id": "MiniMax-M4", "name": "duplicate"},
            {"id": "claude-sonnet-4-6", "display_name": "Claude Sonnet 4.6"},
            "plain-model-id",
            {"id": ""}
        ]);
        let list = normalize_provider_models(&raw, &["openai".into()]);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "MiniMax-M4");
        assert_eq!(list[0].protocols, vec!["openai", "anthropic"]);
        assert_eq!(
            list[0].limit,
            Some(ProviderModelLimit {
                context: Some(1_048_536),
                output: Some(262_144),
            })
        );
        assert_eq!(list[1].name, "Claude Sonnet 4.6");
        assert_eq!(list[1].protocols, vec!["openai"]);
        assert_eq!(list[2].id, "plain-model-id");
    }

    #[test]
    fn swr_cache_persists_recovers_corrupt_and_preserves_models_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        // 损坏文件自愈为空缓存
        std::fs::write(dir.path().join(CACHE_FILENAME), b"{broken").expect("corrupt");
        let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
        assert!(store.snapshot(1000).providers.is_empty());
        assert!(store.is_stale("provider-minimax", "minimax-cn", 1000));

        let protocols = vec!["openai".to_string(), "anthropic".to_string()];
        let meta = ProviderMeta {
            plugin_id: "provider-minimax",
            provider_id: "minimax-cn",
            label: "MiniMax CN",
            pool: "minimax-cn",
            protocols: &protocols,
        };

        // 首次拉取成功：落盘并处于 Fresh
        let (entry, changed) = store.record_result(
            meta,
            Ok(vec![item("MiniMax-M4", &["openai", "anthropic"])]),
            120,
            1000,
        );
        assert!(changed);
        assert_eq!(entry.added, vec!["MiniMax-M4"]);
        assert!(!store.is_stale("provider-minimax", "minimax-cn", 1500));
        assert!(store.is_stale("provider-minimax", "minimax-cn", 2800));

        // 重新打开缓存可恢复上次目录
        let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
        let snap = reopened.snapshot(1500);
        assert_eq!(snap.providers.len(), 1);
        assert!(!snap.providers[0].stale);
        assert_eq!(snap.providers[0].models[0].id, "MiniMax-M4");

        // 上游报错：必须保留旧模型列表，只标 stale + error
        let (err_entry, err_changed) = reopened.record_result(
            meta,
            Err((ProviderModelFetchStatus::Error, "上游超时".into())),
            500,
            3000,
        );
        assert!(!err_changed);
        assert!(err_entry.stale);
        assert_eq!(err_entry.status, ProviderModelFetchStatus::Error);
        assert_eq!(err_entry.models.len(), 1);
        assert_eq!(err_entry.models[0].id, "MiniMax-M4");
        assert_eq!(err_entry.fetched_at, 1000);

        // 后续上游新增 MiniMax-M5 并下线 M4：精确 diff
        let (next, next_changed) = reopened.record_result(
            meta,
            Ok(vec![item("MiniMax-M5", &["openai", "anthropic"])]),
            95,
            3100,
        );
        assert!(next_changed);
        assert_eq!(next.added, vec!["MiniMax-M5"]);
        assert_eq!(next.removed, vec!["MiniMax-M4"]);
    }

    #[test]
    fn additive_route_sync_appends_only_missing_models_without_touching_existing() {
        let mut settings = json!({
            "default_route": "MiniMax-M4",
            "aliases": { "fast": "MiniMax-M4" },
            "routes": [
                {
                    "name": "MiniMax-M4",
                    "strategy": "round_robin",
                    "candidates": [{"plugin": "provider-custom", "provider": "custom", "model": "MiniMax-M4"}]
                }
            ]
        });
        let discovered = vec![
            item("MiniMax-M4", &["openai", "anthropic"]),
            item("fast", &["openai"]),
            item("MiniMax-M5", &["openai", "anthropic"]),
        ];
        let added = merge_discovered_models_into_router_settings(
            &mut settings,
            "provider-minimax",
            "minimax-cn",
            "minimax-cn",
            &["openai".into()],
            &discovered,
        );
        assert_eq!(added, vec!["MiniMax-M5"]);
        let routes = settings["routes"].as_array().expect("routes array");
        assert_eq!(routes.len(), 2);
        // 既有用户自定义路由纹丝不动
        assert_eq!(routes[0]["strategy"], "round_robin");
        assert_eq!(routes[0]["candidates"][0]["plugin"], "provider-custom");
        // 新模型以增量方式追加
        assert_eq!(routes[1]["name"], "MiniMax-M5");
        assert_eq!(routes[1]["auto_discovered"], true);
        assert_eq!(routes[1]["candidates"][0]["plugin"], "provider-minimax");
        assert_eq!(routes[1]["candidates"][0]["pool"], "minimax-cn");
        // 再次同步严格幂等
        let second = merge_discovered_models_into_router_settings(
            &mut settings,
            "provider-minimax",
            "minimax-cn",
            "minimax-cn",
            &["openai".into()],
            &discovered,
        );
        assert!(second.is_empty());
        assert_eq!(settings["routes"].as_array().expect("routes").len(), 2);
    }

    #[tokio::test]
    async fn single_flight_deduplicates_concurrent_refreshes() {
        let flight = Arc::new(SingleFlight::<u32>::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let f1 = Arc::clone(&flight);
        let f2 = Arc::clone(&flight);
        let c1 = Arc::clone(&calls);
        let c2 = Arc::clone(&calls);
        let (r1, r2) = tokio::join!(
            f1.run("provider-std/openai", async move {
                c1.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(42)
            }),
            f2.run("provider-std/openai", async move {
                c2.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(42)
            }),
        );
        assert_eq!(r1, Ok(42));
        assert_eq!(r2, Ok(42));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
