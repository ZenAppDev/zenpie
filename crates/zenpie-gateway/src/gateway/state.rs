//! 网关共享状态：配置、插件生命周期、KeyPool、事件。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use arc_swap::ArcSwap;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use zenpie_api::{Event, PluginInfo, PluginState, PluginUi, SlotInfo};
use zenpie_core::config::GatewayConfig;
use zenpie_core::crypto::MasterKey;
use zenpie_core::{KeyId, KeySlot, PoolConfig};
use zenpie_host::bus::{PluginError, SlotBus};
use zenpie_host::discovery::IndexSyncCoordinator;
use zenpie_host::loader::Loader;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::{
    DirStorage, HostKeyPools, HostServices, HttpPolicy, KeyOutcome, PersistedKeyHealth,
    ReqwestTransport, SettingsProvider, WasmRuntime,
};
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, Manifest, NavSlot, PluginKind, ScanIndex, Slot,
    TrustLedger, Version, digest_dir, digest_dir_cached, gate, scan_root,
};
use zenpie_x::dirs::Dirs;

use super::GatewayError;
use super::logs::PersistentLogSink;

/// 设置提供者：直接读网关配置；对当前活跃 `Slot::Router` 插件的 `"default"` 模块，
/// 直接从一等 `cfg.router` 合成路由/别名/默认路由并与 `cfg.plugin_settings[id]["default"]` 中的插件私有键合并，
/// 使 `router-core` 及社区路由插件不再依赖 `sync_router_legacy_mirror()` 镜像副本。
pub(crate) struct ConfigSettings {
    pub(crate) config: Arc<RwLock<GatewayConfig>>,
    pub(crate) bus: Arc<SlotBus>,
}

pub(crate) fn synthesize_router_settings(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    plugin_id: &str,
    module_id: &str,
) -> Value {
    let base = cfg.settings(plugin_id, module_id);
    if module_id != "default" || cfg.router.is_empty() {
        return base;
    }
    let is_active_router = match bus.active(Slot::Router) {
        Some(route) => route.plugin_id == plugin_id,
        None => plugin_id == "router-core",
    };
    if !is_active_router {
        return base;
    }
    let mut out = match base {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    out.insert(
        "routes".into(),
        serde_json::to_value(&cfg.router.routes).unwrap_or_else(|_| json!([])),
    );
    out.insert(
        "aliases".into(),
        serde_json::to_value(&cfg.router.aliases).unwrap_or_else(|_| json!({})),
    );
    match &cfg.router.default_route {
        Some(def) => {
            out.insert("default_route".into(), json!(def));
        }
        None => {
            out.remove("default_route");
        }
    }
    Value::Object(out)
}

impl SettingsProvider for ConfigSettings {
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        _scope: Option<&str>,
    ) -> Result<Value, PluginError> {
        let cfg = self.config.read().unwrap_or_else(PoisonError::into_inner);
        Ok(synthesize_router_settings(
            &cfg, &self.bus, plugin_id, module_id,
        ))
    }
}

/// 用户授权主机：直接读网关配置。
pub(crate) struct ConfigGrants(pub(crate) Arc<RwLock<GatewayConfig>>);

impl zenpie_host::wasm::HostGrants for ConfigGrants {
    fn granted_hosts(&self, plugin_id: &str) -> Vec<String> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .granted_hosts
            .get(plugin_id)
            .cloned()
            .unwrap_or_default()
    }
}

/// `state/keypool-health.json` 文件结构（绝不含任何明文凭据，11 规范 §3.2）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct KeypoolHealthFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default)]
    entries: Vec<PersistedKeyHealth>,
}

/// 网关里一个插件的记录。
#[derive(Debug, Clone)]
pub(crate) struct PluginRecord {
    pub(crate) candidate: Option<Candidate>,
    /// Stage 0 解析合法但被拒绝加载（如 ABI 0.1 / 摘要失败）时的清单，仅供展示与升级检测，绝不进入 `gate`/`Loader`。
    pub(crate) rejected_manifest: Option<Manifest>,
    /// 被拒绝插件的来源展示文案。
    pub(crate) rejected_source: Option<String>,
    pub(crate) dir: PathBuf,
    pub(crate) state: PluginState,
}

/// 网关统一时钟源：生产模式下偏移恒为 0，仅在显式开启 `--dev-allow-private-network` 时可由本机 IPC 推进。
#[derive(Debug, Default, Clone)]
pub(crate) struct OffsetClock {
    offset_ms: Arc<AtomicU64>,
}

