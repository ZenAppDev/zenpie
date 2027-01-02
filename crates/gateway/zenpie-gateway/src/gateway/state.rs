pub(crate) mod activity;
mod plugin_queries;
mod plugins;
mod router_settings;

use self::router_settings::synthesize_router_settings_for_runtime;
pub(crate) use self::router_settings::{
    effective_router_config, heal_legacy_prefixed_candidates, synthesize_router_settings,
};

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use arc_swap::{ArcSwap, ArcSwapOption};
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
use zenpie_x::json::{Value, json};

use super::GatewayError;
use super::logs::PersistentLogSink;

pub(crate) struct CachedRouterSettings {
    revision: u64,
    models_epoch: u64,
    plugin_id: String,
    value: Value,
}

pub(crate) struct ConfigSettings {
    pub(crate) config: Arc<ArcSwap<GatewayConfig>>,
    pub(crate) bus: Arc<SlotBus>,
    pub(crate) provider_models: Option<Arc<super::provider_models::ProviderModelsStore>>,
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
        let rev_opt = (module_id == "default")
            .then_some(self.revision.as_ref())
            .flatten();
        let rev = rev_opt.map(|r| r.load(Ordering::Acquire));
        let models_epoch = self.provider_models.as_ref().map_or(0, |pm| pm.epoch());
        if let Some(rev) = rev
            && let Some(hit) = self.router_cache.load_full()
            && hit.revision == rev
            && hit.models_epoch == models_epoch
            && hit.plugin_id == plugin_id
        {
            return Ok(hit.value.clone());
        }
        let cfg = self.config.load();
        let val = synthesize_router_settings_for_runtime(
            &cfg,
            &self.bus,
            self.provider_models.as_deref(),
            plugin_id,
            module_id,
        );
        if let Some(rev) = rev
            && !cfg.router.is_empty()
            && self
                .bus
                .active(Slot::Router)
                .is_some_and(|r| r.plugin_id == plugin_id)
        {
            self.router_cache.store(Some(Arc::new(CachedRouterSettings {
                revision: rev,
                models_epoch,
                plugin_id: plugin_id.to_string(),
                value: val.clone(),
            })));
        }
        Ok(val)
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

struct LazyTransportState {
    net: zenpie_core::net::NetConfig,
    transport: Option<Arc<ReqwestTransport>>,
}

pub(crate) struct LazyOutboundTransport {
    filter_dangerous_dns: bool,
    fallback: Option<Arc<LazyOutboundTransport>>,
    state: Mutex<LazyTransportState>,
}

impl LazyOutboundTransport {
    fn new(net: zenpie_core::net::NetConfig, filter_dangerous_dns: bool) -> Self {
        Self {
            filter_dangerous_dns,
            fallback: None,
            state: Mutex::new(LazyTransportState {
                net,
                transport: None,
            }),
        }
    }

    fn new_private(
        net: zenpie_core::net::NetConfig,
        allow_private_ip: bool,
        fallback: Arc<LazyOutboundTransport>,
    ) -> Self {
        Self {
            filter_dangerous_dns: true,
            fallback: allow_private_ip.then_some(fallback),
            state: Mutex::new(LazyTransportState {
                net,
                transport: None,
            }),
        }
    }

    fn update_config(&self, net: zenpie_core::net::NetConfig) {
        let mut guard = lock(&self.state);
        guard.net = net;
        guard.transport = None;
    }

    fn swap_network_config(
        &self,
        net: zenpie_core::net::NetConfig,
        client: zenpie_x::http::Client,
    ) {
        let mut guard = lock(&self.state);
        if let Some(existing) = &guard.transport {
            existing.swap_network_config(net.clone(), client);
            guard.net = net;
        } else {
            guard.transport = Some(Arc::new(ReqwestTransport::with_client_and_config(
                client,
                net.clone(),
                self.filter_dangerous_dns,
            )));
            guard.net = net;
        }
    }

