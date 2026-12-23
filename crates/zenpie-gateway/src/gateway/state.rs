pub(crate) mod activity;
mod plugin_queries;
mod plugins;
mod router_settings;

use self::router_settings::synthesize_router_settings_for_runtime;
pub(crate) use self::router_settings::{effective_router_config, synthesize_router_settings};

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use arc_swap::{ArcSwap, ArcSwapOption};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, watch};
use zenpie_api::{Event, PluginState};
use zenpie_core::config::GatewayConfig;
use zenpie_core::crypto::MasterKey;
use zenpie_core::{KeyId, KeySlot, PoolConfig};
use zenpie_host::bus::{BoxFuture, PluginError, SlotBus};
use zenpie_host::discovery::IndexSyncCoordinator;
use zenpie_host::loader::Loader;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::{
    DirStorage, HostKeyPools, HostServices, HttpPolicy, HttpTransport, InboundResponse, KeyOutcome,
    OutboundRequest, PersistedKeyHealth, ReqwestTransport, SettingsProvider, WasmRuntime,
};
use zenpie_host::{Candidate, HostPolicy, Manifest, Slot, TrustLedger, Version};
use zenpie_x::dirs::Dirs;

use super::GatewayError;
use super::logs::PersistentLogSink;

pub(crate) struct CachedRouterSettings {
    revision: u64,
    plugin_id: String,
    value: Value,
}

pub(crate) struct ConfigSettings {
    pub(crate) config: Arc<ArcSwap<GatewayConfig>>,
    pub(crate) bus: Arc<SlotBus>,
    pub(crate) revision: Option<Arc<AtomicU64>>,
    pub(crate) router_cache: ArcSwapOption<CachedRouterSettings>,
}

impl SettingsProvider for ConfigSettings {
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        _scope: Option<&str>,
    ) -> Result<Value, PluginError> {
        if module_id == "default"
            && let Some(rev_atom) = &self.revision
        {
            let rev = rev_atom.load(Ordering::Acquire);
            if let Some(hit) = self.router_cache.load_full()
                && hit.revision == rev
                && hit.plugin_id == plugin_id
            {
                return Ok(hit.value.clone());
            }
            let is_active_router = self
                .bus
                .active(Slot::Router)
                .is_some_and(|route| route.plugin_id == plugin_id);
            let cfg = self.config.load();
            let val = synthesize_router_settings_for_runtime(&cfg, &self.bus, plugin_id, module_id);
            if is_active_router && !cfg.router.is_empty() {
                self.router_cache.store(Some(Arc::new(CachedRouterSettings {
                    revision: rev,
                    plugin_id: plugin_id.to_string(),
                    value: val.clone(),
                })));
            }
            return Ok(val);
        }
        let cfg = self.config.load();
        Ok(synthesize_router_settings_for_runtime(
            &cfg, &self.bus, plugin_id, module_id,
        ))
    }
}

pub(crate) struct ConfigGrants(pub(crate) Arc<ArcSwap<GatewayConfig>>);

impl zenpie_host::wasm::HostGrants for ConfigGrants {
    fn granted_hosts(&self, plugin_id: &str) -> Vec<String> {
        self.0
            .load()
            .granted_hosts
            .get(plugin_id)
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct KeypoolHealthFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default)]
    entries: Vec<PersistedKeyHealth>,
}

#[derive(Debug, Clone)]
pub(crate) struct PluginRecord {
    pub(crate) candidate: Option<Candidate>,
    pub(crate) rejected_manifest: Option<Manifest>,
    pub(crate) rejected_source: Option<String>,
    pub(crate) dir: PathBuf,
    pub(crate) state: PluginState,
    pub(crate) icon_svg: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) can_rollback: bool,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct OffsetClock {
    offset_ms: Arc<AtomicU64>,
}