impl OffsetClock {
    pub(crate) fn now_unix_ms(&self) -> u64 {
        let base = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        base.saturating_add(self.offset_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn offset_ms(&self) -> u64 {
        self.offset_ms.load(Ordering::Relaxed)
    }

    pub(crate) fn advance_ms(&self, delta_ms: u64) -> u64 {
        self.offset_ms.fetch_add(delta_ms, Ordering::SeqCst);
        self.now_unix_ms()
    }
}

impl zenpie_core::Clock for OffsetClock {
    fn now(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.offset_ms.load(Ordering::Relaxed))
    }
}

/// 网关共享状态。
pub struct Shared {
    pub(crate) dirs: Dirs,
    pub(crate) instance_id: String,
    pub(crate) key: MasterKey,
    pub(crate) config: Arc<RwLock<GatewayConfig>>,
    pub(crate) revision: AtomicU64,
    pub(crate) events: broadcast::Sender<Event>,
    /// 实时监控（日志 / 追踪 / KeyPool 健康）SSE 合并节流：上次广播的相对毫秒戳。
    monitor_last_emit_ms: AtomicU64,
    /// 实时监控节流窗口内是否已挂起尾随补发任务（保证突发日志尾段绝不漏推）。
    monitor_pending: AtomicBool,
    pub(crate) loader: Loader,
    pub(crate) bus: Arc<SlotBus>,
    pub(crate) keypools: Arc<HostKeyPools>,
    pub(crate) peers: Arc<super::federation::PeerManager>,
    /// 跨节点请求追踪环形缓冲（08 规范 §6.2）。
    pub(crate) traces: super::trace::TraceStore,
    /// 中间件洋葱拦截链与异步只读观察者执行管线（12 规范）。
    pub(crate) pipeline: super::pipeline::PipelineManager,
    /// 独占 `protocol` 协议转换槽位协调器（14 规范）。
    pub(crate) protocol: super::protocol::ProtocolManager,
    /// Built-in pure-Rust model router state (round-robin cursors + 3-failure circuit breaker).
    pub(crate) router_engine: Mutex<zenpie_core::router::RouterEngine>,
    pub(crate) ledger: Mutex<TrustLedger>,
    pub(crate) plugins: Mutex<BTreeMap<String, PluginRecord>>,
    pub(crate) guard: Arc<CrashGuard>,
    pub(crate) host_policy: HostPolicy,
    pub(crate) started: Instant,
    pub(crate) shutdown: watch::Sender<bool>,
    pub(crate) logs: Arc<PersistentLogSink>,
    pub(crate) safe_mode: bool,
    pub(crate) inference_addr: Mutex<String>,
    pub(crate) admin_addr: Mutex<String>,
    pub(crate) refresh_lock: tokio::sync::Mutex<()>,
    /// 索引与插件包下载用的出站客户端（与插件出站共用代理与根证书配置，支持热替换）。
    pub(crate) http: ArcSwap<reqwest::Client>,
    /// Plugin Wasm `http-send` transport handle for live proxy hot-reloading.
    pub(crate) plugin_transport: Arc<ReqwestTransport>,
    /// Plugin Wasm `http-send` private-network transport handle (RFC1918/ULA) for live proxy hot-reloading.
    pub(crate) plugin_private_transport: Arc<ReqwestTransport>,
    /// Outbound HTTP policy (retained for rebuilding clients during live proxy hot-reload).
    pub(crate) http_policy: HttpPolicy,
    /// Per-`(provider_id, model)` HTTP 400 effort-refusal clamp cache (Magpie Tier 4 pattern).
    pub(crate) effort_clamp: Mutex<BTreeMap<(String, String), Vec<String>>>,
    /// 同源 Single-Flight + Fresh TTL + ETag 索引同步协调器（11 规范 §4.1 / §4.3）。
    pub(crate) sync_coord: Arc<IndexSyncCoordinator>,
    /// Bounded host-verified MCP Registry preview cache for TOCTOU-free confirm (max 64 entries).
    pub(crate) mcp_preview_cache: Mutex<VecDeque<zenpie_api::mcp_registry::Preview>>,
    /// 供应商模型目录 SWR 缓存与刷新去重器（30m TTL + 手动强刷）。
    pub(crate) provider_models: Arc<super::provider_models::ProviderModelsStore>,
    /// KeyPool 健康态变更通知（驱动 1s 防抖落盘至 `state/keypool-health.json`）。
    pub(crate) keypool_health_dirty: Arc<tokio::sync::Notify>,
    /// 已暂存、等待用户确认的安装 / 更新预览：`id → 暂存包`。
    pub(crate) staged: Mutex<BTreeMap<String, zenpie_host::discovery::Staged>>,
    /// 开发模式：允许 `http://` 与本机回环上的订阅源（仅 `--dev-allow-private-network`）。
    pub(crate) dev_network: bool,
    /// 网关统一时钟源（生产下偏移恒为 0）。
    pub(crate) clock: OffsetClock,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("dirs", &self.dirs)
            .finish_non_exhaustive()
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 网关运行在本机还是远端无头（决定能否加载本地槽位插件等）。
pub(crate) fn host_version() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0))
}

fn build_net_config(
    gw_net: &zenpie_core::config::NetSettings,
    network: Option<zenpie_x::proxy::NetworkConfig>,
) -> Result<zenpie_core::net::NetConfig, GatewayError> {
    let mut net = zenpie_core::net::NetConfig {
        proxy: gw_net.proxy.clone(),
        network,
        ..zenpie_core::net::NetConfig::default()
    };
    for path in &gw_net.extra_roots {
        net.extra_roots_pem.push(std::fs::read(path).map_err(|e| {
            GatewayError::Config(format!("读取根证书 {} 失败：{e}", path.display()))
        })?);
    }
    Ok(net)
}

struct OutboundClients {
    discovery_http: reqwest::Client,
    plugin_http: reqwest::Client,
    plugin_private_http: reqwest::Client,
}

fn build_outbound_clients_from_net(
    net: &zenpie_core::net::NetConfig,
    allow_private_ip: bool,
) -> Result<OutboundClients, GatewayError> {
    // 宿主自发现与插件包下载需要跟随 GitHub Releases → CDN 的 302 重定向（URL 已经白名单校验且归档强制核验 SHA-256）；
    // 插件出站 `transport` 仍严格保持 `max_redirects = 0`（防 302 绕过 `http_allow_hosts`）。
    let discovery_net = zenpie_core::net::NetConfig {
        max_redirects: 5,
        ..net.clone()
    };
    let discovery_http = zenpie_core::net::http_client(&discovery_net)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let plugin_http = zenpie_core::net::plugin_http_client(net, !allow_private_ip)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let plugin_private_http = if allow_private_ip {
        plugin_http.clone()
    } else {
        zenpie_core::net::plugin_private_network_http_client(net)
            .map_err(|e| GatewayError::Config(e.to_string()))?
    };
    Ok(OutboundClients {
        discovery_http,
        plugin_http,
        plugin_private_http,
    })
}

