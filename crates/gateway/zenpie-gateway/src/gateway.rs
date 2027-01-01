#![forbid(unsafe_code)]

pub(crate) mod admin;
pub mod agents;
mod assistants;
pub mod discovery;
pub mod federation;
pub(crate) mod hub;
pub(crate) mod inference;
pub mod ipc;
pub(crate) mod local_import;
pub(crate) mod logs;
pub(crate) mod matrix;
mod mcp_registry;
mod mcp_servers;
pub(crate) mod media;
pub(crate) mod ota;
pub(crate) mod pipeline;
pub(crate) mod protocol;
pub(crate) mod provider_models;
pub(crate) mod remote_agent;
pub(crate) mod routing;
pub(crate) mod skills_hub;
pub(crate) mod state;
pub(crate) mod sync;
pub(crate) mod system;
pub(crate) mod tools_reflect;
pub(crate) mod trace;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use zenpie_core::config::{AdminKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_host::HostPolicy;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::{Endpoint, IpcServer};

pub use state::{Shared, register_allocator_collect_hook};
pub(crate) use state::{SharedInit, collect_allocator_memory, lock};

#[derive(Debug)]
#[non_exhaustive]
pub enum GatewayError {
    Config(String),
    NotFound(String),
    Invalid(String),
    AlreadyRunning(String),
    Bind { addr: String, reason: String },
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(v0) => write!(f, "配置错误：{v0}"),
            Self::NotFound(v0) => write!(f, "{v0} 不存在"),
            Self::Invalid(v0) => write!(f, "{v0}"),
            Self::AlreadyRunning(v0) => write!(f, "已有 zenpie 网关实例在运行（{v0}）"),
            Self::Bind { addr, reason } => write!(f, "绑定 {addr} 失败：{reason}"),
        }
    }
}

impl std::error::Error for GatewayError {}

#[derive(Debug, Clone)]
pub struct GatewayOptions {
    pub dirs: Dirs,
    pub inference_addr: SocketAddr,
    pub admin_addr: SocketAddr,
    pub host_policy: HostPolicy,
    pub http_policy: HttpPolicy,
    pub create_master_key: bool,
    pub bootstrap_admin_key: Option<String>,
    pub zone: Option<String>,
    pub env: Option<String>,
    pub ipc: bool,
    pub allow_stdio_mcp: bool,
    pub local_host_enabled: bool,
    pub ota_relaunch_args: Vec<String>,
}

impl GatewayOptions {
    pub fn local(dirs: Dirs) -> Self {
        Self {
            dirs,
            inference_addr: SocketAddr::from(([127, 0, 0, 1], zenpie_api::DEFAULT_INFERENCE_PORT)),
            admin_addr: SocketAddr::from(([127, 0, 0, 1], zenpie_api::DEFAULT_ADMIN_PORT)),
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            create_master_key: true,
            bootstrap_admin_key: None,
            zone: None,
            env: None,
            ipc: true,
            allow_stdio_mcp: true,
            local_host_enabled: true,
            ota_relaunch_args: Vec::new(),
        }
    }
}

const SHUTDOWN_TASK_DRAIN_BUDGET: Duration = Duration::from_secs(3);

const IPC_SHUTDOWN_BUDGET: Duration = Duration::from_secs(1);

const BIND_RETRY_BUDGET: Duration = Duration::from_secs(2);

pub const IPC_ERR_STARTING: &str = "zenpie 网关正在启动中";

pub const IPC_ERR_STOPPING: &str = "zenpie 网关正在排空停止";

#[derive(Debug)]
enum IpcPhase {
    Starting,
    Ready(Arc<Shared>),
    Stopping,
}

#[derive(Debug)]
pub struct RunningGateway {
    pub shared: Arc<Shared>,
    pub inference_addr: SocketAddr,
    pub admin_addr: SocketAddr,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    ipc_phase: Option<Arc<Mutex<IpcPhase>>>,
    ipc_stop: Option<tokio::sync::oneshot::Sender<()>>,
    ipc_task: Option<tokio::task::JoinHandle<()>>,
}

impl RunningGateway {
    pub fn shutdown(&self) {
        self.shared.request_shutdown();
    }