impl OffsetClock {
    pub(crate) fn now_unix_ms(&self) -> u64 {
        let base = zenpie_x::now_unix_ms();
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

static ALLOCATOR_COLLECT_HOOK: RwLock<Option<fn()>> = RwLock::new(None);

pub fn register_allocator_collect_hook(hook: fn()) {
    *ALLOCATOR_COLLECT_HOOK
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(hook);
}

pub(crate) fn collect_allocator_memory() {
    let hook = *ALLOCATOR_COLLECT_HOOK
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = hook {
        f();
    }
}

struct LazyPrivateState {
    net: zenpie_core::net::NetConfig,
    transport: Option<Arc<ReqwestTransport>>,
}

pub(crate) struct LazyPrivateTransport {
    allow_private_ip: bool,
    fallback: Arc<ReqwestTransport>,
    state: Mutex<LazyPrivateState>,
}

impl LazyPrivateTransport {
    fn new(
        net: zenpie_core::net::NetConfig,
        allow_private_ip: bool,
        fallback: Arc<ReqwestTransport>,
    ) -> Self {
        Self {
            allow_private_ip,
            fallback,
            state: Mutex::new(LazyPrivateState {
                net,
                transport: None,
            }),
        }
    }

    fn update_config(&self, net: zenpie_core::net::NetConfig) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.net = net;
        guard.transport = None;
    }

    fn get_or_init(&self) -> Result<Arc<ReqwestTransport>, PluginError> {
        if self.allow_private_ip {
            return Ok(Arc::clone(&self.fallback));
        }
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = &guard.transport {
            return Ok(Arc::clone(existing));
        }
        let transport = Arc::new(
            ReqwestTransport::from_plugin_config(&guard.net, true)
                .map_err(|e| PluginError::internal(format!("初始化内网 HTTP 客户端失败：{e}")))?,
        );
        guard.transport = Some(Arc::clone(&transport));
        Ok(transport)
    }

    #[cfg(test)]
    fn is_initialized(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .transport
            .is_some()
    }
}

impl HttpTransport for LazyPrivateTransport {
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>> {
        match self.get_or_init() {
            Ok(transport) => transport.send(req),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }
}

type UsagePluginCache = Option<(
    u64,
    u64,
    Vec<String>,
    Option<super::pipeline::usage_plugin::UsagePlugin>,
    bool,
)>;

pub struct Shared {
    pub(crate) dirs: Dirs,
    pub(crate) instance_id: String,
    pub(crate) key: MasterKey,
    pub(crate) config: Arc<ArcSwap<GatewayConfig>>,
    config_write_lock: Mutex<()>,
    pub(crate) network: RwLock<zenpie_x::proxy::NetworkConfig>,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) events: broadcast::Sender<Event>,
    pub(crate) sse_clients: AtomicUsize,
    pub(crate) peer_wake: Notify,
    pub(crate) sync_wake: Notify,
    pub(crate) models_wake: Notify,
    monitor_last_emit_ms: AtomicU64,
    monitor_pending: AtomicBool,
    pub(crate) loader: Loader,
    pub(crate) bus: Arc<SlotBus>,
    pub(crate) keypools: Arc<HostKeyPools>,
    pub(crate) peers: Arc<super::federation::PeerManager>,
    pub(crate) inflight: Arc<super::trace::InFlightRegistry>,
    pub(crate) activity: Arc<activity::GatewayActivity>,
    pub(crate) pipeline: super::pipeline::PipelineManager,
    pub(crate) usage_plugin_cache: RwLock<UsagePluginCache>,
    pub(crate) protocol: super::protocol::ProtocolManager,
    pub(crate) quota_cache: super::admin::ProviderQuotaCache,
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
    pub(crate) http: ArcSwap<reqwest::Client>,
    pub(crate) plugin_transport: Arc<ReqwestTransport>,
    pub(crate) plugin_private_transport: Arc<LazyPrivateTransport>,
    pub(crate) http_policy: HttpPolicy,
    pub(crate) effort_clamp: Mutex<BTreeMap<(String, String), Vec<String>>>,
    pub(crate) sync_coord: Arc<IndexSyncCoordinator>,
    pub(crate) discovery_generation: AtomicU64,
    pub(crate) mcp_cache_epoch: AtomicU64,
    pub(crate) mcp_catalog_cache: Mutex<super::inference::mcp::McpCatalogCache>,
    pub(crate) remote_agent_io_lock: RwLock<()>,
    pub(crate) mcp_preview_cache: Mutex<VecDeque<zenpie_api::mcp_registry::Preview>>,
    pub(crate) mcp_oauth_flows: Mutex<super::mcp_servers::PendingMcpOAuthFlows>,
    pub(crate) mcp_oauth_refresh_locks: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) provider_models: Arc<super::provider_models::ProviderModelsStore>,
    pub(crate) provider_oauth: Arc<super::admin::ProviderOAuthCoordinator>,
    pub(crate) media: Arc<super::media::MediaStore>,
    pub(crate) keypool_health_dirty: Arc<tokio::sync::Notify>,
    pub(crate) staged: Mutex<BTreeMap<String, zenpie_host::discovery::Staged>>,
    pub(crate) dev_network: bool,
    pub(crate) allow_stdio_mcp: bool,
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
}