    fn get_or_init(&self) -> Result<Arc<ReqwestTransport>, PluginError> {
        if let Some(fallback) = &self.fallback {
            return fallback.get_or_init();
        }
        let mut guard = lock(&self.state);
        if let Some(existing) = &guard.transport {
            return Ok(Arc::clone(existing));
        }
        let transport = Arc::new(
            ReqwestTransport::from_plugin_config(&guard.net, self.filter_dangerous_dns)
                .map_err(|e| PluginError::internal(format!("初始化出站 HTTP 客户端失败：{e}")))?,
        );
        guard.transport = Some(Arc::clone(&transport));
        Ok(transport)
    }
}

impl HttpTransport for LazyOutboundTransport {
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
    pub(super) assistants: super::assistants::Manager,
    pub(crate) dirs: Dirs,
    pub(crate) instance_id: String,
    pub(crate) key: MasterKey,
    pub(crate) config: Arc<ArcSwap<GatewayConfig>>,
    config_write_lock: Mutex<()>,
    network_write_lock: Mutex<()>,
    keypools_write_lock: Mutex<()>,
    pub(crate) network: ArcSwap<zenpie_x::proxy::NetworkConfig>,
    default_proxy: ArcSwap<zenpie_x::proxy::ResolvedProxy>,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) events: broadcast::Sender<Event>,
    pub(crate) peer_wake: Notify,
    pub(crate) sync_wake: Notify,
    pub(crate) models_wake: Notify,
    pub(crate) plugin_sync_wake: Notify,
    pub(crate) skills_sync_wake: Notify,
    monitor_last_emit_ms: AtomicU64,
    monitor_pending: AtomicBool,
    pub(crate) loader: Loader,
    pub(crate) bus: Arc<SlotBus>,
    pub(crate) keypools: Arc<HostKeyPools>,
    pub(crate) peers: Arc<super::federation::PeerManager>,
    pub(crate) inflight: Arc<super::trace::InFlightRegistry>,
    pub(crate) browser_images: Arc<super::trace::browser_images::BrowserImages>,
    pub(crate) activity: Arc<activity::GatewayActivity>,
    pub(crate) pipeline: super::pipeline::PipelineManager,
    pub(crate) usage_plugin_cache: RwLock<UsagePluginCache>,
    pub(crate) protocol: super::protocol::ProtocolManager,
    pub(crate) quota_cache: super::admin::ProviderQuotaCache,
    pub(crate) ledger: Arc<Mutex<TrustLedger>>,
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
    pub(crate) http: ArcSwapOption<zenpie_x::http::Client>,
    pub(crate) http_net: Mutex<zenpie_core::net::NetConfig>,
    pub(crate) plugin_transport: Arc<LazyOutboundTransport>,
    pub(crate) plugin_private_transport: Arc<LazyOutboundTransport>,
    pub(crate) http_policy: HttpPolicy,
    pub(crate) effort_clamp: Mutex<HashMap<(String, String), Vec<String>>>,
    pub(crate) sync_coord: Arc<IndexSyncCoordinator>,
    pub(crate) discovery_generation: AtomicU64,
    pub(crate) mcp_cache_epoch: AtomicU64,
    pub(crate) mcp_catalog_cache: Mutex<super::inference::mcp::McpCatalogCache>,
    pub(crate) remote_agent_io_lock: RwLock<()>,
    pub(crate) mcp_preview_cache: Mutex<VecDeque<(zenpie_api::mcp_registry::Preview, bool)>>,
    pub(crate) mcp_oauth_flows: Mutex<super::mcp_servers::PendingMcpOAuthFlows>,
    pub(crate) mcp_oauth_refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) provider_models: Arc<super::provider_models::ProviderModelsStore>,
    pub(crate) provider_oauth: Arc<super::admin::ProviderOAuthCoordinator>,
    pub(crate) media: Arc<super::media::MediaStore>,
    pub(crate) keypool_health_dirty: Arc<tokio::sync::Notify>,
    pub(crate) staged: Mutex<HashMap<String, zenpie_host::discovery::Staged>>,
    pub(crate) dev_network: bool,
    pub(crate) allow_stdio_mcp: bool,
    pub(crate) local_host_enabled: bool,
    pub(crate) local_host: Option<Arc<zenpie_agent::LocalHost>>,
    pub(crate) agent_autosync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) plugin_update_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) skills_update_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) ota: Arc<super::ota::GatewayOtaManager>,
    pub(crate) catalog_icons_cache: Mutex<BTreeMap<String, String>>,
    pub(crate) skills_sessions: Arc<super::skills_hub::SkillsSessionStore>,
    pub(crate) local_import_sessions: Arc<super::local_import::LocalImportSessionStore>,
}

/// Internal request extension recording whether the originating admin TCP peer
/// is a loopback address (`127.0.0.0/8`, `::1`, or IPv4-mapped loopback).
///
/// Populated ONLY from TCP `ConnectInfo<SocketAddr>` at WS upgrade (or direct
/// router call); never derived from client-controlled HTTP headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerLocality {
    is_loopback: bool,
}

fn is_loopback_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

impl PeerLocality {
    #[cfg(test)]
    pub(crate) const LOOPBACK: Self = Self { is_loopback: true };
    pub(crate) const REMOTE: Self = Self { is_loopback: false };

    pub(crate) fn from_addr(addr: std::net::SocketAddr) -> Self {
        Self {
            is_loopback: is_loopback_ip(addr.ip()),
        }
    }

    fn missing_connect_info_default() -> Self {
        #[cfg(test)]
        {
            Self::LOOPBACK
        }
        #[cfg(not(test))]
        {
            Self::REMOTE
        }
    }

    pub(crate) fn is_loopback(self) -> bool {
        self.is_loopback
    }
}

impl<S> axum::extract::FromRequestParts<S> for PeerLocality
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        if let Some(loc) = parts.extensions.get::<PeerLocality>().copied() {
            return Ok(loc);
        }
        if let Some(axum::extract::ConnectInfo(addr)) = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .copied()
        {
            return Ok(Self::from_addr(addr));
        }
        Ok(Self::missing_connect_info_default())
    }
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