    pub async fn wait(mut self) {
        shutdown_signal(Arc::clone(&self.shared)).await;
        if let Some(phase) = &self.ipc_phase {
            *phase.lock().unwrap_or_else(PoisonError::into_inner) = IpcPhase::Stopping;
        }
        tracing::info!("zenpie 网关收到停机信号，开始排空退出");

        let tasks = std::mem::take(&mut self.tasks);
        let abort_handles: Vec<_> = tasks
            .iter()
            .map(tokio::task::JoinHandle::abort_handle)
            .collect();
        if tokio::time::timeout(
            SHUTDOWN_TASK_DRAIN_BUDGET,
            futures_util::future::join_all(tasks),
        )
        .await
        .is_err()
        {
            tracing::warn!(
                budget_ms = SHUTDOWN_TASK_DRAIN_BUDGET.as_millis() as u64,
                "网关停机排空超时，强制中止滞留任务以释放监听端口"
            );
            for handle in abort_handles {
                handle.abort();
            }
            tokio::task::yield_now().await;
        }

        self.shared
            .pipeline
            .drain_all_observers(pipeline::OBSERVER_DRAIN_BUDGET)
            .await;
        self.shared.flush_on_shutdown();
        let _ = self.shared.guard.clean_shutdown();

        if let Some(tx) = self.ipc_stop.take() {
            let _ = tx.send(());
        }
        if let Some(mut ipc_task) = self.ipc_task.take()
            && tokio::time::timeout(IPC_SHUTDOWN_BUDGET, &mut ipc_task)
                .await
                .is_err()
        {
            ipc_task.abort();
            let _ = ipc_task.await;
        }
        tracing::info!("zenpie 网关已优雅退出");
    }
}

struct StartupCleanup {
    guard: Option<Arc<CrashGuard>>,
    ipc_phase: Option<Arc<Mutex<IpcPhase>>>,
    ipc_stop: Option<tokio::sync::oneshot::Sender<()>>,
    ipc_task: Option<tokio::task::JoinHandle<()>>,
}