fn build_outbound_clients_from_net(
    net: &zenpie_core::net::NetConfig,
    allow_private_ip: bool,
) -> Result<OutboundClients, GatewayError> {
    let discovery_resolved = net.network.as_ref().and_then(|nc| {
        let target = nc.select_target(zenpie_x::proxy::ProxyScope::PluginRegistry);
        (!target.is_inherit()).then(|| nc.resolve_target(&target))
    });
    let discovery_net = zenpie_core::net::NetConfig {
        max_redirects: 5,
        no_proxy: net.no_proxy || discovery_resolved.as_ref().is_some_and(|p| p.is_direct()),
        resolved_proxy: discovery_resolved.or_else(|| net.resolved_proxy.clone()),
        ..net.clone()
    };
    let discovery_http = zenpie_core::net::http_client(&discovery_net)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let plugin_http = zenpie_core::net::plugin_http_client(net, !allow_private_ip)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(OutboundClients {
        discovery_http,
        plugin_http,
    })
}

pub(crate) struct SharedInit {
    pub(crate) dirs: Dirs,
    pub(crate) instance_id: String,
    pub(crate) key: MasterKey,
    pub(crate) config: GatewayConfig,
    pub(crate) host_policy: HostPolicy,
    pub(crate) http_policy: HttpPolicy,
    pub(crate) allow_stdio_mcp: bool,
    pub(crate) guard: Arc<CrashGuard>,
    pub(crate) safe_mode: bool,
}

