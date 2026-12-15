//! `zenpie serve`：双端口双平面网关（01-architecture.md）。
//!
//! ```text
//!  推理面 127.0.0.1:3625  /v1/models /v1beta/models /v1/chat/completions /v1/responses /v1/messages /v1beta/models/{m}:(stream)GenerateContent /mcp /healthz  API Key（可绑定 Agent）
//!  管理面 127.0.0.1:3626  /api/v1/*  /api/v1/events(SSE)  /healthz                                                                              X-Zenpie-Admin-Key
//!  本机 IPC  <runtime>/zenpie.sock | \\.\pipe\zenpie-*                                                                                           同一用户（0600 / 本机管道）
//! ```
//!
//! 启动顺序：目录 → Stage 7 崩溃对账（安全模式）→ 主密钥（fail-closed）→ 配置（解密全部凭据，fail-closed）
//! → 管理 Key 引导 → 插件 Stage 0–7 → 绑定双端口与 IPC。

pub(crate) mod admin;
pub mod discovery;
pub mod federation;
pub(crate) mod inference;
pub(crate) mod ipc;
pub(crate) mod logs;
mod mcp_registry;
mod mcp_servers;
pub(crate) mod media;
pub(crate) mod pipeline;
pub(crate) mod protocol;
pub(crate) mod provider_models;
pub(crate) mod remote_agent;
pub(crate) mod routing;
pub(crate) mod state;
pub(crate) mod sync;
pub(crate) mod tools_reflect;
pub(crate) mod trace;

#[cfg(test)]
mod tests_api;
#[cfg(test)]
mod tests_cancel;
#[cfg(test)]
mod tests_lifecycle;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use thiserror::Error;
use zenpie_core::config::{AdminKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_host::HostPolicy;
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::{Endpoint, IpcServer};

pub use state::{Shared, register_allocator_collect_hook};
pub(crate) use state::{SharedInit, collect_allocator_memory, lock};

/// 网关错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GatewayError {
    /// 配置、密钥或文件错误（启动期出现即拒绝启动）。
    #[error("配置错误：{0}")]
    Config(String),
    /// 资源不存在。
    #[error("{0} 不存在")]
    NotFound(String),
    /// 请求不合法。
    #[error("{0}")]
    Invalid(String),
    /// 已有实例在运行。
    #[error("已有 zenpie 网关实例在运行（{0}）")]
    AlreadyRunning(String),
    /// 网络绑定失败。
    #[error("绑定 {addr} 失败：{reason}")]
    Bind {
        /// 地址。
        addr: String,
        /// 原因。
        reason: String,
    },
}

/// 启动选项。
#[derive(Debug, Clone)]
pub struct GatewayOptions {
    /// 实例目录。
    pub dirs: Dirs,
    /// 推理面监听地址。
    pub inference_addr: SocketAddr,
    /// 管理面监听地址。
    pub admin_addr: SocketAddr,
    /// 宿主策略（远端无头默认禁止 `rust-dylib`）。
    pub host_policy: HostPolicy,
    /// 插件出站策略（测试放宽到本机回环明文）。
    pub http_policy: HttpPolicy,
    /// 主密钥文件不存在时是否生成（本机首次启动为真；远端无头建议用 `ZENPIE_MASTER_KEY`）。
    pub create_master_key: bool,
    /// 引导管理 Key：设置时确保其哈希存在（`ZENPIE_ADMIN_KEY`，供 Docker / daemonctl 首次启动）。
    pub bootstrap_admin_key: Option<String>,
    /// 本节点声明的安全域（`local` / `intranet` / `external`；未指定时沿用配置）。
    pub zone: Option<String>,
    /// 本节点可选环境标签（如 `公司` / `家里` / `远端云`）。
    pub env: Option<String>,
    /// 是否监听本机 IPC。
    pub ipc: bool,
    /// 是否允许 stdio MCP（远程无头启动时默认关闭）。
    pub allow_stdio_mcp: bool,
}

impl GatewayOptions {
    /// 本机默认：`127.0.0.1:3625` / `127.0.0.1:3626`。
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
        }
    }
}

/// 优雅停机等待 HTTP 与后台任务排空的上限；超时后中止滞留任务以尽快释放监听端口。
const SHUTDOWN_TASK_DRAIN_BUDGET: Duration = Duration::from_secs(3);

/// 停机最后阶段关闭 IPC 监听任务的等待上限。
const IPC_SHUTDOWN_BUDGET: Duration = Duration::from_secs(1);

/// 持有单实例锁后遇到瞬态端口占用（如旧进程刚释放）时的短暂重试预算。
const BIND_RETRY_BUDGET: Duration = Duration::from_secs(2);

/// IPC 在网关尚未完成启动时返回的状态错误（供 daemonctl 识别并等待就绪，而非重复拉起）。
pub const IPC_ERR_STARTING: &str = "zenpie 网关正在启动中";

/// IPC 在网关正在排空停机时返回的状态错误（供 daemonctl 识别并等待退出，避免误接管濒死进程）。
pub const IPC_ERR_STOPPING: &str = "zenpie 网关正在排空停止";

#[derive(Debug)]
enum IpcPhase {
    Starting,
    Ready(Arc<Shared>),
    Stopping,
}