impl StartupCleanup {
    async fn abort_startup(mut self) {
        if let Some(phase) = self.ipc_phase.take() {
            *phase.lock().unwrap_or_else(PoisonError::into_inner) = IpcPhase::Stopping;
        }
        if let Some(guard) = self.guard.take() {
            let _ = guard.clean_shutdown();
        }
        if let Some(tx) = self.ipc_stop.take() {
            let _ = tx.send(());
        }
        if let Some(mut task) = self.ipc_task.take()
            && tokio::time::timeout(IPC_SHUTDOWN_BUDGET, &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for StartupCleanup {
    fn drop(&mut self) {
        if let Some(phase) = self.ipc_phase.take() {
            *phase.lock().unwrap_or_else(PoisonError::into_inner) = IpcPhase::Stopping;
        }
        if let Some(guard) = self.guard.take() {
            let _ = guard.clean_shutdown();
        }
        if let Some(tx) = self.ipc_stop.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.ipc_task.take() {
            task.abort();
        }
    }
}

fn ipc_err_payload(msg: &str) -> Vec<u8> {
    zenpie_x::json::to_vec(&zenpie_x::json::json!({ "err": msg })).unwrap_or_default()
}

pub(crate) async fn shutdown_signal(shared: Arc<Shared>) {
    let mut rx = shared.shutdown.subscribe();
    let _ = rx.wait_for(|stop| *stop).await;
}

pub async fn start(opts: GatewayOptions) -> Result<RunningGateway, GatewayError> {
    let mut cleanup = StartupCleanup {
        guard: None,
        ipc_phase: None,
        ipc_stop: None,
        ipc_task: None,
    };
    match start_inner(opts, &mut cleanup).await {
        Ok(gw) => Ok(gw),
        Err(err) => {
            cleanup.abort_startup().await;
            Err(err)
        }
    }
}

async fn start_inner(
    opts: GatewayOptions,
    cleanup: &mut StartupCleanup,
) -> Result<RunningGateway, GatewayError> {
    let trace_boot = std::env::var_os("ZENPIE_TRACE_BOOT").is_some();
    let t_boot = std::time::Instant::now();
    zenpie_x::tls::prewarm_default_client_config();
    let cfg_err = |e: std::io::Error| GatewayError::Config(e.to_string());
    opts.dirs.ensure().map_err(cfg_err)?;
    let t_dirs = t_boot.elapsed().as_secs_f64() * 1000.0;

    let endpoint = Endpoint::for_runtime(&opts.dirs.runtime);
    let boot_cancelled = Arc::new(AtomicBool::new(false));
    if opts.ipc {
        let server = IpcServer::bind(&endpoint).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                GatewayError::AlreadyRunning(endpoint.display())
            } else {
                GatewayError::Config(format!("IPC 绑定失败：{e}"))
            }
        })?;
        let ipc_phase = Arc::new(Mutex::new(IpcPhase::Starting));
        let (ipc_stop_tx, ipc_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let phase_for_task = Arc::clone(&ipc_phase);
        let cancel_for_task = Arc::clone(&boot_cancelled);
        let ipc_task = tokio::spawn(async move {
            let _ = server
                .serve(
                    move |req| {
                        let phase = Arc::clone(&phase_for_task);
                        let cancelled = Arc::clone(&cancel_for_task);
                        async move {
                            let snapshot = {
                                let guard = phase.lock().unwrap_or_else(PoisonError::into_inner);
                                match &*guard {
                                    IpcPhase::Starting => None,
                                    IpcPhase::Ready(s) => Some(Arc::clone(s)),
                                    IpcPhase::Stopping => {
                                        return ipc_err_payload(IPC_ERR_STOPPING);
                                    }
                                }
                            };
                            let Some(shared) = snapshot else {
                                if let Ok(v) =
                                    zenpie_x::json::from_slice::<zenpie_x::json::Value>(&req)
                                    && v.get("cmd").and_then(zenpie_x::json::Value::as_str)
                                        == Some("stop")
                                {
                                    cancelled.store(true, Ordering::SeqCst);
                                    return br#"{"ok":"stopping"}"#.to_vec();
                                }
                                return ipc_err_payload(IPC_ERR_STARTING);
                            };
                            if *shared.shutdown.borrow() {
                                return ipc_err_payload(IPC_ERR_STOPPING);
                            }
                            ipc::handle(shared, req).await
                        }
                    },
                    async move {
                        let _ = ipc_stop_rx.await;
                    },
                )
                .await;
        });
        cleanup.ipc_phase = Some(ipc_phase);
        cleanup.ipc_stop = Some(ipc_stop_tx);
        cleanup.ipc_task = Some(ipc_task);
    }

    let t_ipc = t_boot.elapsed().as_secs_f64() * 1000.0;
    let guard = Arc::new(CrashGuard::open(&opts.dirs.state).map_err(cfg_err)?);
    let startup = guard.startup(SystemTime::now()).map_err(cfg_err)?;
    cleanup.guard = Some(Arc::clone(&guard));
    let safe_mode = startup.safe_mode.is_some();
    let t_guard = t_boot.elapsed().as_secs_f64() * 1000.0;

    let key = MasterKey::load(&opts.dirs.data.join("master.key"), opts.create_master_key)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let mut config = GatewayConfig::load(&opts.dirs.data.join("gateway.json"), &key)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let prev_instance = config.instance_id.clone();
    let instance_id = federation::load_or_create_instance_id(&opts.dirs.data, &mut config)?;
    let mut dirty = config.instance_id != prev_instance;
    if let Some(zone) = opts.zone {
        let normalized = zenpie_api::NetworkZone::parse_lossy(&zone)
            .as_str()
            .to_string();
        if config.zone != normalized {
            config.zone = normalized;
            dirty = true;
        }
    }
    if let Some(env) = opts.env.filter(|e| !e.trim().is_empty())
        && config.env.as_deref() != Some(env.as_str())
    {
        config.env = Some(env);
        dirty = true;
    }
    if let Some(admin) = &opts.bootstrap_admin_key {
        let h = hash_secret(admin);
        if !config.admin_keys.iter().any(|k| k.sha256 == h) {
            config.admin_keys.push(AdminKeyRecord {
                id: format!("bootstrap-{}", &h[..8]),
                label: "bootstrap".into(),
                sha256: h,
                created_at: zenpie_x::now_unix_secs(),
            });
            dirty = true;
        }
    }
    if dirty {
        config
            .save(&opts.dirs.data.join("gateway.json"))
            .map_err(|e| GatewayError::Config(e.to_string()))?;
    }

    let t_config = t_boot.elapsed().as_secs_f64() * 1000.0;

    let (shared, outbound_clients_ms) = Shared::new_timed(SharedInit {
        dirs: opts.dirs.clone(),
        instance_id,
        key,
        config,
        host_policy: opts.host_policy,
        http_policy: opts.http_policy,
        allow_stdio_mcp: opts.allow_stdio_mcp,
        local_host_enabled: opts.local_host_enabled,
        ota_relaunch_args: opts.ota_relaunch_args,
        guard,
        safe_mode,
    })?;
    let t_shared = t_boot.elapsed().as_secs_f64() * 1000.0;
    zenpie_x::logging::set_runtime_log_sink(Some(shared.logs.into_runtime_log_callback()));
    if let Some(q) = &startup.newly_quarantined {
        tracing::warn!(target: "gateway", plugin = %q.plugin_id, "上次初始化崩溃，已隔离");
        if !zenpie_x::logging::is_runtime_log_bridge_active() {
            shared.logs.record_gateway(
                "warn",
                "gateway",
                format!("上次初始化崩溃，已隔离 (plugin={})", q.plugin_id),
            );
        }
    }
    if safe_mode {
        tracing::warn!(target: "gateway", "处于安全模式：跳过全部插件，修复后执行 `zenpie safe-mode clear`");
        if !zenpie_x::logging::is_runtime_log_bridge_active() {
            shared.logs.record_gateway(
                "warn",
                "gateway",
                "处于安全模式：跳过全部插件，修复后执行 `zenpie safe-mode clear`",
            );
        }
    }
    if let Some(local_host) = shared.local_host.clone() {
        let _ = local_host.refresh().await;
        agents::labels::refresh_from_local_host_async(&local_host).await;
    }
    shared.refresh_plugins().await?;
    collect_allocator_memory();
    let t_plugins = t_boot.elapsed().as_secs_f64() * 1000.0;
    if boot_cancelled.load(Ordering::SeqCst) {
        return Err(GatewayError::Invalid("启动过程中收到停机请求".into()));
    }

    let retry_bind = opts.ipc;
    let bind = |addr: SocketAddr| async move {
        let started = tokio::time::Instant::now();
        loop {
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => return Ok(listener),
                Err(e)
                    if retry_bind
                        && addr.port() != 0
                        && e.kind() == std::io::ErrorKind::AddrInUse
                        && started.elapsed() < BIND_RETRY_BUDGET =>
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => {
                    return Err(GatewayError::Bind {
                        addr: addr.to_string(),
                        reason: e.to_string(),
                    });
                }
            }
        }
    };
    let inference = bind(opts.inference_addr).await?;
    let admin = bind(opts.admin_addr).await?;
    let inference_addr = inference.local_addr().map_err(cfg_err)?;
    let admin_addr = admin.local_addr().map_err(cfg_err)?;
    *lock(&shared.inference_addr) = inference_addr.to_string();
    *lock(&shared.admin_addr) = admin_addr.to_string();