impl Shared {
    pub(crate) fn new(init: SharedInit) -> Result<Arc<Self>, GatewayError> {
        let SharedInit {
            dirs,
            instance_id,
            key,
            config,
            host_policy,
            http_policy,
            allow_stdio_mcp,
            guard,
            safe_mode,
        } = init;
        let config = Arc::new(ArcSwap::from_pointee(config));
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
        let active_network = net_override.clone().unwrap_or_default();
        let net = build_net_config(&config.load().net, net_override)?;
        let clients = build_outbound_clients_from_net(&net, http_policy.allow_private_ip)?;
        let plugin_transport = Arc::new(ReqwestTransport::with_client_and_config(
            clients.plugin_http,
            net.clone(),
            !http_policy.allow_private_ip,
        ));
        let plugin_private_transport = Arc::new(LazyPrivateTransport::new(
            net,
            http_policy.allow_private_ip,
            Arc::clone(&plugin_transport),
        ));
        let discovery_http = clients.discovery_http;
        let revision = Arc::new(AtomicU64::new(1));
        let services = HostServices {
            http: Some(Arc::clone(&plugin_transport) as Arc<dyn HttpTransport>),
            http_private: Some(Arc::clone(&plugin_private_transport) as Arc<dyn HttpTransport>),
            http_policy,
            host_grants: Some(Arc::new(ConfigGrants(Arc::clone(&config)))),
            settings: Some(Arc::new(ConfigSettings {
                config: Arc::clone(&config),
                bus: Arc::clone(&bus),
                revision: Some(Arc::clone(&revision)),
                router_cache: ArcSwapOption::empty(),
            })),
            events: Some(logs.clone()),
            logs: Some(logs.clone()),
            storage: Some(Arc::new(DirStorage::new(dirs.plugins()))),
            keypools: Some(keypools.clone()),
            bus: Some(Arc::clone(&bus)),
            local_probe: None,
            allow_stdio_mcp,
        };
        let protocol_max_instances = config.load().protocol.max_instances;
        let runtime_cfg = zenpie_host::wasm::RuntimeConfig {
            protocol_max_instances,
            provider_call_timeout: super::inference::REQUEST_BUDGET,
            ..zenpie_host::wasm::RuntimeConfig::default()
        };
        let loader = Loader::new(WasmRuntime::new(runtime_cfg), Arc::clone(&bus), services)
            .with_crash_guard(Arc::clone(&guard))
            .with_metadata_cache(dirs.cache.join("plugin-metadata.json"))
            .with_allocator_collect_hook(collect_allocator_memory);
        let ledger = match std::fs::read_to_string(dirs.data.join("trust-ledger.toml")) {
            Ok(text) => TrustLedger::from_toml(&text).map_err(GatewayError::Config)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
            Err(e) => return Err(GatewayError::Config(e.to_string())),
        };
        let _ = zenpie_host::discovery::Staged::cleanup_stale_staging_dirs(
            &dirs.plugins(),
            Duration::from_secs(3600),
        );
        let staged = zenpie_host::discovery::load_valid_staged(&dirs.state, &host_policy);
        let (events, _) = broadcast::channel(256);
        let started = Instant::now();
        let shared = Arc::new(Self {
            mcp_preview_cache: Mutex::new(VecDeque::new()),
            mcp_oauth_flows: Mutex::new(super::mcp_servers::PendingMcpOAuthFlows::default()),
            mcp_oauth_refresh_locks: Mutex::new(BTreeMap::new()),
            provider_models: Arc::new(super::provider_models::ProviderModelsStore::open(
                &dirs.cache,
            )),
            provider_oauth: Arc::new(super::admin::ProviderOAuthCoordinator::open(&dirs.state)),
            media: Arc::new(super::media::MediaStore::open(&dirs.cache)),
            dirs,
            instance_id,
            key,
            config,
            config_write_lock: Mutex::new(()),
            network: RwLock::new(active_network),
            revision,
            events,
            sse_clients: AtomicUsize::new(0),
            peer_wake: Notify::new(),
            sync_wake: Notify::new(),
            models_wake: Notify::new(),
            monitor_last_emit_ms: AtomicU64::new(0),
            monitor_pending: AtomicBool::new(false),
            loader,
            bus,
            keypools,
            peers: Arc::new(super::federation::PeerManager::default()),
            inflight: Arc::new(super::trace::InFlightRegistry::default()),
            activity: Arc::new(activity::GatewayActivity::new(started)),
            pipeline: super::pipeline::PipelineManager::default(),
            usage_plugin_cache: RwLock::new(None),
            protocol: super::protocol::ProtocolManager::default(),
            quota_cache: super::admin::ProviderQuotaCache::default(),
            ledger: Mutex::new(ledger),
            plugins: Mutex::new(BTreeMap::new()),
            guard,
            host_policy,
            started,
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
            allow_stdio_mcp,
            http_policy,
            effort_clamp: Mutex::new(BTreeMap::new()),
            sync_coord: Arc::new(IndexSyncCoordinator::default()),
            discovery_generation: AtomicU64::new(1),
            mcp_cache_epoch: AtomicU64::new(0),
            mcp_catalog_cache: Mutex::new(super::inference::mcp::McpCatalogCache::default()),
            remote_agent_io_lock: RwLock::new(()),
            keypool_health_dirty,
            staged: Mutex::new(staged),
            clock: OffsetClock::default(),
        });
        shared.init_keypools()?;
        {
            let weak_log = Arc::downgrade(&shared);
            shared.logs.set_on_entry(Arc::new(move || {
                if let Some(s) = weak_log.upgrade() {
                    s.notify_monitor("log");
                }
            }));
            let weak_phase = Arc::downgrade(&shared);
            let weak_pred = Arc::downgrade(&shared);
            shared.inflight.set_emit_sink_when(
                Arc::new(move |payload| {
                    if let Some(s) = weak_phase.upgrade() {
                        let is_terminal = matches!(
                            payload.get("phase").and_then(Value::as_str),
                            Some("completed" | "cancelled" | "failed")
                        );
                        if s.has_event_subscribers() {
                            s.emit("request.phase", payload);
                        }
                        if is_terminal {
                            s.notify_monitor("trace");
                        }
                    }
                }),
                Arc::new(move || {
                    weak_pred
                        .upgrade()
                        .is_some_and(|s| s.has_event_subscribers())
                }),
            );
        }
        let weak = Arc::downgrade(&shared);
        shared
            .keypools
            .set_on_report(Arc::new(move |plugin_id, pool_id, key_id, outcome| {
                let Some(s) = weak.upgrade() else {
                    return;
                };
                if !matches!(outcome, KeyOutcome::Ok) {
                    s.bump_mcp_cache_epoch();
                }
                s.notify_monitor("keypool");
                s.pipeline.emit_event_lazy(
                    &s,
                    "keypool.outcome",
                    || {
                        let (outcome_str, cooldown_ms) = match outcome {
                            KeyOutcome::Ok => ("ok", None),
                            KeyOutcome::RateLimited(d) => {
                                ("rate_limited", d.map(|dur| dur.as_millis() as u64))
                            }
                            KeyOutcome::QuotaExhausted(d) => {
                                ("quota_exhausted", d.map(|dur| dur.as_millis() as u64))
                            }
                            KeyOutcome::TransientError => ("transient_error", None),
                            KeyOutcome::Unauthorized => ("unauthorized", None),
                        };
                        json!({
                            "plugin_id": plugin_id,
                            "pool_id": pool_id,
                            "key_id": key_id,
                            "outcome": outcome_str,
                            "cooldown_ms": cooldown_ms,
                        })
                    },
                    &[],
                );
            }));
        Ok(shared)
    }

    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub(crate) fn now_ms(&self) -> u64 {
        self.clock.now_unix_ms()
    }