fn discovery_net_config(net: &zenpie_core::net::NetConfig) -> zenpie_core::net::NetConfig {
    let discovery_resolved = net.network.as_ref().and_then(|nc| {
        let target = nc.select_target(zenpie_x::proxy::ProxyScope::PluginRegistry);
        (!target.is_inherit()).then(|| nc.resolve_target(&target))
    });
    zenpie_core::net::NetConfig {
        max_redirects: 5,
        no_proxy: net.no_proxy || discovery_resolved.as_ref().is_some_and(|p| p.is_direct()),
        resolved_proxy: discovery_resolved.or_else(|| net.resolved_proxy.clone()),
        ..net.clone()
    }
}

fn validate_outbound_configs(
    net: &zenpie_core::net::NetConfig,
) -> Result<zenpie_core::net::NetConfig, GatewayError> {
    let discovery_net = discovery_net_config(net);
    zenpie_core::net::validate_net_config(&discovery_net)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    zenpie_core::net::validate_net_config(net).map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(discovery_net)
}

fn build_outbound_clients(
    net: &zenpie_core::net::NetConfig,
    allow_private_ip: bool,
    dev_network: bool,
) -> Result<
    (
        zenpie_core::net::NetConfig,
        zenpie_x::http::Client,
        zenpie_x::http::Client,
    ),
    GatewayError,
> {
    let discovery_net = discovery_net_config(net);
    let discovery = if dev_network {
        zenpie_core::net::http_client(&discovery_net)
    } else {
        zenpie_core::net::public_http_client(&discovery_net)
    }
    .map_err(|e| GatewayError::Config(e.to_string()))?;
    let plugin = zenpie_core::net::plugin_http_client(net, !allow_private_ip)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok((discovery_net, discovery, plugin))
}

pub(crate) struct SharedInit {
    pub(crate) dirs: Dirs,
    pub(crate) instance_id: String,
    pub(crate) key: MasterKey,
    pub(crate) config: GatewayConfig,
    pub(crate) host_policy: HostPolicy,
    pub(crate) http_policy: HttpPolicy,
    pub(crate) allow_stdio_mcp: bool,
    pub(crate) local_host_enabled: bool,
    pub(crate) ota_relaunch_args: Vec<String>,
    pub(crate) guard: Arc<CrashGuard>,
    pub(crate) safe_mode: bool,
}