/// 运行中的网关。
#[derive(Debug)]
pub struct RunningGateway {
    /// 共享状态。
    pub shared: Arc<Shared>,
    /// 推理面实际地址。
    pub inference_addr: SocketAddr,
    /// 管理面实际地址。
    pub admin_addr: SocketAddr,
    /// IPC 端点。
    pub endpoint: Option<Endpoint>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    ipc_phase: Option<Arc<Mutex<IpcPhase>>>,
    ipc_stop: Option<tokio::sync::oneshot::Sender<()>>,
    ipc_task: Option<tokio::task::JoinHandle<()>>,
}

impl RunningGateway {
    /// 触发优雅停机。
    pub fn shutdown(&self) {
        if let Some(phase) = &self.ipc_phase {
            *phase.lock().unwrap_or_else(PoisonError::into_inner) = IpcPhase::Stopping;
        }
        self.shared.request_shutdown();
    }

    /// 等待停机信号，排空全部 HTTP / 后台服务与观察者队列、刷盘并清除运行标记，最后释放本机 IPC 单实例端点。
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
    serde_json::to_vec(&serde_json::json!({ "err": msg })).unwrap_or_default()
}

pub(crate) async fn shutdown_signal(shared: Arc<Shared>) {
    let mut rx = shared.shutdown.subscribe();
    let _ = rx.wait_for(|stop| *stop).await;
}

/// 启动网关。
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
    let cfg_err = |e: std::io::Error| GatewayError::Config(e.to_string());
    opts.dirs.ensure().map_err(cfg_err)?;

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
        // 绑定单实例端点后立即启动 IPC 受理循环（初始为 Starting 状态），
        // 避免 Windows 命名管道在加载 Wasm 插件期间无人调用 ConnectNamedPipe 导致探测方挂起或 ERROR_PIPE_BUSY。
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
                                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&req)
                                    && v.get("cmd").and_then(serde_json::Value::as_str)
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

    let guard = Arc::new(CrashGuard::open(&opts.dirs.state).map_err(cfg_err)?);
    let startup = guard.startup(SystemTime::now()).map_err(cfg_err)?;
    cleanup.guard = Some(Arc::clone(&guard));
    let safe_mode = startup.safe_mode.is_some();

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

    let shared = Shared::new(SharedInit {
        dirs: opts.dirs.clone(),
        instance_id,
        key,
        config,
        host_policy: opts.host_policy,
        http_policy: opts.http_policy,
        allow_stdio_mcp: opts.allow_stdio_mcp,
        guard,
        safe_mode,
    })?;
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
    shared.refresh_plugins().await?;
    collect_allocator_memory();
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

    // 当监听 IPv4 回环（127.0.0.1）时，尽力同端口附加 IPv6 回环（[::1]）监听，
    // 兼容 Windows / macOS 上将 `localhost` 优先解析为 `::1` 的浏览器与 HTTP 客户端；
    // 纯 IPv4 环境或 [::1] 端口不可用时静默跳过，绝不阻断启动。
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
                let _ = axum::serve(v6, r)
                    .with_graceful_shutdown(shutdown_signal(s))
                    .await;
            }));
        }
        let s = Arc::clone(&shared);
        tasks.push(tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown_signal(s))
                .await;
        }));
    }
    // Stage 5 事件驱动闲置回收：完全空闲时挂起等待新插件活动（零定时轮询），
    // 有活跃实例或懒加载模块常驻时精确休眠至最早回收点并在回收后归还 mimalloc 空闲页。
    let s = Arc::clone(&shared);
    tasks.push(tokio::spawn(async move {
        let stop = shutdown_signal(Arc::clone(&s));
        tokio::pin!(stop);
        loop {
            let Some(delay) = s.loader.next_reclaim_delay() else {
                tokio::select! {
                    () = &mut stop => break,
                    () = s.loader.wait_for_reclaim_activity() => continue,
                }
            };
            if delay.is_zero() && s.loader.reclaim_idle() > 0 {
                collect_allocator_memory();
                continue;
            }
            let wait = delay.max(Duration::from_millis(100));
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
    // 联邦对等节点后台轻量探活循环（无 Peer 时零网络请求）
    tasks.push(tokio::spawn(federation::peer_probe_loop(Arc::clone(
        &shared,
    ))));
    // 结构化 JSONL 日志异步刷盘与滚动清理（09-persistence-and-caching.md）
    tasks.push(tokio::spawn(
        Arc::clone(&shared.logs).run_flusher(shared.shutdown.subscribe()),
    ));
    // KeyPool 健康状态 1s 防抖异步落盘（09-persistence-and-caching.md）
    tasks.push(tokio::spawn(
        Arc::clone(&shared).run_keypool_health_flusher(shared.shutdown.subscribe()),
    ));
    // 跨设备同步后台只读 fetch 提醒（默认关闭时零 Git 调用、零网络请求，11-cross-device-sync.md 的「规则」一节）
    tasks.push(tokio::spawn(sync::background_fetch_loop(Arc::clone(
        &shared,
    ))));
    // 供应商模型目录定时自动刷新循环（仅轮询已绑 Key 且过 30m TTL 的活跃 provider）
    tasks.push(tokio::spawn(provider_models::auto_refresh_loop(
        Arc::clone(&shared),
        Arc::clone(&shared.provider_models),
    )));
    // 供应商配额 60 秒后台保鲜循环（仅在已有客户端查询过配额且存在已绑 Key 活跃 provider 时刷新）
    tasks.push(tokio::spawn(admin::background_quota_refresh_loop(
        Arc::clone(&shared),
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
    Ok(RunningGateway {
        shared,
        inference_addr,
        admin_addr,
        endpoint: opts.ipc.then_some(endpoint),
        tasks,
        ipc_phase,
        ipc_stop,
        ipc_task,
    })
}