    pub(crate) fn has_event_subscribers(&self) -> bool {
        self.sse_clients.load(Ordering::Acquire) > 0 || self.events.receiver_count() > 0
    }

    pub(crate) fn emit(&self, event: &str, data: Value) {
        self.dispatch_background_wakes(event, &data);
        if !self.has_event_subscribers() {
            return;
        }
        let _ = self.events.send(Event {
            event: event.to_string(),
            revision: self.revision(),
            data,
        });
    }

    pub(crate) fn notify_monitor(self: &Arc<Self>, kind: &'static str) {
        if !self.has_event_subscribers() {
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
                if !s.has_event_subscribers() {
                    return;
                }
                let ts = (s.started.elapsed().as_millis() as u64).saturating_add(COALESCE_MS);
                s.monitor_last_emit_ms.store(ts, Ordering::Release);
                s.emit("monitor.updated", json!({ "kind": "coalesced" }));
            });
        }
    }

    pub(crate) fn bump_mcp_cache_epoch(&self) {
        self.mcp_cache_epoch.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn invalidate_mcp_catalog_cache(&self) {
        self.bump_mcp_cache_epoch();
        lock(&self.mcp_catalog_cache).clear();
    }

    pub(crate) fn purge_idle_mcp_catalog_cache(&self) {
        lock(&self.mcp_catalog_cache).purge_expired();
    }

    fn persist_config(&self, next: GatewayConfig) -> Result<(), GatewayError> {
        next.save(&self.dirs.data.join("gateway.json"))
            .map_err(|e| GatewayError::Config(e.to_string()))?;
        self.config.store(Arc::new(next));
        Ok(())
    }

    pub(crate) fn mutate_config<T>(
        &self,
        what: &str,
        f: impl FnOnce(&mut GatewayConfig) -> Result<T, GatewayError>,
    ) -> Result<T, GatewayError> {
        let (out, mcp_dirty) = {
            let _guard = lock(&self.config_write_lock);
            let prev = self.config.load();
            let mut next = (**prev).clone();
            let out = f(&mut next)?;
            let mcp_dirty = mcp_config_changed(&prev, &next);
            self.persist_config(next)?;
            (out, mcp_dirty)
        };
        if mcp_dirty {
            self.bump_mcp_cache_epoch();
        }
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit("config.changed", json!({ "what": what }));
        Ok(out)
    }

    pub(crate) fn try_mutate_config<T>(
        &self,
        what: &str,
        f: impl FnOnce(&mut GatewayConfig) -> Result<Option<T>, GatewayError>,
    ) -> Result<Option<T>, GatewayError> {
        let (out, mcp_dirty) = {
            let _guard = lock(&self.config_write_lock);
            let prev = self.config.load();
            let mut next = (**prev).clone();
            let Some(out) = f(&mut next)? else {
                return Ok(None);
            };
            let mcp_dirty = mcp_config_changed(&prev, &next);
            self.persist_config(next)?;
            (out, mcp_dirty)
        };
        if mcp_dirty {
            self.bump_mcp_cache_epoch();
        }
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit("config.changed", json!({ "what": what }));
        Ok(Some(out))
    }

    pub(crate) fn config(&self) -> Arc<GatewayConfig> {
        self.config.load_full()
    }

    pub(crate) fn http_client(&self) -> Arc<reqwest::Client> {
        self.http.load_full()
    }

    pub(crate) fn network_config(&self) -> zenpie_x::proxy::NetworkConfig {
        self.network
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn proxy_for_scope(
        &self,
        scope: zenpie_x::proxy::ProxyScope<'_>,
    ) -> zenpie_x::proxy::ResolvedProxy {
        let net = self.network_config();
        let target = net.select_target(scope);
        if matches!(
            target,
            zenpie_x::proxy::ProxyTarget::Inherit | zenpie_x::proxy::ProxyTarget::System
        ) && matches!(
            net.default_target,
            zenpie_x::proxy::ProxyTarget::Inherit | zenpie_x::proxy::ProxyTarget::System
        ) {
            let cfg = self.config();
            zenpie_x::proxy::resolve_proxy(&net, cfg.net.proxy.as_deref())
        } else {
            net.resolve_target(&target)
        }
    }

    pub(crate) fn call_ctx_for_scope(
        &self,
        budget: Duration,
        scope: zenpie_x::proxy::ProxyScope<'_>,
    ) -> zenpie_host::bus::CallContext {
        zenpie_host::bus::CallContext::host()
            .with_budget(budget)
            .with_proxy_override(self.proxy_for_scope(scope))
    }

    pub(crate) fn mcp_call_ctx(&self, budget: Duration) -> zenpie_host::bus::CallContext {
        let active_mcp = self.bus.active(Slot::Mcp).map(|r| r.plugin_id);
        self.call_ctx_for_scope(
            budget,
            zenpie_x::proxy::ProxyScope::McpAndTools {
                plugin_id: active_mcp.as_deref(),
            },
        )
    }

    pub(crate) fn apply_network_config(
        &self,
        net_cfg: &zenpie_x::proxy::NetworkConfig,
    ) -> Result<zenpie_x::proxy::NetworkConfig, GatewayError> {
        let normalized = net_cfg.normalized();
        normalized
            .validate()
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        let cfg = self.config();
        let core_net = build_net_config(&cfg.net, Some(normalized.clone()))?;
        let clients =
            build_outbound_clients_from_net(&core_net, self.http_policy.allow_private_ip)?;
        zenpie_x::proxy::save_network_config(&self.dirs, &normalized)
            .map_err(|e| GatewayError::Config(format!("保存 network.toml 失败：{e}")))?;
        *self.network.write().unwrap_or_else(PoisonError::into_inner) = normalized.clone();
        self.http.store(Arc::new(clients.discovery_http));
        self.plugin_transport
            .swap_network_config(core_net.clone(), clients.plugin_http);
        self.plugin_private_transport.update_config(core_net);
        self.peers.clear_http_clients();
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit(
            "network.updated",
            json!({
                "default_target": normalized.default_target.to_wire_string(),
            }),
        );
        Ok(normalized)
    }

    pub(crate) fn slot_enabled(&self, slot: Slot) -> bool {
        self.bus.active(slot).is_some()
            || lock(&self.plugins).values().any(|rec| {
                matches!(rec.state, PluginState::Active { .. })
                    && rec
                        .candidate
                        .as_ref()
                        .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == slot))
            })
    }

    pub(crate) fn mcp_enabled(&self) -> bool {
        self.slot_enabled(Slot::Mcp)
    }

    pub(crate) fn router_enabled(&self) -> bool {
        self.slot_enabled(Slot::Router)
    }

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

    pub(crate) fn rebuild_keypools(&self) -> Result<(), GatewayError> {
        self.rebuild_keypools_resetting(None)
    }

    pub(crate) fn rebuild_keypools_resetting(
        &self,
        reset_key: Option<(&str, &str, u64)>,
    ) -> Result<(), GatewayError> {
        let single = reset_key.map(|(p, pool, id)| vec![(p.to_string(), pool.to_string(), id)]);
        self.rebuild_keypools_resetting_many(single.as_deref().unwrap_or(&[]))
    }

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
        self.quota_cache.invalidate();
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

    pub fn flush_keypool_health(&self) {
        let now_ms = zenpie_x::now_unix_ms();
        let payload = KeypoolHealthFile {
            schema_version: 1,
            updated_at_ms: now_ms,
            entries: self.keypools.export_health(now_ms),
        };
        if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&payload) {
            let _ = zenpie_x::atomic_write(&self.dirs.keypool_health_path(), &bytes);
        }
    }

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
}