    let bind_ipv6_loopback = |v4: SocketAddr| async move {
        if v4.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
            let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, v4.port()));
            tokio::net::TcpListener::bind(v6).await.ok()
        } else {
            None
        }
    };
    let inference_v6 = bind_ipv6_loopback(inference_addr).await;
    let admin_v6 = bind_ipv6_loopback(admin_addr).await;

    let mut tasks = Vec::new();
    for (listener, v6_listener, router) in [
        (
            inference,
            inference_v6,
            inference::router(Arc::clone(&shared)),
        ),
        (admin, admin_v6, admin::router(Arc::clone(&shared))),
    ] {
        if let Some(v6) = v6_listener {
            let s = Arc::clone(&shared);
            let r = router.clone();
            tasks.push(tokio::spawn(async move {
                let _ = axum::serve(v6, r.into_make_service_with_connect_info::<SocketAddr>())
                    .with_graceful_shutdown(shutdown_signal(s))
                    .await;
            }));
        }
        let s = Arc::clone(&shared);
        tasks.push(tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal(s))
            .await;
        }));
    }
    let idle_allocator_purge_after = Duration::from_secs(10);
    let reclaim_poll = Duration::from_secs(10);
    let s = Arc::clone(&shared);
    tasks.push(tokio::spawn(async move {
        let stop = shutdown_signal(Arc::clone(&s));
        tokio::pin!(stop);
        let mut idle_purged = false;
        loop {
            if !s.is_idle_for(idle_allocator_purge_after) {
                idle_purged = false;
            } else if !idle_purged {
                s.loader.reclaim_idle();
                s.provider_models.purge_idle_caches();
                s.purge_idle_mcp_catalog_cache();
                collect_allocator_memory();
                idle_purged = true;
                continue;
            }
            let Some(delay) = s.loader.next_reclaim_delay() else {
                tokio::select! {
                    () = &mut stop => break,
                    () = s.loader.wait_for_reclaim_activity() => continue,
                    () = tokio::time::sleep(reclaim_poll) => continue,
                }
            };
            if delay.is_zero() && s.loader.reclaim_idle() > 0 {
                collect_allocator_memory();
                continue;
            }
            let wait = delay.max(Duration::from_millis(100)).min(reclaim_poll);
            tokio::select! {
                () = &mut stop => break,
                () = tokio::time::sleep(wait) => {
                    if s.loader.reclaim_idle() > 0 {
                        collect_allocator_memory();
                    }
                }
                () = s.loader.wait_for_reclaim_activity() => {}
            }
        }
    }));
    tasks.push(tokio::spawn(federation::peer_probe_loop(Arc::clone(
        &shared,
    ))));
    tasks.push(tokio::spawn(
        Arc::clone(&shared.logs).run_flusher(shared.shutdown.subscribe()),
    ));
    tasks.push(tokio::spawn(
        Arc::clone(&shared).run_keypool_health_flusher(shared.shutdown.subscribe()),
    ));
    tasks.push(tokio::spawn(sync::background_fetch_loop(Arc::clone(
        &shared,
    ))));
    tasks.push(tokio::spawn(provider_models::auto_refresh_loop(
        Arc::clone(&shared),
        Arc::clone(&shared.provider_models),
    )));
    tasks.push(tokio::spawn(assistants::supervise(Arc::clone(&shared))));
    tasks.push(tokio::spawn(admin::background_quota_refresh_loop(
        Arc::clone(&shared),
    )));
    tasks.push(tokio::spawn(admin::background_oauth_keepalive_loop(
        Arc::clone(&shared),
    )));
    tasks.push(tokio::spawn(ota::background_ota_loop(
        Arc::clone(&shared),
        shared.shutdown.subscribe(),
    )));
    tasks.push(tokio::spawn(
        discovery::safe_update::background_plugin_sync_loop(
            Arc::clone(&shared),
            shared.shutdown.subscribe(),
        ),
    ));
    tasks.push(tokio::spawn(skills_hub::background_skills_sync_loop(
        Arc::clone(&shared),
        shared.shutdown.subscribe(),
    )));
    tasks.push(tokio::spawn(agents::autosync::background_autosync_loop(
        Arc::clone(&shared),
        shared.shutdown.subscribe(),
    )));
    if !zenpie_x::logging::is_runtime_log_bridge_active() {
        shared.logs.record_gateway(
            "info",
            "gateway",
            format!("zenpie 网关已启动（inference={inference_addr}, admin={admin_addr}）"),
        );
    }

    if boot_cancelled.load(Ordering::SeqCst) {
        shared.request_shutdown();
        for t in tasks {
            t.abort();
        }
        return Err(GatewayError::Invalid("启动过程中收到停机请求".into()));
    }

    if let Some(phase) = &cleanup.ipc_phase {
        *phase.lock().unwrap_or_else(PoisonError::into_inner) =
            IpcPhase::Ready(Arc::clone(&shared));
    }
    cleanup.guard = None;
    let ipc_phase = cleanup.ipc_phase.take();
    let ipc_stop = cleanup.ipc_stop.take();
    let ipc_task = cleanup.ipc_task.take();

    tracing::info!(target: "gateway", %inference_addr, %admin_addr, "zenpie 网关已启动");
    if trace_boot {
        let total = t_boot.elapsed().as_secs_f64() * 1000.0;
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        let shared_total = t_shared - t_config;
        eprintln!(
            "{}",
            zenpie_x::json::json!({
                "event": "boot_phases",
                "dirs_ms": r3(t_dirs),
                "ipc_ms": r3(t_ipc - t_dirs),
                "crash_guard_ms": r3(t_guard - t_ipc),
                "config_ms": r3(t_config - t_guard),
                "outbound_clients_ms": r3(outbound_clients_ms),
                "shared_other_ms": r3((shared_total - outbound_clients_ms).max(0.0)),
                "refresh_plugins_ms": r3(t_plugins - t_shared),
                "tcp_bind_serve_ms": r3(total - t_plugins),
                "total_ms": r3(total),
            })
        );
    }

    Ok(RunningGateway {
        shared,
        inference_addr,
        admin_addr,
        tasks,
        ipc_phase,
        ipc_stop,
        ipc_task,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Json<T>(pub(crate) T);

fn has_json_content_type(headers: &axum::http::HeaderMap) -> bool {
    let Some(content_type) = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    mime == "application/json" || (mime.starts_with("application/") && mime.ends_with("+json"))
}

#[inline(never)]
fn json_bytes_into_response(
    encoded: Result<Vec<u8>, zenpie_x::json::JsonError>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::http::header::{CONTENT_TYPE, HeaderValue};
    use axum::response::IntoResponse;

    match encoded {
        Ok(bytes) => (
            [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            bytes,
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(
                CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            )],
            err.to_string(),
        )
            .into_response(),
    }
}

fn json_err_is_data(err: &zenpie_x::json::JsonError) -> bool {
    err.is_data()
}

#[inline(never)]
async fn extract_json_bytes(
    req: axum::extract::Request,
) -> Result<axum::body::Bytes, axum::response::Response> {
    use axum::body::Bytes;
    use axum::extract::FromRequest;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    if !has_json_content_type(req.headers()) {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected request with `Content-Type: application/json`",
        )
            .into_response());
    }
    Bytes::from_request(req, &())
        .await
        .map_err(IntoResponse::into_response)
}