impl Shared {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        dirs: Dirs,
        instance_id: String,
        key: MasterKey,
        config: GatewayConfig,
        host_policy: HostPolicy,
        http_policy: HttpPolicy,
        guard: Arc<CrashGuard>,
        safe_mode: bool,
    ) -> Result<Arc<Self>, GatewayError> {
        let config = Arc::new(RwLock::new(config));
        let bus = Arc::new(SlotBus::new());
        let keypools = Arc::new(HostKeyPools::default());
        let keypool_health_dirty = Arc::new(tokio::sync::Notify::new());
        {
            let notify = Arc::clone(&keypool_health_dirty);
            keypools.set_on_change(Arc::new(move || {
                notify.notify_one();
            }));
        }
        let logs = Arc::new(PersistentLogSink::open(
            dirs.logs.clone(),
            Arc::clone(&keypools),
        ));
        let net_override = zenpie_x::proxy::load_network_config_if_exists(&dirs)
            .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?;
        let net = {
            let cfg = config.read().unwrap_or_else(PoisonError::into_inner);
            build_net_config(&cfg.net, net_override)?
        };
        let clients = build_outbound_clients_from_net(&net, http_policy.allow_private_ip)?;
        let plugin_transport = Arc::new(ReqwestTransport::new(clients.plugin_http));
        let plugin_private_transport = Arc::new(ReqwestTransport::new(clients.plugin_private_http));
        let discovery_http = clients.discovery_http;
        let services = HostServices {
            http: Some(Arc::clone(&plugin_transport) as Arc<dyn zenpie_host::wasm::HttpTransport>),
            http_private: Some(
                Arc::clone(&plugin_private_transport) as Arc<dyn zenpie_host::wasm::HttpTransport>
            ),
            http_policy,
            host_grants: Some(Arc::new(ConfigGrants(Arc::clone(&config)))),
            settings: Some(Arc::new(ConfigSettings {
                config: Arc::clone(&config),
                bus: Arc::clone(&bus),
            })),
            events: Some(logs.clone()),
            logs: Some(logs.clone()),
            storage: Some(Arc::new(DirStorage::new(dirs.plugins()))),
            keypools: Some(keypools.clone()),
            bus: Some(Arc::clone(&bus)),
            local_probe: None,
        };
        let protocol_max_instances = config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .protocol
            .max_instances;
        let runtime_cfg = zenpie_host::wasm::RuntimeConfig {
            protocol_max_instances,
            // provider.call 等上游回复的时间按单次推理请求的预算算
            provider_call_timeout: super::inference::REQUEST_BUDGET,
            ..zenpie_host::wasm::RuntimeConfig::default()
        };
        let loader = Loader::new(WasmRuntime::new(runtime_cfg), Arc::clone(&bus), services)
            .with_crash_guard(Arc::clone(&guard));
        let ledger = match std::fs::read_to_string(dirs.data.join("trust-ledger.toml")) {
            Ok(text) => TrustLedger::from_toml(&text).map_err(GatewayError::Config)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
            Err(e) => return Err(GatewayError::Config(e.to_string())),
        };
        let staged = zenpie_host::discovery::load_valid_staged(&dirs.state, &host_policy);
        let (events, _) = broadcast::channel(256);
        let shared = Arc::new(Self {
            mcp_preview_cache: Mutex::new(VecDeque::new()),
            provider_models: Arc::new(super::provider_models::ProviderModelsStore::open(
                &dirs.cache,
            )),
            dirs,
            instance_id,
            key,
            config,
            revision: AtomicU64::new(1),
            events,
            monitor_last_emit_ms: AtomicU64::new(0),
            monitor_pending: AtomicBool::new(false),
            loader,
            bus,
            keypools,
            peers: Arc::new(super::federation::PeerManager::default()),
            traces: super::trace::TraceStore::default(),
            pipeline: super::pipeline::PipelineManager::default(),
            protocol: super::protocol::ProtocolManager::default(),
            router_engine: Mutex::new(zenpie_core::router::RouterEngine::default()),
            ledger: Mutex::new(ledger),
            plugins: Mutex::new(BTreeMap::new()),
            guard,
            host_policy,
            started: Instant::now(),
            shutdown: watch::channel(false).0,
            logs,
            safe_mode,
            inference_addr: Mutex::new(String::new()),
            admin_addr: Mutex::new(String::new()),
            refresh_lock: tokio::sync::Mutex::new(()),
            http: ArcSwap::from_pointee(discovery_http),
            plugin_transport,
            plugin_private_transport,
            dev_network: http_policy.allow_plain_http,
            http_policy,
            effort_clamp: Mutex::new(BTreeMap::new()),
            sync_coord: Arc::new(IndexSyncCoordinator::default()),
            keypool_health_dirty,
            staged: Mutex::new(staged),
            clock: OffsetClock::default(),
        });
        shared.init_keypools()?;
        // 将日志与请求追踪接入事件驱动实时 SSE 推送（250ms 合并防抖，无订阅者零开销）
        {
            let weak_log = Arc::downgrade(&shared);
            shared.logs.set_on_entry(Arc::new(move || {
                if let Some(s) = weak_log.upgrade() {
                    s.notify_monitor("log");
                }
            }));
            let weak_trace = Arc::downgrade(&shared);
            shared.traces.set_on_push(Arc::new(move || {
                if let Some(s) = weak_trace.upgrade() {
                    s.notify_monitor("trace");
                }
            }));
        }
        // 将 KeyPool 健康回报桥接到观察者总线的 keypool.outcome 标准事件（12 规范 §4.3）
        let weak = Arc::downgrade(&shared);
        shared
            .keypools
            .set_on_report(Arc::new(move |plugin_id, pool_id, key_id, outcome| {
                let Some(s) = weak.upgrade() else {
                    return;
                };
                s.notify_monitor("keypool");
                let (outcome_str, cooldown_ms) = match outcome {
                    KeyOutcome::Ok => ("ok", None),
                    KeyOutcome::RateLimited(d) => {
                        ("rate_limited", d.map(|dur| dur.as_millis() as u64))
                    }
                    KeyOutcome::TransientError => ("transient_error", None),
                    KeyOutcome::Unauthorized => ("unauthorized", None),
                };
                s.pipeline.emit_event(
                    &s,
                    "keypool.outcome",
                    json!({
                        "plugin_id": plugin_id,
                        "pool_id": pool_id,
                        "key_id": key_id,
                        "outcome": outcome_str,
                        "cooldown_ms": cooldown_ms,
                    }),
                    &[],
                );
            }));
        Ok(shared)
    }

    /// 请求优雅停机（管理面 `/api/v1/shutdown`、IPC `stop`、信号处理共用）。
    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// 本节点全局唯一不可变身份。
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// 当前配置修订号。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// 网关当前 Unix 毫秒时间戳（与 `HostKeyPools` 共用同一时钟轴）。
    pub(crate) fn now_ms(&self) -> u64 {
        self.clock.now_unix_ms()
    }

    /// 广播一条事件（无订阅者时静默丢弃）。
    pub(crate) fn emit(&self, event: &str, data: Value) {
        let _ = self.events.send(Event {
            event: event.to_string(),
            revision: self.revision(),
            data,
        });
    }

    /// 实时监控（日志、追踪、KeyPool 健康）事件驱动推送：
    /// - 无任何 SSE 订阅者连接时直接返回，零分配、零定时任务；
    /// - 有订阅者时首条立即广播 `monitor.updated`，250ms 窗口内的突发事件自动合并为一次尾随推送。
    pub(crate) fn notify_monitor(self: &Arc<Self>, kind: &'static str) {
        if self.events.receiver_count() == 0 {
            return;
        }
        const COALESCE_MS: u64 = 250;
        let now_ms = (self.started.elapsed().as_millis() as u64).saturating_add(COALESCE_MS);
        let last = self.monitor_last_emit_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) >= COALESCE_MS
            && self
                .monitor_last_emit_ms
                .compare_exchange(last, now_ms, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            self.emit("monitor.updated", json!({ "kind": kind }));
            return;
        }
        if !self.monitor_pending.swap(true, Ordering::AcqRel)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let weak = Arc::downgrade(self);
            handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(COALESCE_MS)).await;
                let Some(s) = weak.upgrade() else { return };
                s.monitor_pending.store(false, Ordering::Release);
                if s.events.receiver_count() == 0 {
                    return;
                }
                let ts = (s.started.elapsed().as_millis() as u64).saturating_add(COALESCE_MS);
                s.monitor_last_emit_ms.store(ts, Ordering::Release);
                s.emit("monitor.updated", json!({ "kind": "coalesced" }));
            });
        }
    }

    /// 修改配置：闭包里改，成功后落盘、递增修订号并广播 `config.changed`。
    pub(crate) fn mutate_config<T>(
        &self,
        what: &str,
        f: impl FnOnce(&mut GatewayConfig) -> Result<T, GatewayError>,
    ) -> Result<T, GatewayError> {
        let out = {
            let mut cfg = self.config.write().unwrap_or_else(PoisonError::into_inner);
            let mut next = cfg.clone();
            let out = f(&mut next)?;
            next.save(&self.dirs.data.join("gateway.json"))
                .map_err(|e| GatewayError::Config(e.to_string()))?;
            *cfg = next;
            out
        };
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit("config.changed", json!({ "what": what }));
        Ok(out)
    }

    /// 读配置快照。
    pub(crate) fn config(&self) -> GatewayConfig {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Snapshot of the outbound discovery/registry HTTP client (hot-swappable via `PUT /api/v1/network`).
    pub(crate) fn http_client(&self) -> Arc<reqwest::Client> {
        self.http.load_full()
    }

    /// Persist `network.toml` atomically and hot-swap `http` and plugin `ReqwestTransport`
    /// without restarting the daemon.
    pub(crate) fn apply_network_config(
        &self,
        net_cfg: &zenpie_x::proxy::NetworkConfig,
    ) -> Result<zenpie_x::proxy::NetworkConfig, GatewayError> {
        let normalized = net_cfg.normalized();
        normalized
            .validate()
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        let gw_net = self.config().net;
        let core_net = build_net_config(&gw_net, Some(normalized.clone()))?;
        let clients =
            build_outbound_clients_from_net(&core_net, self.http_policy.allow_private_ip)?;
        zenpie_x::proxy::save_network_config(&self.dirs, &normalized)
            .map_err(|e| GatewayError::Config(format!("保存 network.toml 失败：{e}")))?;
        self.http.store(Arc::new(clients.discovery_http));
        self.plugin_transport.swap_client(clients.plugin_http);
        self.plugin_private_transport
            .swap_client(clients.plugin_private_http);
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit(
            "network.updated",
            json!({ "mode": format!("{:?}", normalized.mode).to_ascii_lowercase() }),
        );
        Ok(normalized)
    }

    /// Whether any installed plugin on disk declares `slot`.
    pub(crate) fn has_installed_slot(&self, slot: Slot) -> bool {
        lock(&self.plugins).values().any(|rec| {
            rec.candidate
                .as_ref()
                .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == slot))
        })
    }

    /// Whether an external `Slot::Mcp` plugin is currently active on the gateway.
    pub(crate) fn mcp_enabled(&self) -> bool {
        self.bus.active(Slot::Mcp).is_some()
            || lock(&self.plugins).values().any(|rec| {
                matches!(rec.state, PluginState::Active { .. })
                    && rec
                        .candidate
                        .as_ref()
                        .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Mcp))
            })
    }

    /// 启动期按配置初始化全部 KeyPool，并从 `state/keypool-health.json` 恢复未到期冷却与失效状态（11 规范 §3.2）。
    pub(crate) fn init_keypools(&self) -> Result<(), GatewayError> {
        let cfg = self.config();
        for (plugin, pools) in &cfg.keypools {
            for pool in pools.keys() {
                self.replace_keypool(&cfg, plugin, pool)?;
            }
        }
        self.keypools.retain_pools(|plugin, pool| {
            cfg.keypools
                .get(plugin)
                .is_some_and(|pools| pools.contains_key(pool))
        });
        self.restore_keypool_health();
        Ok(())
    }

    /// 运行期按配置重建 KeyPool：保留其它 Key 的实时健康状态、清理已删池内存明文，并同步落盘健康态。
    pub(crate) fn rebuild_keypools(&self) -> Result<(), GatewayError> {
        self.rebuild_keypools_resetting(None)
    }

    /// 运行期按配置重建 KeyPool，并可选清除某把已轮换凭据的陈旧 `invalid`/`cooldown` 健康态。
    pub(crate) fn rebuild_keypools_resetting(
        &self,
        reset_key: Option<(&str, &str, u64)>,
    ) -> Result<(), GatewayError> {
        let single = reset_key.map(|(p, pool, id)| vec![(p.to_string(), pool.to_string(), id)]);
        self.rebuild_keypools_resetting_many(single.as_deref().unwrap_or(&[]))
    }

    /// 运行期按配置重建 KeyPool，并批量清除已轮换凭据的陈旧 `invalid`/`cooldown` 健康态。
    pub(crate) fn rebuild_keypools_resetting_many(
        &self,
        reset_keys: &[(String, String, u64)],
    ) -> Result<(), GatewayError> {
        let now_ms = zenpie_x::now_unix_ms();
        let mut live_health = self.keypools.export_health(now_ms);
        if !reset_keys.is_empty() {
            live_health.retain(|rec| {
                !reset_keys.iter().any(|(plugin_id, pool_id, key_id)| {
                    rec.plugin_id == *plugin_id && rec.pool_id == *pool_id && rec.key_id == *key_id
                })
            });
        }
        let cfg = self.config();
        for (plugin, pools) in &cfg.keypools {
            for pool in pools.keys() {
                self.replace_keypool(&cfg, plugin, pool)?;
            }
        }
        self.keypools.retain_pools(|plugin, pool| {
            cfg.keypools
                .get(plugin)
                .is_some_and(|pools| pools.contains_key(pool))
        });
        if !live_health.is_empty() {
            self.keypools.restore_health(&live_health, now_ms);
        }
        self.flush_keypool_health();
        Ok(())
    }

    pub(crate) fn replace_keypool(
        &self,
        cfg: &GatewayConfig,
        plugin: &str,
        pool: &str,
    ) -> Result<(), GatewayError> {
        let spec = cfg
            .keypools
            .get(plugin)
            .and_then(|pools| pools.get(pool))
            .ok_or_else(|| GatewayError::NotFound(format!("KeyPool {plugin}/{pool}")))?;
        let keys = cfg
            .pool_keys(&self.key, plugin, pool)
            .map_err(|e| GatewayError::Config(e.to_string()))?;
        let slots = keys
            .into_iter()
            .map(|k| {
                (
                    KeySlot::new(KeyId(k.id))
                        .with_weight(k.weight)
                        .with_priority(k.priority),
                    k.secret,
                )
            })
            .collect();
        self.keypools.insert(
            plugin,
            pool,
            PoolConfig {
                strategy: spec.strategy,
                ..PoolConfig::default()
            },
            slots,
            Arc::new(self.clock.clone()),
        );
        Ok(())
    }

    fn restore_keypool_health(&self) {
        let path = self.dirs.keypool_health_path();
        let (file, quarantined): (KeypoolHealthFile, _) = zenpie_x::load_json_or_quarantine(&path);
        if let Some(backup) = quarantined {
            tracing::warn!(
                backup = %backup.display(),
                "keypool-health.json 损坏，已备份并回退为默认健康态"
            );
        }
        if !file.entries.is_empty() {
            self.keypools
                .restore_health(&file.entries, zenpie_x::now_unix_ms());
        }
    }

    /// 立即将当前 KeyPool 冷却与失效状态原子落盘至 `state/keypool-health.json`（绝不含明文）。
    pub fn flush_keypool_health(&self) {
        let now_ms = zenpie_x::now_unix_ms();
        let payload = KeypoolHealthFile {
            schema_version: 1,
            updated_at_ms: now_ms,
            entries: self.keypools.export_health(now_ms),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
            let _ = zenpie_x::atomic_write(&self.dirs.keypool_health_path(), &bytes);
        }
    }

    /// KeyPool 健康状态 1s 防抖后台落盘循环（11 规范 §3.2）。
    pub(crate) async fn run_keypool_health_flusher(
        self: Arc<Self>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        loop {
            let dirty = tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => false,
                () = self.keypool_health_dirty.notified() => true,
            };
            if !dirty {
                self.flush_keypool_health();
                break;
            }
            // 1 秒防抖合并高频回报
            let stopped = tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => true,
                () = tokio::time::sleep(std::time::Duration::from_secs(1)) => false,
            };
            self.flush_keypool_health();
            if stopped {
                break;
            }
        }
    }

    /// 优雅停机前刷盘全部缓冲日志与运行态。
    pub(crate) fn flush_on_shutdown(&self) {
        self.flush_keypool_health();
        self.logs.flush();
    }

    pub(crate) fn save_ledger(&self) -> Result<(), GatewayError> {
        let text = lock(&self.ledger).to_toml().map_err(GatewayError::Config)?;
        zenpie_x::atomic_write_restricted(
            &self.dirs.data.join("trust-ledger.toml"),
            text.as_bytes(),
        )
        .map_err(|e| GatewayError::Config(e.to_string()))
    }

    /// Stage 0–2 → 上线：扫描插件目录、守门、按启用集合激活 / 重载 / 停用。
    ///
    /// 只管网关槽位插件；`skills` / `agent` 插件由桌面端的 `zenpie-agent` 加载（D5）。
    pub async fn refresh_plugins(self: &Arc<Self>) -> Result<(), GatewayError> {
        let _serial = self.refresh_lock.lock().await;
        let scan = scan_root(&self.dirs.plugins(), &self.host_policy);
        let scan_index_path = self.dirs.scan_index_path();
        let mut scan_index = ScanIndex::load(&scan_index_path);
        let mut scan_index_dirty = false;
        let mut seen_ids = BTreeSet::new();
        let mut records: BTreeMap<String, PluginRecord> = BTreeMap::new();
        let mut candidates = Vec::new();
        for dir in &scan.plugins {
            seen_ids.insert(dir.manifest.id.clone());
            let local_only = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if local_only {
                continue;
            }
            let source = crate::gateway::discovery::installed_source(&self.dirs, &dir.manifest.id)
                .unwrap_or_else(|| dir.manifest.repository.clone());
            // L1 扫描快检：文件未变直接命中缓存；任一元信息变动立即全量重算
            match digest_dir_cached(&dir.path, &dir.manifest, &mut scan_index, false) {
                Ok((sha256, hit)) => {
                    if !hit {
                        scan_index_dirty = true;
                    }
                    let c = Candidate {
                        manifest: dir.manifest.clone(),
                        sha256,
                        source,
                    };
                    records.insert(
                        c.id().to_string(),
                        PluginRecord {
                            candidate: Some(c.clone()),
                            rejected_manifest: None,
                            rejected_source: None,
                            dir: dir.path.clone(),
                            state: PluginState::Inactive,
                        },
                    );
                    candidates.push(c);
                }
                Err(e) => {
                    records.insert(
                        dir.manifest.id.clone(),
                        PluginRecord {
                            candidate: None,
                            rejected_manifest: Some(dir.manifest.clone()),
                            rejected_source: Some(source),
                            dir: dir.path.clone(),
                            state: PluginState::Rejected {
                                reason: e.to_string(),
                            },
                        },
                    );
                }
            }
        }
        // 保留 ABI / decl 不兼容（如旧版 0.1.0）的网关插件为 Rejected 展示项：
        // `candidate: None` 保证绝不进入 `gate`/`Loader`，同时让桌面端与更新检查能发现并升级至 1.0.x。
        for (dir, err) in &scan.incompatible {
            if records.contains_key(&dir.manifest.id) {
                continue;
            }
            let local_only = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if local_only {
                continue;
            }
            let source = crate::gateway::discovery::installed_source(&self.dirs, &dir.manifest.id)
                .unwrap_or_else(|| dir.manifest.repository.clone());
            records.insert(
                dir.manifest.id.clone(),
                PluginRecord {
                    candidate: None,
                    rejected_manifest: Some(dir.manifest.clone()),
                    rejected_source: Some(source),
                    dir: dir.path.clone(),
                    state: PluginState::Rejected {
                        reason: err.to_string(),
                    },
                },
            );
        }
        let before_entries = scan_index.entries.len();
        scan_index.retain_plugins(&seen_ids);
        if scan_index_dirty || scan_index.entries.len() != before_entries {
            let _ = scan_index.save(&scan_index_path);
        }
        let active: BTreeSet<String> = self.config().active_plugins.into_iter().collect();
        let report = {
            let ledger = lock(&self.ledger);
            gate(&candidates, &active, &ledger, host_version())
        };

        let loaded: BTreeMap<String, String> = self
            .loader
            .loaded()
            .into_iter()
            .map(|l| (l.id, l.sha256))
            .collect();
        let mut keep = BTreeSet::new();
        let mut lifecycle_events: Vec<Value> = Vec::new();
        let mut protocol_changed = false;
        for (id, rec) in &mut records {
            let Some(c) = rec.candidate.clone() else {
                continue;
            };
            let is_observer = c.manifest.modules.iter().any(|m| m.slot == Slot::Observer);
            let slot_name = c
                .manifest
                .modules
                .first()
                .map_or("unknown", |m| m.slot.as_str());
            match report.outcome(id) {
                Some(GateOutcome::Ready) if self.safe_mode => {
                    rec.state = PluginState::Failed {
                        reason: "宿主处于安全模式，跳过插件加载".into(),
                    };
                }
                Some(GateOutcome::Ready) if c.manifest.kind == PluginKind::Declarative => {
                    rec.state = PluginState::Active { instantiated: true };
                }
                Some(GateOutcome::Ready) => {
                    let (action, result) = match loaded.get(id) {
                        Some(sha) if *sha == c.sha256 => (None, Ok(())),
                        Some(_) => {
                            if is_observer {
                                self.pipeline
                                    .drain_observer(id, super::pipeline::OBSERVER_DRAIN_BUDGET)
                                    .await;
                            }
                            (
                                Some("reloaded"),
                                self.loader.reload(&rec.dir, &c).await.map(|_| ()),
                            )
                        }
                        None => (
                            Some("activated"),
                            self.loader.activate(&rec.dir, &c).await.map(|_| ()),
                        ),
                    };
                    rec.state = match result {
                        Ok(()) => {
                            keep.insert(id.clone());
                            let info = self.loader.loaded().into_iter().find(|l| &l.id == id);
                            let instantiated = info.as_ref().is_some_and(|l| l.instantiated);
                            if let Some(act) = action {
                                if slot_name == "protocol" {
                                    protocol_changed = true;
                                }
                                lifecycle_events.push(json!({
                                    "plugin_id": id,
                                    "slot": slot_name,
                                    "action": act,
                                    "generation": info.as_ref().map_or(0, |l| l.generation),
                                    "reason": Value::Null,
                                }));
                            }
                            PluginState::Active { instantiated }
                        }
                        Err(e) if e.code() == "quarantined" => {
                            if slot_name == "protocol" {
                                protocol_changed = true;
                            }
                            lifecycle_events.push(json!({
                                "plugin_id": id,
                                "slot": slot_name,
                                "action": "quarantined",
                                "generation": 0,
                                "reason": e.to_string(),
                            }));
                            PluginState::Quarantined
                        }
                        Err(e) => {
                            let reason = e.to_string();
                            tracing::warn!(
                                target: "gateway",
                                plugin = %id,
                                slot = %slot_name,
                                "插件加载失败：{reason}"
                            );
                            PluginState::Failed { reason }
                        }
                    };
                }
                Some(GateOutcome::PendingConfirmation(reasons)) => {
                    rec.state = PluginState::PendingConfirmation {
                        reasons: reasons.iter().map(|r| format!("{r:?}")).collect(),
                    };
                }
                Some(GateOutcome::Rejected(r)) => {
                    rec.state = PluginState::Rejected {
                        reason: format!("{r:?}"),
                    };
                }
                _ => rec.state = PluginState::Inactive,
            }
        }
        for id in loaded.keys() {
            if !keep.contains(id) {
                if self.loader.has_slot(id, Slot::Observer) {
                    self.pipeline
                        .drain_observer(id, super::pipeline::OBSERVER_DRAIN_BUDGET)
                        .await;
                }
                let was_protocol = self.loader.has_slot(id, Slot::Protocol);
                self.loader.deactivate(id).await;
                if was_protocol {
                    protocol_changed = true;
                }
                lifecycle_events.push(json!({
                    "plugin_id": id,
                    "slot": if was_protocol { "protocol" } else { "unknown" },
                    "action": "deactivated",
                    "generation": 0,
                    "reason": Value::Null,
                }));
            }
        }
        let changed: Vec<Value> = records
            .iter()
            .map(|(id, r)| json!({"id": id, "state": serde_json::to_value(&r.state).unwrap_or(Value::Null)}))
            .collect();
        *lock(&self.plugins) = records;

        // 12 规范 §5.1：新激活的 middleware / observer 插件默认追加到 pipeline 末尾，确保顺序确定
        let active_mws = self.loader.loaded_for_slot(Slot::Middleware);
        let active_obs = self.loader.loaded_for_slot(Slot::Observer);
        let need_pipeline_sync = {
            let cfg = self.config();
            active_mws
                .iter()
                .any(|id| !cfg.pipeline.middlewares.iter().any(|m| &m.plugin_id == id))
                || active_obs
                    .iter()
                    .any(|id| !cfg.pipeline.observers.iter().any(|o| &o.plugin_id == id))
        };
        if need_pipeline_sync {
            let _ = self.mutate_config("pipeline.auto_registered", |cfg| {
                for id in &active_mws {
                    cfg.pipeline.ensure_middleware(id);
                }
                for id in &active_obs {
                    cfg.pipeline.ensure_observer(id);
                }
                Ok(())
            });
            self.emit("pipeline.updated", json!({"source": "auto_registered"}));
        }

        // 同步观察者后台工作协程
        self.pipeline.reconcile_observers(self).await;

        if protocol_changed {
            self.protocol.invalidate_cache();
            self.emit("protocol.updated", json!({"source": "plugin_lifecycle"}));
        }

        for ev in lifecycle_events {
            self.pipeline.emit_event(self, "plugin.lifecycle", ev, &[]);
        }
        self.emit("plugin.state_changed", Value::Array(changed));
        Ok(())
    }

    /// 插件概览。
    pub fn plugin_infos(&self) -> Vec<PluginInfo> {
        let active: BTreeSet<String> = self.config().active_plugins.into_iter().collect();
        lock(&self.plugins)
            .iter()
            .map(|(id, rec)| {
                let m = rec
                    .candidate
                    .as_ref()
                    .map(|c| &c.manifest)
                    .or(rec.rejected_manifest.as_ref());
                PluginInfo {
                    id: id.clone(),
                    name: m.map_or_else(|| id.clone(), |m| m.name.clone()),
                    description: m.map_or_else(String::new, |m| m.description.clone()),
                    version: m.map_or_else(String::new, |m| m.version.clone()),
                    kind: m.map_or_else(String::new, |m| m.kind.as_str().to_string()),
                    slots: m.map_or_else(Vec::new, |m| {
                        m.modules
                            .iter()
                            .map(|md| SlotInfo {
                                slot: md.slot.as_str().to_string(),
                                cardinality: format!("{:?}", md.cardinality).to_lowercase(),
                            })
                            .collect()
                    }),
                    sha256: rec.candidate.as_ref().map(|c| c.sha256.clone()),
                    source: rec
                        .candidate
                        .as_ref()
                        .map(|c| c.source.clone())
                        .or_else(|| rec.rejected_source.clone())
                        .unwrap_or_default(),
                    enabled: active.contains(id),
                    state: rec.state.clone(),
                    ui: m.and_then(|m| m.ui.as_ref()).map(|ui| PluginUi {
                        nav_slot: match ui.nav_slot {
                            NavSlot::Capability => "capability".into(),
                            NavSlot::None => "none".into(),
                        },
                        layout: ui.layout.clone(),
                        label: ui.label.clone(),
                    }),
                    capabilities: m
                        .map(|m| serde_json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                }
            })
            .collect()
    }

    /// 用户确认当前摘要：写入信任账本。`expected_sha256` 必须等于真字节复核结果（防 TOCTOU，11 规范 §4.2）。
    pub async fn confirm_plugin(
        self: &Arc<Self>,
        id: &str,
        expected_sha256: &str,
    ) -> Result<(), GatewayError> {
        let (dir, mut candidate) = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            let c = rec
                .candidate
                .clone()
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            (rec.dir.clone(), c)
        };
        // Stage 2 确认前强制做真字节联合哈希复核，绝不因 L1 快检削弱安全门禁
        let verified_sha = digest_dir(&dir, &candidate.manifest)
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        candidate.sha256 = verified_sha;
        if candidate.sha256 != expected_sha256 {
            return Err(GatewayError::Invalid(format!(
                "确认的摘要 {expected_sha256} 与当前包 {} 不一致，请重新查看权限",
                candidate.sha256
            )));
        }
        lock(&self.ledger).confirm(&candidate);
        self.save_ledger()?;
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.refresh_plugins().await
    }

    /// 启用 / 停用插件。
    pub async fn set_enabled(
        self: &Arc<Self>,
        id: &str,
        enabled: bool,
    ) -> Result<(), GatewayError> {
        if !lock(&self.plugins).contains_key(id) {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        self.mutate_config(
            if enabled {
                "plugin.enabled"
            } else {
                "plugin.disabled"
            },
            |cfg| {
                cfg.active_plugins.retain(|p| p != id);
                if enabled {
                    cfg.active_plugins.push(id.to_string());
                    cfg.active_plugins.sort();
                }
                Ok(())
            },
        )?;
        self.refresh_plugins().await
    }

    /// 强制热重载（同一摘要也重建新一代）。
    pub async fn reload_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
        let (dir, candidate) = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            (rec.dir.clone(), rec.candidate.clone())
        };
        let c = candidate.ok_or_else(|| GatewayError::Invalid(format!("插件 {id} 不可加载")))?;
        let is_observer = c.manifest.modules.iter().any(|m| m.slot == Slot::Observer);
        if is_observer {
            // Stage 6 热重载前先排空旧代观察者队列并执行最终 flush()（12 规范 §4.1）
            self.pipeline
                .drain_observer(id, super::pipeline::OBSERVER_DRAIN_BUDGET)
                .await;
        }
        let report = self
            .loader
            .reload(&dir, &c)
            .await
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        if is_observer {
            self.pipeline.reconcile_observers(self).await;
        }
        let slot_name = c
            .manifest
            .modules
            .first()
            .map_or("unknown", |m| m.slot.as_str());
        self.pipeline.emit_event(
            self,
            "plugin.lifecycle",
            json!({
                "plugin_id": id,
                "slot": slot_name,
                "action": "reloaded",
                "generation": report.new_generation,
                "reason": Value::Null,
            }),
            &[],
        );
        self.emit("plugin.reloaded", json!({"id": id}));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::trace::TraceBuilder;

    #[tokio::test]
    async fn monitor_events_push_immediately_and_coalesce_bursts() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
        dirs.ensure().expect("ensure");
        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(
            dirs,
            "inst_sse_test".into(),
            MasterKey::from_bytes([7u8; 32]),
            GatewayConfig::default(),
            HostPolicy::default(),
            HttpPolicy::default(),
            crash_guard,
            false,
        )
        .expect("shared");

        // 无订阅者时零推送、不挂起任务
        shared.logs.record_gateway("info", "test", "no subscriber");
        assert!(!shared.monitor_pending.load(Ordering::Acquire));

        let mut rx = shared.events.subscribe();
        shared.logs.record_gateway("info", "test", "first log");
        let first = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("first event immediate")
            .expect("ok");
        assert_eq!(first.event, "monitor.updated");
        assert_eq!(first.data["kind"], "log");

        // 250ms 窗口内突发多条日志与追踪 → 合并为 1 条尾随事件
        for i in 0..10 {
            shared
                .logs
                .record_gateway("info", "burst", format!("line {i}"));
        }
        let mut tb = TraceBuilder::new(shared.instance_id(), "inference");
        tb.trace.request_id = "req_sse_1".into();
        shared.traces.push(tb.finish(200, None));

        let trailing = tokio::time::timeout(std::time::Duration::from_millis(600), rx.recv())
            .await
            .expect("trailing coalesced event")
            .expect("ok");
        assert_eq!(trailing.event, "monitor.updated");
        assert_eq!(trailing.data["kind"], "coalesced");
        assert!(
            rx.try_recv().is_err(),
            "突发写入应合并为单次尾随推送，避免事件风暴"
        );
    }

    #[test]
    fn config_settings_synthesizes_router_for_active_router_without_legacy_mirror() {
        use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig};
        use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

        struct DummyRouter;
        impl SlotHandler for DummyRouter {
            fn invoke<'a>(
                &'a self,
                _ctx: &'a CallContext,
                _method: &'a str,
                _payload: &'a [u8],
            ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
                Box::pin(async { Ok(b"[]".to_vec()) })
            }
        }

        let mut cfg = GatewayConfig::default();
        cfg.router.routes.push(RouteGroupConfig {
            name: "gpt-4o".into(),
            candidates: vec![RouteCandidateConfig {
                plugin: Some("provider-std".into()),
                provider: Some("openai".into()),
                model: "gpt-4o-2024-11-20".into(),
                ..RouteCandidateConfig::default()
            }],
            ..RouteGroupConfig::default()
        });
        cfg.router.aliases.insert("fast".into(), "gpt-4o".into());
        cfg.router.default_route = Some("gpt-4o".into());

        // 不调用 sync_router_legacy_mirror()，仅在 plugin_settings 中存放插件私有键与过期的 default_route
        cfg.plugin_settings.insert(
            "router-core".into(),
            BTreeMap::from([(
                "default".into(),
                json!({
                    "affinity_capacity": 4096,
                    "default_route": "stale-route"
                }),
            )]),
        );

        let config = Arc::new(RwLock::new(cfg));
        let bus = Arc::new(SlotBus::new());
        let provider = ConfigSettings {
            config: Arc::clone(&config),
            bus: Arc::clone(&bus),
        };

        // 1. 未显式在总线上激活其它路由插件时，router-core 直接获得合成后的 cfg.router + 私有键
        let merged = provider
            .settings("router-core", "default", None)
            .expect("router-core settings");
        assert_eq!(merged["affinity_capacity"], 4096);
        assert_eq!(merged["default_route"], "gpt-4o");
        assert_eq!(merged["aliases"]["fast"], "gpt-4o");
        assert_eq!(merged["routes"][0]["name"], "gpt-4o");

        // 2. 清空 cfg.router.default_route 后，过期的 stale-route 不会残留泄漏
        config.write().expect("write").router.default_route = None;
        let cleared = provider
            .settings("router-core", "default", None)
            .expect("cleared default_route");
        assert!(cleared.get("default_route").is_none());
        assert_eq!(cleared["affinity_capacity"], 4096);

        // 3. 切换激活社区 Slot::Router 插件后，社区路由插件自动获得合成后的 cfg.router，非活跃插件不受污染
        config.write().expect("write").plugin_settings.insert(
            "community-router".into(),
            BTreeMap::from([("default".into(), json!({"custom_flag": true}))]),
        );
        bus.activate(Slot::Router, "community-router", Arc::new(DummyRouter))
            .expect("activate community-router");
        let comm = provider
            .settings("community-router", "default", None)
            .expect("community-router settings");
        assert_eq!(comm["custom_flag"], true);
        assert_eq!(comm["routes"][0]["name"], "gpt-4o");

        // 4. 当 cfg.router 为空时，不注入空 routes 数组，保持测试夹具插件的原始 plugin_settings
        config.write().expect("write").router = zenpie_core::router::RouterConfig::default();
        config.write().expect("write").plugin_settings.insert(
            "community-router".into(),
            BTreeMap::from([("default".into(), json!({"router_mode": "decision_fixture"}))]),
        );
        let raw_fixture = provider
            .settings("community-router", "default", None)
            .expect("fixture settings");
        assert_eq!(raw_fixture, json!({"router_mode": "decision_fixture"}));
    }

    #[tokio::test]
    async fn gateway_accepts_tools_slot_exposes_description_and_kebab_plugin_kind() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
        dirs.ensure().expect("ensure");

        // 安装一个 Slot::Tools 声明式插件和一个被无头策略拒绝的 RustDylib 插件（验证 "rust-dylib" 连字符形态）
        let tools_dir = dirs.plugins().join("tool-migrator");
        std::fs::create_dir_all(&tools_dir).expect("mkdir tools");
        std::fs::write(
            tools_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "tool-migrator"
name = "Config Migrator"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "迁移旧版配置与清理孤儿插件目录的独立工具"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write tools manifest");

        let dylib_dir = dirs.plugins().join("tool-native");
        std::fs::create_dir_all(&dylib_dir).expect("mkdir dylib");
        std::fs::write(dylib_dir.join("plugin.dylib"), b"stub-dylib").expect("write stub dylib");
        std::fs::write(
            dylib_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "tool-native"
name = "Native Tool"
version = "0.0.1"
abi_version = "1.0"
kind = "rust-dylib"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "原生动态库工具"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write dylib manifest");

        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(
            dirs,
            "inst_tools_test".into(),
            MasterKey::from_bytes([9u8; 32]),
            GatewayConfig::default(),
            HostPolicy::default(),
            HttpPolicy::default(),
            crash_guard,
            false,
        )
        .expect("shared");
        shared.refresh_plugins().await.expect("refresh");

        let infos = shared.plugin_infos();
        let tools_info = infos
            .iter()
            .find(|p| p.id == "tool-migrator")
            .expect("tool-migrator listed");
        assert_eq!(
            tools_info.description,
            "迁移旧版配置与清理孤儿插件目录的独立工具"
        );
        assert_eq!(tools_info.kind, "declarative");
        assert_eq!(tools_info.slots.len(), 1);
        assert_eq!(tools_info.slots[0].slot, "tools");
        assert_eq!(tools_info.slots[0].cardinality, "multi");

        let dylib_info = infos
            .iter()
            .find(|p| p.id == "tool-native")
            .expect("tool-native listed");
        assert_eq!(dylib_info.kind, "rust-dylib");
        assert_eq!(dylib_info.description, "原生动态库工具");

        // 确认并启用 tool-migrator：应正常进入 Active，且绝不污染 MCP 或中间件/观察者管线
        let sha = tools_info.sha256.clone().expect("sha256");
        shared
            .confirm_plugin("tool-migrator", &sha)
            .await
            .expect("confirm");
        shared
            .set_enabled("tool-migrator", true)
            .await
            .expect("enable");

        let active_info = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "tool-migrator")
            .expect("active tool-migrator");
        assert!(active_info.enabled);
        assert!(matches!(
            active_info.state,
            PluginState::Active { instantiated: true }
        ));
        assert!(!shared.mcp_enabled(), "tools 槽位与 MCP 完全独立");
        assert!(shared.config().pipeline.middlewares.is_empty());
        assert!(shared.config().pipeline.observers.is_empty());

        shared
            .set_enabled("tool-migrator", false)
            .await
            .expect("disable");
        let disabled_info = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "tool-migrator")
            .expect("disabled tool-migrator");
        assert!(!disabled_info.enabled);
        assert_eq!(disabled_info.state, PluginState::Inactive);
    }
}