fn mcp_config_changed(prev: &GatewayConfig, next: &GatewayConfig) -> bool {
    prev.plugin_settings != next.plugin_settings
        || prev.active_plugins != next.active_plugins
        || prev.peers != next.peers
        || prev.granted_hosts != next.granted_hosts
        || prev.zone != next.zone
        || prev.env != next.env
        || prev.api_keys != next.api_keys
        || prev.model_visibility != next.model_visibility
        || prev.zone_profiles != next.zone_profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_private_transport_initializes_only_on_demand_and_resets_on_config_update() {
        let net = zenpie_core::net::NetConfig {
            native_roots: false,
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        };
        let fallback = Arc::new(ReqwestTransport::new(
            zenpie_core::net::http_client(&net).expect("fallback client"),
        ));
        let lazy = LazyPrivateTransport::new(net.clone(), false, fallback);
        assert!(
            !lazy.is_initialized(),
            "must not allocate client at startup"
        );

        let t1 = lazy.get_or_init().expect("lazy init");
        assert!(lazy.is_initialized());
        let t2 = lazy.get_or_init().expect("reuse initialized");
        assert!(Arc::ptr_eq(&t1, &t2));

        lazy.update_config(net);
        assert!(
            !lazy.is_initialized(),
            "network hot-reload clears cached private client until next demand"
        );
    }

    #[test]
    fn allocator_collect_hook_invokes_registered_callback() {
        static CALLS: AtomicU64 = AtomicU64::new(0);
        fn bump() {
            CALLS.fetch_add(1, Ordering::SeqCst);
        }
        register_allocator_collect_hook(bump);
        let before = CALLS.load(Ordering::SeqCst);
        collect_allocator_memory();
        assert_eq!(CALLS.load(Ordering::SeqCst), before + 1);
    }
}