#[inline(never)]
fn json_decode_rejection(err: zenpie_x::json::JsonError) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let status = if json_err_is_data(&err) {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, err.to_string()).into_response()
}

type JsonBytesFuture = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<axum::body::Bytes, axum::response::Response>>
            + Send,
    >,
>;

pub(crate) struct JsonExtractFuture<T>(JsonBytesFuture, std::marker::PhantomData<fn() -> T>);

impl<T: serde::de::DeserializeOwned> std::future::Future for JsonExtractFuture<T> {
    type Output = Result<Json<T>, axum::response::Response>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        self.0.as_mut().poll(cx).map(|res| {
            let bytes = res?;
            zenpie_x::json::from_slice(&bytes)
                .map(Json)
                .map_err(json_decode_rejection)
        })
    }
}

pub(crate) struct OptionalJsonExtractFuture<T>(
    Option<JsonBytesFuture>,
    std::marker::PhantomData<fn() -> T>,
);

impl<T: serde::de::DeserializeOwned> std::future::Future for OptionalJsonExtractFuture<T> {
    type Output = Result<Option<Json<T>>, axum::response::Response>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let Some(fut) = self.0.as_mut() else {
            return std::task::Poll::Ready(Ok(None));
        };
        fut.as_mut().poll(cx).map(|res| {
            let bytes = res?;
            zenpie_x::json::from_slice(&bytes)
                .map(|v| Some(Json(v)))
                .map_err(json_decode_rejection)
        })
    }
}