impl Shared {
    pub(crate) fn new_timed(init: SharedInit) -> Result<(Arc<Self>, f64), GatewayError> {
        let SharedInit {
            dirs,
            instance_id,
            key,
            config,
            host_policy,
            http_policy,
            allow_stdio_mcp,
            local_host_enabled,
            ota_relaunch_args,
            guard,
            safe_mode,
        } = init;
        let config = Arc::new(ArcSwap::from_pointee(config));
        let bus = Arc::new(SlotBus::new());
        let keypools = Arc::new(HostKeyPools::default());
        let keypool_health_dirty = Arc::new(Notify::new());
        let dirty_notify = Arc::clone(&keypool_health_dirty);
        keypools.set_on_change(Arc::new(move || dirty_notify.notify_one()));
        let logs = Arc::new(PersistentLogSink::open(
            dirs.logs.clone(),
            Arc::clone(&keypools),
        ));
        let net_override = zenpie_x::proxy::load_network_config_if_exists(&dirs)
            .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?;
        let active_network = net_override.clone().unwrap_or_default();
        let net = build_net_config(&config.load().net, net_override)?;
        let t_clients = Instant::now();
        let discovery_net = validate_outbound_configs(&net)?;
        let plugin_transport = Arc::new(LazyOutboundTransport::new(
            net.clone(),
            !http_policy.allow_private_ip,
        ));
        let plugin_private_transport = Arc::new(LazyOutboundTransport::new_private(
            net,
            http_policy.allow_private_ip,
            Arc::clone(&plugin_transport),
        ));
        let outbound_clients_ms = t_clients.elapsed().as_secs_f64() * 1000.0;
        let revision = Arc::new(AtomicU64::new(1));
        let provider_models = Arc::new(super::provider_models::ProviderModelsStore::open(
            &dirs.cache,
        ));
        let services = HostServices {
            http: Some(Arc::clone(&plugin_transport) as Arc<dyn HttpTransport>),
            http_private: Some(Arc::clone(&plugin_private_transport) as Arc<dyn HttpTransport>),
            http_policy,
            host_grants: Some(Arc::new(ConfigGrants(Arc::clone(&config)))),
            settings: Some(Arc::new(ConfigSettings {
                config: Arc::clone(&config),
                bus: Arc::clone(&bus),
                provider_models: Some(Arc::clone(&provider_models)),
                revision: Some(Arc::clone(&revision)),
                router_cache: ArcSwapOption::empty(),
            })),
            events: Some(logs.clone()),
            logs: Some(logs.clone()),
            storage: Some(Arc::new(DirStorage::new(dirs.plugins()))),
            keypools: Some(keypools.clone()),
            bus: Some(Arc::clone(&bus)),
            local_probe: None,
            assets_dir: None,
            allow_stdio_mcp,
        };
        let runtime_cfg = zenpie_host::wasm::RuntimeConfig {
            protocol_max_instances: config.load().protocol.max_instances,
            provider_call_timeout: super::inference::REQUEST_BUDGET,
            ..zenpie_host::wasm::RuntimeConfig::default()
        };
        let loader = Loader::new(WasmRuntime::new(runtime_cfg), Arc::clone(&bus), services)
            .with_crash_guard(Arc::clone(&guard))
            .with_metadata_cache(dirs.cache.join("plugin-metadata.json"))
            .with_allocator_collect_hook(collect_allocator_memory);
        let ledger = Arc::new(Mutex::new(
            TrustLedger::load_file(&dirs.trust_ledger_path()).map_err(GatewayError::Config)?,
        ));
        let local_host = if local_host_enabled {
            match zenpie_agent::LocalHost::open_for_current_user_with_ledger(
                dirs.clone(),
                Arc::clone(&ledger),
            ) {
                Ok(h) => Some(Arc::new(h)),
                Err(e) => {
                    tracing::warn!("初始化本机 Agent/Skills 宿主失败：{e}");
                    None
                }
            }
        } else {
            None
        };
        let ota = Arc::new(super::ota::GatewayOtaManager::new(
            dirs.clone(),
            ota_relaunch_args,
        ));
        let skills_sessions = Arc::new(super::skills_hub::SkillsSessionStore::new());
        let local_import_sessions = Arc::new(super::local_import::LocalImportSessionStore::new());
        let _ = zenpie_host::discovery::Staged::cleanup_stale_staging_dirs(
            &dirs.plugins(),
            Duration::from_secs(3600),
        );
        let staged = zenpie_host::discovery::load_valid_staged(&dirs.state, &host_policy);
        let (events, _) = broadcast::channel(256);
        let started = Instant::now();
        let default_proxy =
            zenpie_x::proxy::resolve_proxy(&active_network, config.load().net.proxy.as_deref());
        let shared = Arc::new(Self {
            mcp_preview_cache: Mutex::new(VecDeque::new()),
            mcp_oauth_flows: Mutex::new(super::mcp_servers::PendingMcpOAuthFlows::default()),
            mcp_oauth_refresh_locks: Mutex::new(HashMap::new()),
            provider_models,
            provider_oauth: Arc::new(super::admin::ProviderOAuthCoordinator::open(&dirs.state)),
            media: Arc::new(super::media::MediaStore::open(&dirs.cache)),
            dirs,
            instance_id,
            key,
            config,
            assistants: super::assistants::Manager::default(),
            config_write_lock: Mutex::new(()),
            network_write_lock: Mutex::new(()),
            keypools_write_lock: Mutex::new(()),
            network: ArcSwap::from_pointee(active_network),
            default_proxy: ArcSwap::from_pointee(default_proxy),
            revision,
            events,
            peer_wake: Notify::new(),
            sync_wake: Notify::new(),
            models_wake: Notify::new(),
            plugin_sync_wake: Notify::new(),
            skills_sync_wake: Notify::new(),
            monitor_last_emit_ms: AtomicU64::new(0),
            monitor_pending: AtomicBool::new(false),
            loader,
            bus,
            keypools,
            peers: Arc::new(super::federation::PeerManager::default()),
            inflight: Arc::new(super::trace::InFlightRegistry::default()),
            browser_images: Arc::default(),
            activity: Arc::new(activity::GatewayActivity::new(started)),
            pipeline: super::pipeline::PipelineManager::default(),
            usage_plugin_cache: RwLock::new(None),
            protocol: super::protocol::ProtocolManager::default(),
            quota_cache: super::admin::ProviderQuotaCache::default(),
            ledger,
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
            http: ArcSwapOption::empty(),
            http_net: Mutex::new(discovery_net),
            plugin_transport,
            plugin_private_transport,
            dev_network: http_policy.allow_plain_http,
            allow_stdio_mcp,
            local_host_enabled,
            local_host,
            agent_autosync_lock: Arc::new(tokio::sync::Mutex::new(())),
            plugin_update_lock: Arc::new(tokio::sync::Mutex::new(())),
            skills_update_lock: Arc::new(tokio::sync::Mutex::new(())),
            ota,
            catalog_icons_cache: Mutex::new(BTreeMap::new()),
            skills_sessions,
            local_import_sessions,
            http_policy,
            effort_clamp: Mutex::new(HashMap::new()),
            sync_coord: Arc::new(IndexSyncCoordinator::default()),
            discovery_generation: AtomicU64::new(1),
            mcp_cache_epoch: AtomicU64::new(0),
            mcp_catalog_cache: Mutex::new(super::inference::mcp::McpCatalogCache::default()),
            remote_agent_io_lock: RwLock::new(()),
            keypool_health_dirty,
            staged: Mutex::new(staged.into_iter().collect()),
        });
        shared.init_keypools()?;
        let weak_log = Arc::downgrade(&shared);
        shared.logs.set_on_entry(Arc::new(move || {
            if let Some(s) = weak_log.upgrade() {
                s.notify_monitor("log");
            }
        }));
        let (weak_phase, weak_pred) = (Arc::downgrade(&shared), Arc::downgrade(&shared));
        shared.inflight.set_emit_sink_when(
            Arc::new(move |payload| {
                if let Some(s) = weak_phase.upgrade() {
                    let terminal = matches!(
                        payload.get("phase").and_then(Value::as_str),
                        Some("completed" | "cancelled" | "failed")
                    );
                    if s.has_event_subscribers() {
                        s.emit("request.phase", payload);
                    }
                    if terminal {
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
        let weak = Arc::downgrade(&shared);
        shared
            .keypools
            .set_on_report(Arc::new(move |plugin_id, pool_id, key_id, outcome| {
                let Some(s) = weak.upgrade() else { return };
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
                                ("rate_limited", d.map(|x| x.as_millis() as u64))
                            }
                            KeyOutcome::QuotaExhausted(d) => {
                                ("quota_exhausted", d.map(|x| x.as_millis() as u64))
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
        Ok((shared, outbound_clients_ms))
    }

    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub(crate) fn now_ms(&self) -> u64 {
        zenpie_x::now_unix_ms()
    }

    pub(crate) fn has_event_subscribers(&self) -> bool {
        self.events.receiver_count() > 0
    }

    pub(crate) fn emit(&self, event: &str, data: Value) {
        self.dispatch_background_wakes(event, &data);
        if self.has_event_subscribers() {
            let _ = self.events.send(Event {
                event: event.to_string(),
                revision: self.revision(),
                data,
            });
        }
    }

    fn notify_monitor(self: &Arc<Self>, kind: &'static str) {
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
                tokio::time::sleep(Duration::from_millis(COALESCE_MS)).await;
                let Some(s) = weak.upgrade() else { return };
                s.monitor_pending.store(false, Ordering::Release);
                if s.has_event_subscribers() {
                    let ts = (s.started.elapsed().as_millis() as u64).saturating_add(COALESCE_MS);
                    s.monitor_last_emit_ms.store(ts, Ordering::Release);
                    s.emit("monitor.updated", json!({ "kind": "coalesced" }));
                }
            });
        }
    }

    pub(crate) fn bump_mcp_cache_epoch(&self) {
        self.mcp_cache_epoch.fetch_add(1, Ordering::Release);
    }

    pub fn mcp_cache_epoch(&self) -> u64 {
        self.mcp_cache_epoch.load(Ordering::Acquire)
    }

    pub fn report_key_outcome(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: &str,
        outcome: KeyOutcome,
    ) {
        zenpie_host::wasm::KeyPoolRegistry::report(
            self.keypools.as_ref(),
            plugin_id,
            pool_id,
            key_id,
            outcome,
        );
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

    #[inline(never)]
    pub(crate) fn begin_config_edit<'a>(&'a self, what: &'a str) -> ConfigEdit<'a> {
        let guard = lock(&self.config_write_lock);
        let prev = self.config.load_full();
        let config = (*prev).clone();
        ConfigEdit {
            shared: self,
            what,
            _guard: guard,
            prev,
            config,
        }
    }

    pub(crate) fn config(&self) -> Arc<GatewayConfig> {
        self.config.load_full()
    }

    pub(crate) fn http_client(&self) -> Arc<zenpie_x::http::Client> {
        if let Some(existing) = self.http.load_full() {
            return existing;
        }
        let guard = lock(&self.http_net);
        if let Some(existing) = self.http.load_full() {
            return existing;
        }
        let build = |cfg: &zenpie_core::net::NetConfig| {
            if self.dev_network {
                zenpie_core::net::http_client(cfg)
            } else {
                zenpie_core::net::public_http_client(cfg)
            }
        };
        let client = build(&guard).unwrap_or_else(|err| {
            tracing::warn!("延迟构建发现 HTTP 客户端失败，回退默认配置：{err}");
            build(&zenpie_core::net::NetConfig::default()).expect("default http client")
        });
        let arc = Arc::new(client);
        self.http.store(Some(Arc::clone(&arc)));
        arc
    }

    pub(crate) fn proxy_override_for_scope(
        &self,
        scope: zenpie_x::proxy::ProxyScope<'_>,
    ) -> Option<zenpie_x::proxy::ResolvedProxy> {
        let resolved = self.proxy_for_scope(scope);
        (resolved != **self.default_proxy.load()).then_some(resolved)
    }

    fn proxy_for_scope(
        &self,
        scope: zenpie_x::proxy::ProxyScope<'_>,
    ) -> zenpie_x::proxy::ResolvedProxy {
        use zenpie_x::proxy::ProxyTarget;
        let net = self.network.load();
        let target = net.select_target(scope);
        if matches!(target, ProxyTarget::Inherit | ProxyTarget::System)
            && matches!(
                net.default_target,
                ProxyTarget::Inherit | ProxyTarget::System
            )
        {
            zenpie_x::proxy::resolve_proxy(&net, self.config().net.proxy.as_deref())
        } else {
            net.resolve_target(&target)
        }
    }

    pub(crate) fn call_ctx_for_scope(
        &self,
        budget: Duration,
        scope: zenpie_x::proxy::ProxyScope<'_>,
    ) -> zenpie_host::bus::CallContext {
        let ctx = zenpie_host::bus::CallContext::host().with_budget(budget);
        match self.proxy_override_for_scope(scope) {
            Some(proxy) => ctx.with_proxy_override(proxy),
            None => ctx,
        }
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
        let _net_guard = lock(&self.network_write_lock);
        let normalized = net_cfg.normalized();
        normalized
            .validate()
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        let cfg = self.config();
        let core_net = build_net_config(&cfg.net, Some(normalized.clone()))?;
        let (discovery_net, discovery_http, plugin_http) = build_outbound_clients(
            &core_net,
            self.http_policy.allow_private_ip,
            self.dev_network,
        )?;
        zenpie_x::proxy::save_network_config(&self.dirs, &normalized)
            .map_err(|e| GatewayError::Config(format!("保存 network.toml 失败：{e}")))?;
        let new_default_proxy =
            zenpie_x::proxy::resolve_proxy(&normalized, cfg.net.proxy.as_deref());
        self.network.store(Arc::new(normalized.clone()));
        self.default_proxy.store(Arc::new(new_default_proxy));
        {
            let mut net_guard = lock(&self.http_net);
            *net_guard = discovery_net;
            self.http.store(Some(Arc::new(discovery_http)));
        }
        self.plugin_transport
            .swap_network_config(core_net.clone(), plugin_http);
        self.plugin_private_transport.update_config(core_net);
        self.peers.clear_http_clients();
        if let Some(h) = &self.local_host {
            h.reload_http_client();
        }
        self.ota.refresh_http_client();
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.emit(
            "network.updated",
            json!({ "default_target": normalized.default_target.to_wire_string() }),
        );
        Ok(normalized)
    }

    fn slot_enabled(&self, slot: Slot) -> bool {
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

    fn sync_keypools_from_config(&self, cfg: &GatewayConfig) -> Result<(), GatewayError> {
        for (plugin, pools) in &cfg.keypools {
            for pool in pools.keys() {
                self.replace_keypool(cfg, plugin, pool)?;
            }
        }
        self.keypools.retain_pools(|plugin, pool| {
            cfg.keypools
                .get(plugin)
                .is_some_and(|pools| pools.contains_key(pool))
        });
        Ok(())
    }

    fn init_keypools(&self) -> Result<(), GatewayError> {
        self.sync_keypools_from_config(&self.config())?;
        self.restore_keypool_health();
        Ok(())
    }

    pub(crate) fn rebuild_keypools(&self) -> Result<(), GatewayError> {
        self.rebuild_keypools_resetting_many(&[])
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
        let _kp_guard = lock(&self.keypools_write_lock);
        let now_ms = zenpie_x::now_unix_ms();
        let mut live_health = self.keypools.export_health(now_ms);
        if !reset_keys.is_empty() {
            live_health.retain(|r| {
                !reset_keys
                    .iter()
                    .any(|(p, pool, id)| r.plugin_id == *p && r.pool_id == *pool && r.key_id == *id)
            });
        }
        self.sync_keypools_from_config(&self.config())?;
        if !live_health.is_empty() {
            self.keypools.restore_health(&live_health, now_ms);
        }
        self.flush_keypool_health();
        self.quota_cache.invalidate();
        Ok(())
    }

    fn replace_keypool(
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
        let slots = cfg
            .pool_keys(&self.key, plugin, pool)
            .map_err(|e| GatewayError::Config(e.to_string()))?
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
            Arc::new(zenpie_core::SystemClock),
        );
        Ok(())
    }

    fn restore_keypool_health(&self) {
        let (file, quarantined): (KeypoolHealthFile, _) =
            zenpie_x::load_json_or_quarantine(&self.dirs.keypool_health_path());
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

    pub(crate) fn flush_keypool_health(&self) {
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
                () = tokio::time::sleep(Duration::from_secs(1)) => false,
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

    pub(crate) fn require_local_host(
        &self,
        peer: PeerLocality,
    ) -> Result<Arc<zenpie_agent::LocalHost>, super::admin::AdminError> {
        if !peer.is_loopback() {
            return Err(super::admin::AdminError::new(
                axum::http::StatusCode::FORBIDDEN,
                "local_only",
                "拒绝远程管理连接执行本机操作（仅允许本机回环地址访问）",
            ));
        }
        self.local_host.clone().ok_or_else(|| {
            super::admin::AdminError::new(
                axum::http::StatusCode::BAD_REQUEST,
                "local_only",
                "当前服务运行在无头服务器模式，不支持本机操作",
            )
        })
    }

    pub(crate) fn is_local_plugin(&self, id: &str) -> bool {
        self.local_host.as_ref().is_some_and(|h| h.has_plugin(id))
    }

    pub(crate) fn mutate_ledger(
        &self,
        mutate: &mut dyn FnMut(&mut TrustLedger) -> bool,
    ) -> Result<(), GatewayError> {
        let mut guard = lock(&self.ledger);
        let updated = TrustLedger::mutate_file(&self.dirs.trust_ledger_path(), mutate)
            .map_err(GatewayError::Config)?;
        *guard = updated;
        Ok(())
    }
}

pub(crate) struct ConfigEdit<'a> {
    shared: &'a Shared,
    what: &'a str,
    _guard: std::sync::MutexGuard<'a, ()>,
    prev: Arc<GatewayConfig>,
    pub(crate) config: GatewayConfig,
}

impl ConfigEdit<'_> {
    #[inline(never)]
    pub(crate) fn commit(self) -> Result<(), GatewayError> {
        let ConfigEdit {
            shared,
            what,
            _guard,
            prev,
            config,
        } = self;
        let mcp_dirty = mcp_config_changed(&prev, &config);
        // All configuration edits, including resets, must revoke old preview permits.
        let capture_changed = prev.plugin_settings != config.plugin_settings
            && prev
                .plugin_settings
                .keys()
                .chain(config.plugin_settings.keys())
                .any(|id| {
                    let flag = |cfg: &GatewayConfig| {
                        let settings = cfg.plugin_settings.get(id)?.get("default")?;
                        settings
                            .get("capture_prompt_preview")
                            .or_else(|| settings.get("record_prompt_preview"))
                            .and_then(Value::as_bool)
                    };
                    flag(&prev) != flag(&config)
                });
        shared.persist_config(config)?;
        if capture_changed {
            shared.clear_previews();
        }
        drop(_guard);
        if mcp_dirty {
            shared.bump_mcp_cache_epoch();
        }
        shared.revision.fetch_add(1, Ordering::SeqCst);
        shared.emit("config.changed", json!({ "what": what }));
        Ok(())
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

pub(crate) fn validate_router_config(
    router: &zenpie_core::router::RouterConfig,
) -> Result<(), GatewayError> {
    for route in &router.routes {
        let ctx = format!("路由 `{}`", route.name);
        for raw in &route.reasoning_efforts {
            let effort = raw.trim();
            if !super::provider_models::is_canonical_effort(effort) {
                return Err(GatewayError::Invalid(format!(
                    "{ctx} 的思考强度 `{effort}` 不合法，仅支持 {}",
                    super::provider_models::EFFORT_ORDER.join(" / ")
                )));
            }
        }
    }
    Ok(())
}

/// Centralized router write helper: validates efforts, normalizes router fields,
/// strips caller-supplied `allow_cross_zone_fallback` flags while preserving
/// existing server-side flags, persists `cfg.router`, and mirrors sanitized keys
/// back into any router plugin default settings.
pub(crate) fn apply_router_config(
    cfg: &mut GatewayConfig,
    router_plugin_ids: &[&str],
    mut next: zenpie_core::router::RouterConfig,
) -> Result<zenpie_core::router::RouterConfig, GatewayError> {
    validate_router_config(&next)?;
    next.normalize();
    for route in &mut next.routes {
        route.display_name = route
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        route.max_context_tokens = route.max_context_tokens.filter(|&v| v > 0);
        route.reasoning_efforts =
            super::provider_models::normalize_effort_list(&route.reasoning_efforts);
        route.allow_cross_zone_fallback = false;
        for cand in &mut route.candidates {
            cand.allow_cross_zone_fallback = None;
        }
        if let Some(prev_route) = cfg.router.routes.iter().find(|r| r.name == route.name) {
            route.allow_cross_zone_fallback = prev_route.allow_cross_zone_fallback;
            for next_cand in &mut route.candidates {
                if let Some(prev_cand) = prev_route.candidates.iter().find(|c| {
                    let mut norm = (*c).clone();
                    norm.normalize();
                    norm.target == next_cand.target
                        && norm.plugin == next_cand.plugin
                        && norm.provider == next_cand.provider
                        && norm.peer_id == next_cand.peer_id
                        && norm.model == next_cand.model
                }) {
                    next_cand.allow_cross_zone_fallback = prev_cand.allow_cross_zone_fallback;
                }
            }
        }
    }
    next.disabled_direct_models = next
        .disabled_direct_models
        .into_iter()
        .filter_map(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        })
        .collect();
    let stored = next.clone();
    let primary = router_plugin_ids.first().copied();
    super::provider_models::store_router_config(cfg, primary, next);
    if router_plugin_ids.len() > 1 {
        let view = stored.to_legacy_value();
        for &pid in &router_plugin_ids[1..] {
            super::provider_models::mirror_router_settings(cfg, Some(pid), &view);
        }
    }
    Ok(stored)
}

pub(crate) fn validate_allow_host(host: &str) -> Result<String, GatewayError> {
    let normalized = host.trim().to_ascii_lowercase();
    if !zenpie_host::valid_allow_host(&normalized) {
        return Err(GatewayError::Invalid(format!(
            "主机名 {normalized} 不合法：只写主机名，不带 scheme、端口或路径"
        )));
    }
    Ok(normalized)
}

/// Centralized `granted_hosts` replacement setter enforcing `zenpie_host::valid_allow_host`.
pub(crate) fn set_granted_hosts(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    hosts: &[String],
) -> Result<Vec<String>, GatewayError> {
    let mut normalized = Vec::with_capacity(hosts.len());
    for host in hosts {
        normalized.push(validate_allow_host(host)?);
    }
    normalized.sort();
    normalized.dedup();
    if normalized.is_empty() {
        cfg.granted_hosts.remove(plugin_id);
    } else {
        cfg.granted_hosts
            .insert(plugin_id.to_string(), normalized.clone());
    }
    Ok(normalized)
}

/// Centralized `granted_hosts` append setter enforcing `zenpie_host::valid_allow_host`.
pub(crate) fn grant_host(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    host: &str,
) -> Result<String, GatewayError> {
    let normalized = validate_allow_host(host)?;
    let hosts = cfg.granted_hosts.entry(plugin_id.to_string()).or_default();
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(&normalized)) {
        hosts.push(normalized.clone());
        hosts.sort();
        hosts.dedup();
    }
    Ok(normalized)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use zenpie_host::{Activation, Capabilities, Cardinality, Limits, ModuleDecl, PluginKind};

    pub(crate) struct TestGateway {
        pub(crate) root: PathBuf,
        pub(crate) shared: Arc<Shared>,
    }

    impl Drop for TestGateway {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    pub(crate) fn new_test_gateway(tag: &str, dev_network: bool) -> TestGateway {
        new_test_gateway_opts(tag, dev_network, false)
    }

    pub(crate) fn new_test_gateway_local(tag: &str) -> TestGateway {
        new_test_gateway_opts(tag, false, true)
    }

    fn new_test_gateway_opts(
        tag: &str,
        dev_network: bool,
        local_host_enabled: bool,
    ) -> TestGateway {
        let root =
            std::env::temp_dir().join(format!("zenpie-gw-test-{tag}-{}", zenpie_x::unique_stamp()));
        let dirs = Dirs::under(&root);
        for d in [
            &dirs.config,
            &dirs.data,
            &dirs.state,
            &dirs.cache,
            &dirs.logs,
            &dirs.runtime,
            &dirs.plugins(),
        ] {
            std::fs::create_dir_all(d).expect("create test dir");
        }
        let guard = Arc::new(
            CrashGuard::open(dirs.state.join("crash-guard.json")).expect("open crash guard"),
        );
        let http_policy = HttpPolicy {
            allow_plain_http: dev_network,
            ..HttpPolicy::default()
        };
        let (shared, _) = Shared::new_timed(SharedInit {
            dirs,
            instance_id: format!("inst-{tag}"),
            key: MasterKey::from_bytes([7u8; 32]),
            config: GatewayConfig::default(),
            host_policy: HostPolicy::default(),
            http_policy,
            allow_stdio_mcp: false,
            local_host_enabled,
            ota_relaunch_args: Vec::new(),
            guard,
            safe_mode: false,
        })
        .expect("init test Shared");
        TestGateway { root, shared }
    }

    pub(crate) fn register_test_plugin(shared: &Shared, id: &str, slot: Slot) {
        let manifest = Manifest {
            schema_version: zenpie_host::SCHEMA_VERSION,
            id: id.to_string(),
            name: id.to_string(),
            version: "0.1.0".to_string(),
            abi_version: "1".to_string(),
            decl_version: None,
            kind: PluginKind::Wasm,
            activation: Activation::Eager,
            repository: "https://github.com/example/test-plugin".to_string(),
            description: "test plugin".to_string(),
            license: None,
            min_host_version: None,
            replaces: Vec::new(),
            modules: vec![ModuleDecl {
                slot,
                name: "default".to_string(),
                cardinality: Cardinality::Multi,
            }],
            ui: None,
            capabilities: Capabilities::default(),
            limits: Limits::default(),
        };
        let candidate = Candidate {
            manifest,
            sha256: "0".repeat(64),
            source: "official".to_string(),
        };
        let rec = PluginRecord {
            candidate: Some(candidate),
            rejected_manifest: None,
            rejected_source: None,
            dir: shared.dirs.plugins().join(id),
            state: PluginState::Active {
                instantiated: false,
            },
            icon_svg: None,
            pinned: false,
            can_rollback: false,
        };
        lock(&shared.plugins).insert(id.to_string(), rec);
    }
}