impl<T, S> axum::extract::FromRequest<S> for Json<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    fn from_request(
        req: axum::extract::Request,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        JsonExtractFuture(Box::pin(extract_json_bytes(req)), std::marker::PhantomData)
    }
}

impl<T, S> axum::extract::OptionalFromRequest<S> for Json<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    fn from_request(
        req: axum::extract::Request,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Option<Self>, Self::Rejection>> + Send {
        let fut = req
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .is_some()
            .then(|| Box::pin(extract_json_bytes(req)) as JsonBytesFuture);
        OptionalJsonExtractFuture(fut, std::marker::PhantomData)
    }
}

pub(crate) struct Query<T>(pub(crate) T);

pub(crate) fn decode_query<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    let pairs = parse_query_pairs(raw);
    T::deserialize(QueryDeserializer::new(pairs)).map_err(|e| e.0)
}

#[inline(never)]
fn parse_query_pairs(raw: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if raw.is_empty() {
        return pairs;
    }
    for (k, v) in form_urlencoded::parse(raw.as_bytes()) {
        let key = k.into_owned();
        let val = v.into_owned();
        if let Some(slot) = pairs.iter_mut().find(|(ek, _)| *ek == key) {
            slot.1 = val;
        } else {
            pairs.push((key, val));
        }
    }
    pairs
}

#[inline(never)]
fn query_rejection(err: QueryError) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    (StatusCode::BAD_REQUEST, err.0).into_response()
}

#[derive(Debug)]
struct QueryError(String);

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QueryError {}

impl serde::de::Error for QueryError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct QueryDeserializer {
    pairs: std::vec::IntoIter<(String, String)>,
    value: Option<String>,
}

impl QueryDeserializer {
    fn new(pairs: Vec<(String, String)>) -> Self {
        Self {
            pairs: pairs.into_iter(),
            value: None,
        }
    }
}

impl<'de> serde::Deserializer<'de> for QueryDeserializer {
    type Error = QueryError;

    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_map(self)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }
}

impl<'de> serde::de::MapAccess<'de> for QueryDeserializer {
    type Error = QueryError;

    fn next_key_seed<K: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        let Some((k, v)) = self.pairs.next() else {
            return Ok(None);
        };
        self.value = Some(v);
        seed.deserialize(serde::de::value::StringDeserializer::new(k))
            .map(Some)
    }

    fn next_value_seed<V: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let val = self.value.take().unwrap_or_default();
        seed.deserialize(QueryValueDeserializer(val))
    }
}

struct QueryValueDeserializer(String);

impl QueryValueDeserializer {
    fn parse_num<T: std::str::FromStr>(&self) -> Result<T, QueryError>
    where
        T::Err: std::fmt::Display,
    {
        self.0
            .parse::<T>()
            .map_err(|e| QueryError(format!("invalid query value `{}`: {e}", self.0)))
    }
}

impl<'de> serde::Deserializer<'de> for QueryValueDeserializer {
    type Error = QueryError;

    fn deserialize_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_string(self.0)
    }

    fn deserialize_bool<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0.as_str() {
            "true" | "1" => visitor.visit_bool(true),
            "false" | "0" => visitor.visit_bool(false),
            _ => Err(QueryError(format!(
                "invalid boolean query value `{}`",
                self.0
            ))),
        }
    }

    fn deserialize_i8<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_i8(self.parse_num()?)
    }

    fn deserialize_i16<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_i16(self.parse_num()?)
    }

    fn deserialize_i32<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_i32(self.parse_num()?)
    }

    fn deserialize_i64<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_i64(self.parse_num()?)
    }

    fn deserialize_u8<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_u8(self.parse_num()?)
    }

    fn deserialize_u16<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_u16(self.parse_num()?)
    }

    fn deserialize_u32<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_u32(self.parse_num()?)
    }

    fn deserialize_u64<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_u64(self.parse_num()?)
    }

    fn deserialize_f32<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_f32(self.parse_num()?)
    }

    fn deserialize_f64<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_f64(self.parse_num()?)
    }

    fn deserialize_option<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        if self.0.is_empty() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: serde::de::Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: serde::de::Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_enum(serde::de::IntoDeserializer::into_deserializer(self.0))
    }

    fn deserialize_ignored_any<V: serde::de::Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        i128 u128 char str string bytes byte_buf unit unit_struct seq tuple
        tuple_struct map struct identifier
    }
}

impl<T, S> axum::extract::FromRequestParts<S> for Query<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = axum::response::Response;

    fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        let pairs = parse_query_pairs(parts.uri.query().unwrap_or(""));
        std::future::ready(
            T::deserialize(QueryDeserializer::new(pairs))
                .map(Self)
                .map_err(query_rejection),
        )
    }
}

impl<T: serde::Serialize> axum::response::IntoResponse for Json<T> {
    fn into_response(self) -> axum::response::Response {
        json_bytes_into_response(zenpie_x::json::to_vec(&self.0))
    }
}
