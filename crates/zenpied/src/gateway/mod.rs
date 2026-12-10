//! `zenpied serve`：双端口双平面网关（01-architecture.md §2.1、§6）。
//!
//! ```text
//!  推理面 127.0.0.1:3625  /v1/models /v1beta/models /v1/chat/completions /v1/responses /v1/messages /v1beta/models/{m}:(stream)GenerateContent /mcp /healthz  API Key（可绑定 Agent）
//!  管理面 127.0.0.1:3626  /api/v1/*  /api/v1/events(SSE)  /healthz                                                                              X-Zenpie-Admin-Key
//!  本机 IPC  <runtime>/zenpied.sock | \\.\pipe\zenpied-*                                                                                         同一用户（0600 / 本机管道）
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
pub(crate) mod mcp_hub;
mod mcp_registry;
mod mcp_servers;
pub(crate) mod pipeline;
pub(crate) mod protocol;
pub(crate) mod protocol_codec;
pub(crate) mod provider_models;
pub(crate) mod routing;
mod state;
pub(crate) mod sync;
pub(crate) mod trace;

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

pub use state::Shared;
pub(crate) use state::lock;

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
    #[error("已有 zenpied 实例在运行（{0}）")]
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
pub const IPC_ERR_STARTING: &str = "zenpied 正在启动中";

/// IPC 在网关正在排空停机时返回的状态错误（供 daemonctl 识别并等待退出，避免误接管濒死进程）。
pub const IPC_ERR_STOPPING: &str = "zenpied 正在排空停止";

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
        tracing::info!("zenpied 收到停机信号，开始排空退出");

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
        tracing::info!("zenpied 已优雅退出");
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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
    if let Some(q) = &startup.newly_quarantined {
        tracing::warn!(plugin = %q.plugin_id, "上次初始化崩溃，已隔离");
    }
    let safe_mode = startup.safe_mode.is_some();
    if safe_mode {
        tracing::warn!("处于安全模式：跳过全部插件，修复后执行 `zenpied safe-mode clear`");
    }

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
                created_at: now_secs(),
            });
            dirty = true;
        }
    }
    if dirty {
        config
            .save(&opts.dirs.data.join("gateway.json"))
            .map_err(|e| GatewayError::Config(e.to_string()))?;
    }

    let shared = Shared::new(
        opts.dirs.clone(),
        instance_id,
        key,
        config,
        opts.host_policy,
        opts.http_policy,
        guard,
        safe_mode,
    )?;
    shared.refresh_plugins().await?;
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
    // Stage 5 闲置回收
    let s = Arc::clone(&shared);
    tasks.push(tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        let stop = shutdown_signal(Arc::clone(&s));
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => break,
                _ = tick.tick() => { s.loader.reclaim_idle(); }
            }
        }
    }));
    // 联邦对等节点后台轻量探活循环（无 Peer 时零网络请求）
    tasks.push(tokio::spawn(federation::peer_probe_loop(Arc::clone(
        &shared,
    ))));
    // 结构化 JSONL 日志异步刷盘与滚动清理（11 规范 §3.3）
    tasks.push(tokio::spawn(
        Arc::clone(&shared.logs).run_flusher(shared.shutdown.subscribe()),
    ));
    // KeyPool 健康状态 1s 防抖异步落盘（11 规范 §3.2）
    tasks.push(tokio::spawn(
        Arc::clone(&shared).run_keypool_health_flusher(shared.shutdown.subscribe()),
    ));
    // 跨设备同步后台只读 fetch 提醒（默认关闭时零 Git 调用、零网络请求，13 规范 §1.2）
    tasks.push(tokio::spawn(sync::background_fetch_loop(Arc::clone(
        &shared,
    ))));
    // 供应商模型目录定时自动刷新循环（仅轮询已绑 Key 且过 30m TTL 的活跃 provider）
    tasks.push(tokio::spawn(provider_models::auto_refresh_loop(
        Arc::clone(&shared),
        Arc::clone(&shared.provider_models),
    )));
    shared.logs.record_gateway(
        "info",
        "gateway",
        format!("zenpied 已启动（inference={inference_addr}, admin={admin_addr}）"),
    );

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

    tracing::info!(%inference_addr, %admin_addr, "zenpied 已启动");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn root_endpoints_return_200_json_and_dual_stack_loopback_works() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;

        let gw = start(opts).await.expect("start gateway");
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        let inf_resp = client
            .get(format!("http://{}/", gw.inference_addr))
            .send()
            .await
            .expect("GET inference /");
        assert_eq!(inf_resp.status(), 200);
        let inf_json: serde_json::Value =
            serde_json::from_slice(&inf_resp.bytes().await.expect("inf body")).expect("inf json");
        assert_eq!(inf_json["service"], "zenpied");
        assert_eq!(inf_json["surface"], "inference");
        assert_eq!(inf_json["ok"], true);

        let adm_resp = client
            .get(format!("http://{}/", gw.admin_addr))
            .send()
            .await
            .expect("GET admin /");
        assert_eq!(adm_resp.status(), 200);
        let adm_json: serde_json::Value =
            serde_json::from_slice(&adm_resp.bytes().await.expect("adm body")).expect("adm json");
        assert_eq!(adm_json["service"], "zenpied");
        assert_eq!(adm_json["surface"], "admin");
        assert_eq!(adm_json["ok"], true);
        assert_eq!(adm_json["auth_header"], zenpie_api::ADMIN_HEADER);

        // 若本机支持 IPv6 回环，确认 [::1] 同端口也可直接访问
        let v6_probe =
            tokio::net::TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0)))
                .await
                .is_ok();
        if v6_probe {
            let v6_resp = client
                .get(format!("http://[::1]:{}/healthz", gw.inference_addr.port()))
                .send()
                .await
                .expect("GET [::1] /healthz");
            assert_eq!(v6_resp.status(), 200);
        }

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn builtin_hubs_work_out_of_the_box_with_zero_plugins() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};
        use zenpie_api::{
            ADMIN_HEADER, AddMcpServerRequest, McpConfigDto, McpServerTestResult, NewKeyRequest,
            NewKeyResponse, ProtocolStatus, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
            SkillsConfigDto, Status, UpdateMcpConfigRequest, paths,
        };

        // Start a tiny mock Streamable HTTP MCP server on loopback.
        let mcp_app = Router::new().route(
            "/mcp",
            post(|Json(req): Json<Value>| async move {
                let id = req.get("id").cloned().unwrap_or(json!(1));
                let method = req.get("method").and_then(Value::as_str).unwrap_or_default();
                let body = match method {
                    "initialize" => json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-03-26", "capabilities": {}}}),
                    "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                        {"name": "echo", "description": "Echo back", "inputSchema": {"type": "object"}}
                    ]}}),
                    "tools/call" => json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "pong"}], "isError": false}}),
                    _ => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                };
                Json(body)
            }),
        );
        let mcp_listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("bind mock mcp");
        let mcp_addr = mcp_listener.local_addr().expect("mcp local addr");
        let mcp_task = tokio::spawn(async move {
            let _ = axum::serve(mcp_listener, mcp_app).await;
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some("zpa_test_builtin_admin".into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gateway");
        let admin_base = format!("http://{}", gw.admin_addr);
        let inf_base = format!("http://{}", gw.inference_addr);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
            let bytes = resp.bytes().await.expect("resp bytes");
            serde_json::from_slice(&bytes).expect("resp json")
        }

        fn with_json<T: serde::Serialize>(
            req: reqwest::RequestBuilder,
            body: &T,
        ) -> reqwest::RequestBuilder {
            req.header("content-type", "application/json")
                .body(serde_json::to_vec(body).expect("ser json"))
        }

        // 1. Fresh install defaults MCP and Skills to opt-in (disabled) until explicitly enabled.
        let status: Status = read_json(
            client
                .get(format!("{admin_base}{}", paths::STATUS))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin")
                .send()
                .await
                .expect("status"),
        )
        .await;
        assert!(!status.mcp_enabled);
        assert!(!status.skills_enabled);

        // Opting in via PUT /api/v1/mcp/config and /api/v1/skills/config flips Status immediately.
        let enable_mcp = with_json(
            client
                .put(format!("{admin_base}{}", paths::MCP_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &UpdateMcpConfigRequest {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("enable mcp");
        assert_eq!(enable_mcp.status(), 200);
        let enable_skills = with_json(
            client
                .put(format!("{admin_base}{}", paths::SKILLS_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &SkillsConfigDto { enabled: true },
        )
        .send()
        .await
        .expect("enable skills");
        assert_eq!(enable_skills.status(), 200);

        let status_enabled: Status = read_json(
            client
                .get(format!("{admin_base}{}", paths::STATUS))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin")
                .send()
                .await
                .expect("status enabled"),
        )
        .await;
        assert!(status_enabled.mcp_enabled);
        assert!(status_enabled.skills_enabled);

        // 2. Built-in 4-protocol codec is active automatically with all 12 directed pairs.
        let proto: ProtocolStatus = read_json(
            client
                .get(format!("{admin_base}{}", paths::PROTOCOL))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin")
                .send()
                .await
                .expect("protocol"),
        )
        .await;
        assert_eq!(proto.active_plugin.as_deref(), Some("builtin"));
        assert_eq!(proto.capabilities.as_ref().expect("caps").pairs.len(), 12);

        // 3. Built-in Router config roundtrips and serves /v1/models + /v1beta/models with zero router-core.wasm.
        let router_cfg = RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "claude-sonnet".into(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-std".into()),
                    provider: Some("anthropic".into()),
                    model: "claude-sonnet-4".into(),
                    protocol: Some("anthropic".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            aliases: Default::default(),
            default_route: Some("claude-sonnet".into()),
        };
        let put_r = with_json(
            client
                .put(format!("{admin_base}{}", paths::ROUTER))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &router_cfg,
        )
        .send()
        .await
        .expect("put router");
        assert_eq!(put_r.status(), 200);

        let api_key: NewKeyResponse = read_json(
            with_json(
                client
                    .post(format!("{admin_base}{}", paths::API_KEYS))
                    .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
                &NewKeyRequest {
                    label: "builtin-test".into(),
                    ..Default::default()
                },
            )
            .send()
            .await
            .expect("add api key"),
        )
        .await;

        let models_json: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", api_key.secret))
                .send()
                .await
                .expect("v1 models"),
        )
        .await;
        let claude = models_json["data"]
            .as_array()
            .expect("data")
            .iter()
            .find(|m| m["id"] == "claude-sonnet")
            .expect("claude-sonnet visible via built-in router");
        assert_eq!(claude["translated"], true);

        // 4. Built-in MCP Hub: add remote MCP server, test connectivity natively (no ui-decl backdoor), and call tool via /mcp.
        let added_resp = with_json(
            client
                .post(format!("{admin_base}{}", paths::MCP_SERVERS))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &AddMcpServerRequest {
                id: Some("mock-mcp".into()),
                label: "Mock MCP".into(),
                url: format!("http://{mcp_addr}/mcp"),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("add mcp server");
        assert_eq!(added_resp.status(), 200);

        let test_res: McpServerTestResult = read_json(
            with_json(
                client
                    .post(format!(
                        "{admin_base}{}",
                        paths::mcp_server_test("mock-mcp")
                    ))
                    .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
                &json!({}),
            )
            .send()
            .await
            .expect("test mcp server"),
        )
        .await;
        assert!(
            test_res.ok,
            "built-in MCP test failed: {:?}",
            test_res.message
        );
        assert_eq!(test_res.tool_count, Some(1));

        // Ensure /mcp finds & executes the dynamic tool via zenpie_find_tools + zenpie_call_tool.
        let find_res: Value = read_json(
            with_json(
                client
                    .post(format!("{inf_base}/mcp"))
                    .header("authorization", format!("Bearer {}", api_key.secret)),
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": "zenpie_find_tools", "arguments": {"query": "echo"}}
                }),
            )
            .send()
            .await
            .expect("mcp find"),
        )
        .await;
        assert!(
            find_res.to_string().contains("mock-mcp__echo"),
            "{find_res}"
        );

        let call_res: Value = read_json(
            with_json(
                client
                    .post(format!("{inf_base}/mcp"))
                    .header("authorization", format!("Bearer {}", api_key.secret)),
                &json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "zenpie_call_tool", "arguments": {"name": "mock-mcp__echo", "arguments": {}}}
                }),
            )
            .send()
            .await
            .expect("mcp call"),
        )
        .await;
        assert!(call_res.to_string().contains("pong"), "{call_res}");

        // 5. Disabling built-in MCP & Skills flips Status flags immediately so Desktop hides those pages.
        let disable_mcp = with_json(
            client
                .put(format!("{admin_base}{}", paths::MCP_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &UpdateMcpConfigRequest {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .send()
        .await
        .expect("disable mcp");
        assert_eq!(disable_mcp.status(), 200);
        let disable_skills = with_json(
            client
                .put(format!("{admin_base}{}", paths::SKILLS_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin"),
            &SkillsConfigDto { enabled: false },
        )
        .send()
        .await
        .expect("disable skills");
        assert_eq!(disable_skills.status(), 200);

        let status_after: Status = read_json(
            client
                .get(format!("{admin_base}{}", paths::STATUS))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin")
                .send()
                .await
                .expect("status after"),
        )
        .await;
        assert!(!status_after.mcp_enabled);
        assert!(!status_after.skills_enabled);

        let mcp_cfg: McpConfigDto = read_json(
            client
                .get(format!("{admin_base}{}", paths::MCP_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_builtin_admin")
                .send()
                .await
                .expect("get mcp config"),
        )
        .await;
        assert!(!mcp_cfg.enabled);
        assert_eq!(mcp_cfg.servers.len(), 1);

        gw.shutdown();
        gw.wait().await;
        mcp_task.abort();
    }

    #[tokio::test]
    async fn model_visibility_policy_network_hot_reload_and_log_files_apis() {
        use serde_json::{Value, json};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use zenpie_api::{
            ADMIN_HEADER, LogFileInfo, LogTailResponse, ModelPolicyDto, NetworkConfigDto,
            NetworkTestRequest, NetworkTestResultDto, NewKeyRequest, NewKeyResponse,
            ProviderModelItem, ProviderModelLimit, ProviderModelsResponse,
            UpdateProviderModelsSelectionRequest, paths,
        };

        async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
            let bytes = resp.bytes().await.expect("resp bytes");
            serde_json::from_slice(&bytes).expect("resp json")
        }

        fn with_json<T: serde::Serialize>(
            req: reqwest::RequestBuilder,
            body: &T,
        ) -> reqwest::RequestBuilder {
            req.header("content-type", "application/json")
                .body(serde_json::to_vec(body).expect("ser json"))
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let mut opts = GatewayOptions::local(dirs.clone());
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some("zpa_test_w2_admin".into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gw");

        // Seed anthropic first (with 1M-context + 128k-context models), then sync its selection,
        // then seed a second provider (copilot) with overlapping `claude-sonnet-4` and sync.
        let shared = Arc::clone(&gw.shared);
        shared.provider_models.record_result(
            provider_models::ProviderMeta {
                plugin_id: "provider-std",
                provider_id: "anthropic",
                label: "Anthropic",
                pool: "anthropic",
                protocols: &["anthropic".into(), "openai".into()],
            },
            Ok(vec![
                ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    protocols: vec!["anthropic".into(), "openai".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(1_048_576),
                        output: Some(64_000),
                    }),
                    capabilities: Some(json!({"reasoning": true})),
                    reasoning_efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "max".into(),
                    ],
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "claude-haiku-small".into(),
                    name: "Claude Haiku".into(),
                    protocols: vec!["anthropic".into(), "openai".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(128_000),
                        output: Some(8_192),
                    }),
                    ..ProviderModelItem::default()
                },
            ]),
            25,
            1_700_000_000,
        );

        let admin_base = format!("http://{}", gw.admin_addr);
        let inf_base = format!("http://{}", gw.inference_addr);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // 1. Update selection to enable anthropic models & sync routes (All mode).
        let sel_all: ProviderModelsResponse = read_json(
            with_json(
                client
                    .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &UpdateProviderModelsSelectionRequest {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    mode: "all".into(),
                    enabled: vec![],
                    disabled: vec![],
                },
            )
            .send()
            .await
            .expect("sel all"),
        )
        .await;
        let ant_entry = sel_all
            .providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .expect("anthropic entry");
        assert_eq!(ant_entry.selection_mode, "all");
        assert_eq!(ant_entry.enabled_count, 2);

        // Now add a second provider exposing identically named `claude-sonnet-4`.
        shared.provider_models.record_result(
            provider_models::ProviderMeta {
                plugin_id: "provider-copilot",
                provider_id: "copilot",
                label: "GitHub Copilot",
                pool: "copilot",
                protocols: &["openai".into()],
            },
            Ok(vec![ProviderModelItem {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                protocols: vec!["openai".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(200_000),
                    output: Some(16_000),
                }),
                reasoning_efforts: vec!["low".into(), "high".into()],
                ..ProviderModelItem::default()
            }]),
            20,
            1_700_000_000,
        );

        // Create API key bound to `claude` and a global API key.
        let claude_key: NewKeyResponse = read_json(
            with_json(
                client
                    .post(format!("{admin_base}{}", paths::API_KEYS))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &NewKeyRequest {
                    label: "claude".into(),
                    agent: Some("claude".into()),
                    ..Default::default()
                },
            )
            .send()
            .await
            .expect("claude key"),
        )
        .await;
        let global_key: NewKeyResponse = read_json(
            with_json(
                client
                    .post(format!("{admin_base}{}", paths::API_KEYS))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &NewKeyRequest {
                    label: "global".into(),
                    ..Default::default()
                },
            )
            .send()
            .await
            .expect("global key"),
        )
        .await;

        // 2. Configure global 512k cap and claude 200k cap + effort policy.
        let saved_policy: ModelPolicyDto = read_json(
            with_json(
                client
                    .put(format!("{admin_base}{}", paths::MODELS_POLICY))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &ModelPolicyDto {
                    global_max_context_tokens: Some(524_288),
                    per_agent_max_context_tokens: std::collections::BTreeMap::from([(
                        "claude".into(),
                        200_000,
                    )]),
                    per_agent_reasoning_effort: std::collections::BTreeMap::from([(
                        "claude".into(),
                        "high".into(),
                    )]),
                },
            )
            .send()
            .await
            .expect("put policy"),
        )
        .await;
        assert_eq!(saved_policy.global_max_context_tokens, Some(524_288));

        // 3. Query /v1/models as global key: verify provider attribution, colliding provider-qualified ID,
        //    and 512k cap on 1M model while 128k model is NOT inflated!
        let global_models: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", global_key.secret))
                .send()
                .await
                .expect("global /v1/models"),
        )
        .await;
        let data = global_models["data"].as_array().expect("data array");
        let sonnet = data
            .iter()
            .find(|m| m["id"] == "claude-sonnet-4")
            .expect("claude-sonnet-4");
        assert_eq!(sonnet["owned_by"], "Anthropic");
        assert_eq!(sonnet["providers"][0]["provider"], "anthropic");
        assert_eq!(sonnet["providers"][0]["label"], "Anthropic");
        assert_eq!(sonnet["limit"]["context"], 524_288);
        assert_eq!(sonnet["limit"]["output"], 64_000);
        assert_eq!(
            sonnet["reasoning_efforts"],
            json!(["low", "medium", "high", "max"])
        );
        // Smaller model MUST NOT be inflated and has no redundant qualified ID (no collision).
        let haiku = data
            .iter()
            .find(|m| m["id"] == "claude-haiku-small")
            .expect("haiku");
        assert_eq!(haiku["limit"]["context"], 128_000);
        assert!(
            !data
                .iter()
                .any(|m| m["id"] == "anthropic/claude-haiku-small"),
            "non-colliding model should not duplicate as provider-qualified"
        );
        // Both colliding providers are exposed unambiguously as `{provider_id}/{model_id}`!
        let anthropic_sonnet = data
            .iter()
            .find(|m| m["id"] == "anthropic/claude-sonnet-4")
            .expect("anthropic/claude-sonnet-4");
        assert_eq!(anthropic_sonnet["providers"][0]["provider"], "anthropic");
        assert_eq!(anthropic_sonnet["providers"][0]["label"], "Anthropic");
        assert_eq!(anthropic_sonnet["limit"]["context"], 524_288);
        let copilot_sonnet = data
            .iter()
            .find(|m| m["id"] == "copilot/claude-sonnet-4")
            .expect("copilot/claude-sonnet-4");
        assert_eq!(copilot_sonnet["providers"][0]["provider"], "copilot");
        assert_eq!(copilot_sonnet["providers"][0]["label"], "GitHub Copilot");
        assert_eq!(copilot_sonnet["limit"]["context"], 200_000);

        // Query /v1/models as claude key: per-agent 200k cap overrides 512k global cap!
        let claude_models: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", claude_key.secret))
                .send()
                .await
                .expect("claude /v1/models"),
        )
        .await;
        let claude_sonnet = claude_models["data"]
            .as_array()
            .expect("data")
            .iter()
            .find(|m| m["id"] == "claude-sonnet-4")
            .expect("sonnet");
        assert_eq!(claude_sonnet["limit"]["context"], 200_000);

        // 4. Switch anthropic to Allowlist keeping ONLY claude-sonnet-4 -> claude-haiku-small disappears
        //    from /v1/models and /v1/federation/catalog!
        let sel_allow: ProviderModelsResponse = read_json(
            with_json(
                client
                    .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &UpdateProviderModelsSelectionRequest {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    mode: "allowlist".into(),
                    enabled: vec!["claude-sonnet-4".into()],
                    disabled: vec![],
                },
            )
            .send()
            .await
            .expect("sel allowlist"),
        )
        .await;
        let ant_after = sel_allow
            .providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .expect("ant");
        assert_eq!(ant_after.selection_mode, "allowlist");
        assert_eq!(ant_after.enabled_count, 1);

        let models_after: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", global_key.secret))
                .send()
                .await
                .expect("models after"),
        )
        .await;
        assert!(
            !models_after["data"]
                .as_array()
                .expect("data")
                .iter()
                .any(|m| m["id"] == "claude-haiku-small"),
            "disabled model must be filtered from /v1/models"
        );
        let fed_cat: Value = read_json(
            client
                .get(format!("{inf_base}{}", paths::FEDERATION_CATALOG))
                .header("authorization", format!("Bearer {}", global_key.secret))
                .send()
                .await
                .expect("fed catalog"),
        )
        .await;
        assert!(
            !fed_cat["models"]
                .as_array()
                .expect("fed models")
                .iter()
                .any(|m| m["id"] == "claude-haiku-small"),
            "disabled model must be filtered from /v1/federation/catalog"
        );

        // 5. /api/v1/network hot-reloads shared.http, shared.mcp_http, and plugin_transport without restart!
        let http_before = shared.http_client();
        let mcp_before = shared.mcp_http_client();
        let plugin_before = shared.plugin_transport.client();

        let put_net: NetworkConfigDto = read_json(
            with_json(
                client
                    .put(format!("{admin_base}{}", paths::NETWORK))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &NetworkConfigDto {
                    mode: "direct".into(),
                    no_proxy: "localhost,127.0.0.1".into(),
                    ..Default::default()
                },
            )
            .send()
            .await
            .expect("put network"),
        )
        .await;
        assert_eq!(put_net.mode, "direct");
        assert_eq!(put_net.effective_source.as_deref(), Some("direct"));
        assert!(dirs.network_config_path().is_file());
        assert!(!Arc::ptr_eq(&http_before, &shared.http_client()));
        assert!(!Arc::ptr_eq(&mcp_before, &shared.mcp_http_client()));
        assert!(!Arc::ptr_eq(
            &plugin_before,
            &shared.plugin_transport.client()
        ));

        // Local ephemeral HTTP server to verify POST /api/v1/network/test
        let ping_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ping");
        let ping_addr = ping_listener.local_addr().expect("ping addr");
        let ping_srv = tokio::spawn(async move {
            let (mut stream, _) = ping_listener.accept().await.expect("accept");
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        });
        let test_net: NetworkTestResultDto = read_json(
            with_json(
                client
                    .post(format!("{admin_base}{}", paths::NETWORK_TEST))
                    .header(ADMIN_HEADER, "zpa_test_w2_admin"),
                &NetworkTestRequest {
                    config: None,
                    test_url: Some(format!("http://{ping_addr}/health")),
                },
            )
            .send()
            .await
            .expect("test network"),
        )
        .await;
        assert_eq!(test_net.status, 200);
        assert_eq!(test_net.mode, "direct");
        ping_srv.await.expect("ping srv");

        // 6. /api/v1/logs/files & /api/v1/logs/tail + path-traversal 403 guard
        std::fs::write(
            dirs.logs.join("zenpied-runtime.2026-12-09.log"),
            "line-1\nline-2\nline-3\n",
        )
        .expect("write log");
        let log_files: Vec<LogFileInfo> = read_json(
            client
                .get(format!("{admin_base}{}", paths::LOGS_FILES))
                .header(ADMIN_HEADER, "zpa_test_w2_admin")
                .send()
                .await
                .expect("log files"),
        )
        .await;
        assert!(
            log_files
                .iter()
                .any(|f| f.name == "zenpied-runtime.2026-12-09.log")
        );
        let tail: LogTailResponse = read_json(
            client
                .get(format!(
                    "{admin_base}{}?file=zenpied-runtime.2026-12-09.log&lines=2",
                    paths::LOGS_TAIL
                ))
                .header(ADMIN_HEADER, "zpa_test_w2_admin")
                .send()
                .await
                .expect("log tail"),
        )
        .await;
        assert_eq!(tail.lines, 2);
        assert_eq!(tail.content, "line-2\nline-3");

        let escape_resp = client
            .get(format!(
                "{admin_base}{}?file=../data/gateway.json&lines=5",
                paths::LOGS_TAIL
            ))
            .header(ADMIN_HEADER, "zpa_test_w2_admin")
            .send()
            .await
            .expect("escape resp");
        assert_eq!(escape_resp.status(), 403);

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn disabled_models_and_keypool_removal_never_leak_into_catalog_endpoints() {
        use serde_json::Value;
        use zenpie_api::{
            ADMIN_HEADER, AddPoolKeyRequest, NewKeyRequest, NewKeyResponse, ProviderModelItem,
            ProviderModelsResponse, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
            UpdateProviderModelsSelectionRequest, paths,
        };

        async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
            let bytes = resp.bytes().await.expect("resp bytes");
            serde_json::from_slice(&bytes).expect("resp json")
        }

        fn with_json<T: serde::Serialize>(
            req: reqwest::RequestBuilder,
            body: &T,
        ) -> reqwest::RequestBuilder {
            req.header("content-type", "application/json")
                .body(serde_json::to_vec(body).expect("ser json"))
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let mut opts = GatewayOptions::local(dirs);
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some("zpa_test_filter_admin".into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gw");
        let shared = Arc::clone(&gw.shared);
        let admin_base = format!("http://{}", gw.admin_addr);
        let inf_base = format!("http://{}", gw.inference_addr);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // Add keys for glm-bigmodel-coding and zenmux-builder.
        let glm_key: Value = read_json(
            with_json(
                client
                    .post(format!(
                        "{admin_base}{}",
                        paths::pool_keys("provider-glm", "glm-bigmodel-coding")
                    ))
                    .header(ADMIN_HEADER, "zpa_test_filter_admin"),
                &AddPoolKeyRequest {
                    label: "glm".into(),
                    secret: "sk-glm-1".into(),
                    weight: 1,
                    priority: 0,
                },
            )
            .send()
            .await
            .expect("add glm key"),
        )
        .await;
        let glm_key_id = glm_key["id"].as_u64().expect("glm key id");

        let _zen_key: Value = read_json(
            with_json(
                client
                    .post(format!(
                        "{admin_base}{}",
                        paths::pool_keys("provider-zenmux", "zenmux-builder")
                    ))
                    .header(ADMIN_HEADER, "zpa_test_filter_admin"),
                &AddPoolKeyRequest {
                    label: "zenmux".into(),
                    secret: "sk-zen-1".into(),
                    weight: 1,
                    priority: 0,
                },
            )
            .send()
            .await
            .expect("add zenmux key"),
        )
        .await;

        shared.provider_models.record_result(
            provider_models::ProviderMeta {
                plugin_id: "provider-glm",
                provider_id: "glm-bigmodel-coding",
                label: "Zhipu GLM Coding Plan (CN · BigModel)",
                pool: "glm-bigmodel-coding",
                protocols: &["openai".into()],
            },
            Ok(vec![
                ProviderModelItem {
                    id: "glm-5.4".into(),
                    name: "GLM 5.4".into(),
                    protocols: vec!["openai".into()],
                    ..Default::default()
                },
                ProviderModelItem {
                    id: "glm-4.5".into(),
                    name: "GLM 4.5".into(),
                    protocols: vec!["openai".into()],
                    ..Default::default()
                },
            ]),
            10,
            1_700_000_000,
        );
        shared.provider_models.record_result(
            provider_models::ProviderMeta {
                plugin_id: "provider-zenmux",
                provider_id: "zenmux-builder",
                label: "ZenMux Builder Plan",
                pool: "zenmux-builder",
                protocols: &["openai".into()],
            },
            Ok(vec![
                ProviderModelItem {
                    id: "anthropic/claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    protocols: vec!["openai".into()],
                    ..Default::default()
                },
                ProviderModelItem {
                    id: "baidu/ernie-x1".into(),
                    name: "ERNIE X1".into(),
                    protocols: vec!["openai".into()],
                    ..Default::default()
                },
                ProviderModelItem {
                    id: "qwen/qwen3-coder".into(),
                    name: "Qwen3 Coder".into(),
                    protocols: vec!["openai".into()],
                    ..Default::default()
                },
            ]),
            10,
            1_700_000_000,
        );

        // Seed legacy non-auto_discovered routes for ALL models (simulating v0.4.3 upgrade).
        let put_router = with_json(
            client
                .put(format!("{admin_base}{}", paths::ROUTER))
                .header(ADMIN_HEADER, "zpa_test_filter_admin"),
            &RouterConfigDto {
                routes: vec![
                    RouterRouteDto {
                        name: "glm-5.4".into(),
                        auto_discovered: true,
                        candidates: vec![RouterCandidateDto {
                            plugin: Some("provider-glm".into()),
                            provider: Some("glm-bigmodel-coding".into()),
                            pool: Some("glm-bigmodel-coding".into()),
                            model: "glm-5.4".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    RouterRouteDto {
                        name: "glm-4.5".into(),
                        auto_discovered: false,
                        candidates: vec![RouterCandidateDto {
                            plugin: Some("provider-glm".into()),
                            provider: Some("glm-bigmodel-coding".into()),
                            pool: Some("glm-bigmodel-coding".into()),
                            model: "glm-4.5".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    RouterRouteDto {
                        name: "anthropic/claude-sonnet-4".into(),
                        auto_discovered: false,
                        candidates: vec![RouterCandidateDto {
                            plugin: Some("provider-zenmux".into()),
                            provider: Some("zenmux-builder".into()),
                            pool: Some("zenmux-builder".into()),
                            model: "anthropic/claude-sonnet-4".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    RouterRouteDto {
                        name: "baidu/ernie-x1".into(),
                        auto_discovered: false,
                        candidates: vec![RouterCandidateDto {
                            plugin: Some("provider-zenmux".into()),
                            provider: Some("zenmux-builder".into()),
                            pool: Some("zenmux-builder".into()),
                            model: "baidu/ernie-x1".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    RouterRouteDto {
                        name: "qwen/qwen3-coder".into(),
                        auto_discovered: false,
                        candidates: vec![RouterCandidateDto {
                            plugin: Some("provider-zenmux".into()),
                            provider: Some("zenmux-builder".into()),
                            pool: Some("zenmux-builder".into()),
                            model: "qwen/qwen3-coder".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                ],
                aliases: Default::default(),
                default_route: Some("glm-5.4".into()),
            },
        )
        .send()
        .await
        .expect("put router");
        assert_eq!(put_router.status(), 200);

        // Allowlist ONLY 1 model per provider: `glm-5.4` and `anthropic/claude-sonnet-4`.
        for (plugin_id, provider_id, enabled) in [
            ("provider-glm", "glm-bigmodel-coding", "glm-5.4"),
            (
                "provider-zenmux",
                "zenmux-builder",
                "anthropic/claude-sonnet-4",
            ),
        ] {
            let resp = with_json(
                client
                    .put(format!("{admin_base}{}", paths::PROVIDERS_MODELS_SELECTION))
                    .header(ADMIN_HEADER, "zpa_test_filter_admin"),
                &UpdateProviderModelsSelectionRequest {
                    plugin_id: plugin_id.into(),
                    provider_id: provider_id.into(),
                    mode: "allowlist".into(),
                    enabled: vec![enabled.into()],
                    disabled: vec![],
                },
            )
            .send()
            .await
            .expect("put selection");
            assert_eq!(resp.status(), 200);
        }

        let api_key: NewKeyResponse = read_json(
            with_json(
                client
                    .post(format!("{admin_base}{}", paths::API_KEYS))
                    .header(ADMIN_HEADER, "zpa_test_filter_admin"),
                &NewKeyRequest {
                    label: "filter-check".into(),
                    ..Default::default()
                },
            )
            .send()
            .await
            .expect("api key"),
        )
        .await;

        let models_json: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", api_key.secret))
                .send()
                .await
                .expect("/v1/models"),
        )
        .await;
        let ids: Vec<&str> = models_json["data"]
            .as_array()
            .expect("data")
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["glm-5.4", "anthropic/claude-sonnet-4"]);
        assert!(
            !ids.contains(&"glm-bigmodel-coding/glm-5.4"),
            "single configured GLM provider must not duplicate into bare + prefixed entries"
        );
        assert!(!ids.contains(&"baidu/ernie-x1"));
        assert!(!ids.contains(&"qwen/qwen3-coder"));
        assert!(!ids.contains(&"glm-4.5"));

        // Deleting the last key of `glm-bigmodel-coding` immediately evicts its cached models & auto route.
        let del_resp = client
            .delete(format!(
                "{admin_base}{}",
                paths::pool_key("provider-glm", "glm-bigmodel-coding", glm_key_id)
            ))
            .header(ADMIN_HEADER, "zpa_test_filter_admin")
            .send()
            .await
            .expect("delete glm key");
        assert_eq!(del_resp.status(), 200);

        let pm_after: ProviderModelsResponse = read_json(
            client
                .get(format!("{admin_base}{}", paths::PROVIDERS_MODELS))
                .header(ADMIN_HEADER, "zpa_test_filter_admin")
                .send()
                .await
                .expect("provider models after delete"),
        )
        .await;
        assert!(
            !pm_after
                .providers
                .iter()
                .any(|p| p.provider_id == "glm-bigmodel-coding"),
            "emptied pool must be evicted from provider_models cache"
        );

        let models_after: Value = read_json(
            client
                .get(format!("{inf_base}/v1/models"))
                .header("authorization", format!("Bearer {}", api_key.secret))
                .send()
                .await
                .expect("/v1/models after delete"),
        )
        .await;
        let ids_after: Vec<&str> = models_after["data"]
            .as_array()
            .expect("data after")
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect();
        assert_eq!(ids_after, vec!["anthropic/claude-sonnet-4"]);

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn router_core_supports_images_survives_settings_read_and_router_save() {
        use serde_json::{Value, json};
        use zenpie_api::{ADMIN_HEADER, RouterConfigDto, paths};

        const ADMIN: &str = "zpa_test_images_admin";

        async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
            let bytes = resp.bytes().await.expect("resp bytes");
            serde_json::from_slice(&bytes).expect("resp json")
        }

        fn with_json<T: serde::Serialize>(
            req: reqwest::RequestBuilder,
            body: &T,
        ) -> reqwest::RequestBuilder {
            req.header("content-type", "application/json")
                .body(serde_json::to_vec(body).expect("ser json"))
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let mut opts = GatewayOptions::local(Dirs::under(tmp.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some(ADMIN.into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gw");
        let admin_base = format!("http://{}", gw.admin_addr);
        let settings_url = format!("{admin_base}{}", paths::settings("router-core", "default"));
        let router_url = format!("{admin_base}{}", paths::ROUTER);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // Raw Router Core settings, as saved from the plugin drawer JSON editor.
        let raw = json!({
            "routes": [{
                "name": "smart",
                "strategy": "failover",
                "decision": {"enabled": true, "kind": "openai_chat"},
                "candidates": [
                    {"id": "text-fast", "supports_images": false, "plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini", "protocol": "openai"},
                    {"id": "vision", "plugin": "provider-std", "provider": "openai", "model": "gpt-4o", "protocol": "openai"}
                ]
            }]
        });
        let put_settings = with_json(client.put(&settings_url).header(ADMIN_HEADER, ADMIN), &raw)
            .send()
            .await
            .expect("put settings");
        assert_eq!(put_settings.status(), 200);

        // Plugin drawer read overlays the built-in router config.
        let read: Value = read_json(
            client
                .get(&settings_url)
                .header(ADMIN_HEADER, ADMIN)
                .send()
                .await
                .expect("get settings"),
        )
        .await;
        assert_eq!(read["routes"][0]["candidates"][0]["supports_images"], false);
        assert!(
            read["routes"][0]["candidates"][1]
                .get("supports_images")
                .is_none()
        );

        // Routing page save: GET /api/v1/router, then PUT it back unchanged.
        let router: RouterConfigDto = read_json(
            client
                .get(&router_url)
                .header(ADMIN_HEADER, ADMIN)
                .send()
                .await
                .expect("get router"),
        )
        .await;
        assert_eq!(router.routes[0].candidates[0].supports_images, Some(false));
        let put_router = with_json(client.put(&router_url).header(ADMIN_HEADER, ADMIN), &router)
            .send()
            .await
            .expect("put router");
        assert_eq!(put_router.status(), 200);

        // Router Core reads the raw plugin settings at runtime.
        let mirrored = gw.shared.config().settings("router-core", "default");
        assert_eq!(
            mirrored["routes"][0]["candidates"][0]["supports_images"],
            false
        );
        assert!(
            mirrored["routes"][0]["candidates"][1]
                .get("supports_images")
                .is_none()
        );

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn put_mcp_config_disable_deactivates_external_mcp_plugin_and_dedups_search_sources() {
        use zenpie_api::{
            ADMIN_HEADER, SearchConfigDto, SearchSourceDto, Status, UpdateMcpConfigRequest, paths,
        };

        async fn read_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
            let bytes = resp.bytes().await.expect("resp bytes");
            serde_json::from_slice(&bytes).expect("resp json")
        }

        fn with_json<T: serde::Serialize>(
            req: reqwest::RequestBuilder,
            body: &T,
        ) -> reqwest::RequestBuilder {
            req.header("content-type", "application/json")
                .body(serde_json::to_vec(body).expect("ser json"))
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");

        // Install a declarative external `Slot::Mcp` plugin so we can verify turning MCP off
        // via `PUT /api/v1/mcp/config { enabled: false }` genuinely deactivates it.
        let ext_dir = dirs.plugins().join("mcp-ext-test");
        std::fs::create_dir_all(&ext_dir).expect("mkdir ext mcp");
        std::fs::write(
            ext_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "mcp-ext-test"
name = "External MCP Test"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/mcp-ext-test"
description = "test external mcp plugin"

[[modules]]
name = "default"
slot = "mcp"
cardinality = "exclusive"
"#,
        )
        .expect("write plugin.toml");

        let mut opts = GatewayOptions::local(dirs);
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some("zpa_test_mcp_toggle".into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gateway");
        let admin_base = format!("http://{}", gw.admin_addr);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // Confirm and activate external `Slot::Mcp` plugin, plus opt into built-in MCP.
        let plugins: Vec<zenpie_api::PluginInfo> = read_json(
            client
                .get(format!("{admin_base}{}", paths::PLUGINS))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
                .send()
                .await
                .expect("list plugins"),
        )
        .await;
        let sha = plugins
            .iter()
            .find(|p| p.id == "mcp-ext-test")
            .and_then(|p| p.sha256.clone())
            .expect("ext sha256");
        let confirm_resp = with_json(
            client
                .post(format!(
                    "{admin_base}{}",
                    paths::plugin("mcp-ext-test", "confirm")
                ))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
            &zenpie_api::ConfirmRequest {
                expected_sha256: sha,
            },
        )
        .send()
        .await
        .expect("confirm ext");
        assert_eq!(confirm_resp.status(), 200);
        let enable_resp = with_json(
            client
                .post(format!(
                    "{admin_base}{}",
                    paths::plugin("mcp-ext-test", "enable")
                ))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
            &serde_json::json!({}),
        )
        .send()
        .await
        .expect("enable ext");
        assert_eq!(enable_resp.status(), 200);
        let enable_builtin = with_json(
            client
                .put(format!("{admin_base}{}", paths::MCP_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
            &UpdateMcpConfigRequest {
                enabled: Some(true),
                assignments: None,
                search: None,
            },
        )
        .send()
        .await
        .expect("enable builtin mcp");
        assert_eq!(enable_builtin.status(), 200);

        let status_on: Status = read_json(
            client
                .get(format!("{admin_base}{}", paths::STATUS))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
                .send()
                .await
                .expect("status on"),
        )
        .await;
        assert!(status_on.mcp_enabled);

        // Disabling via `PUT /api/v1/mcp/config { enabled: false }` must flip `Status.mcp_enabled`
        // to `false` AND remove any active external `Slot::Mcp` plugin from `active_plugins`.
        let disable_resp = with_json(
            client
                .put(format!("{admin_base}{}", paths::MCP_CONFIG))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
            &UpdateMcpConfigRequest {
                enabled: Some(false),
                assignments: None,
                search: None,
            },
        )
        .send()
        .await
        .expect("disable mcp");
        assert_eq!(disable_resp.status(), 200);

        let status_off: Status = read_json(
            client
                .get(format!("{admin_base}{}", paths::STATUS))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
                .send()
                .await
                .expect("status off"),
        )
        .await;
        assert!(
            !status_off.mcp_enabled,
            "disabling MCP config must also deactivate active external Slot::Mcp plugin"
        );

        let plugins_after: Vec<zenpie_api::PluginInfo> = read_json(
            client
                .get(format!("{admin_base}{}", paths::PLUGINS))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
                .send()
                .await
                .expect("plugins after"),
        )
        .await;
        let ext_after = plugins_after
            .iter()
            .find(|p| p.id == "mcp-ext-test")
            .expect("ext present");
        assert!(!ext_after.enabled);

        // `PUT /api/v1/mcp/search` deduplicates case-insensitively and preserves explicit `pool: None`.
        let put_search = with_json(
            client
                .put(format!("{admin_base}{}", paths::MCP_SEARCH))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle"),
            &SearchConfigDto {
                sources: vec![
                    SearchSourceDto {
                        id: "anysearch".into(),
                        kind: "anysearch".into(),
                        base_url: None,
                        pool: None,
                        enabled: true,
                    },
                    SearchSourceDto {
                        id: "AnySearch".into(),
                        kind: "anysearch".into(),
                        base_url: None,
                        pool: Some("dup".into()),
                        enabled: true,
                    },
                    SearchSourceDto {
                        id: "tavily".into(),
                        kind: "tavily".into(),
                        base_url: None,
                        pool: Some("tavily".into()),
                        enabled: true,
                    },
                ],
            },
        )
        .send()
        .await
        .expect("put search");
        assert_eq!(put_search.status(), 200);

        let got_search: SearchConfigDto = read_json(
            client
                .get(format!("{admin_base}{}", paths::MCP_SEARCH))
                .header(ADMIN_HEADER, "zpa_test_mcp_toggle")
                .send()
                .await
                .expect("get search"),
        )
        .await;
        assert_eq!(got_search.sources.len(), 2);
        assert_eq!(got_search.sources[0].id, "anysearch");
        assert_eq!(got_search.sources[0].pool, None);
        assert_eq!(got_search.sources[1].id, "tavily");

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn ipc_reports_stopping_during_drain_and_cleans_running_json_with_open_sse() {
        use std::time::Instant;
        use zenpie_api::{ADMIN_HEADER, paths};

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let mut opts = GatewayOptions::local(dirs.clone());
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.bootstrap_admin_key = Some("zpa_test_shutdown_sse".into());
        opts.ipc = true;

        let gw = start(opts).await.expect("start gateway with ipc");
        let endpoint = gw.endpoint.clone().expect("ipc endpoint");
        let inf_addr = gw.inference_addr;
        let adm_addr = gw.admin_addr;
        assert!(
            dirs.state.join("running.json").is_file(),
            "running.json must exist while gateway is running"
        );

        // Open a real SSE stream against `/api/v1/events` and keep it open across shutdown.
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");
        let sse_resp = client
            .get(format!("http://{adm_addr}{}", paths::EVENTS))
            .header(ADMIN_HEADER, "zpa_test_shutdown_sse")
            .send()
            .await
            .expect("open sse");
        assert_eq!(sse_resp.status(), 200);

        // Verify IPC status works while running.
        let raw_ok = zenpie_x::ipc::call_with_timeout(
            &endpoint,
            br#"{"cmd":"status"}"#,
            Duration::from_secs(2),
        )
        .await
        .expect("ipc status ok");
        let ok_json: serde_json::Value = serde_json::from_slice(&raw_ok).expect("json");
        assert!(ok_json.get("ok").is_some(), "expected ok status: {ok_json}");

        // Trigger shutdown via IPC while SSE client stays held, then ensure wait() finishes promptly.
        let stop_raw = zenpie_x::ipc::call_with_timeout(
            &endpoint,
            br#"{"cmd":"stop"}"#,
            Duration::from_secs(2),
        )
        .await
        .expect("ipc stop");
        let stop_json: serde_json::Value = serde_json::from_slice(&stop_raw).expect("stop json");
        assert_eq!(stop_json["ok"], "stopping");

        // Immediately after stop (before wait() completes), status must report stopping error rather than ok.
        let stopping_raw = zenpie_x::ipc::call_with_timeout(
            &endpoint,
            br#"{"cmd":"status"}"#,
            Duration::from_secs(2),
        )
        .await
        .expect("ipc responds while draining");
        let stopping_json: serde_json::Value =
            serde_json::from_slice(&stopping_raw).expect("stopping json");
        assert_eq!(
            stopping_json["err"].as_str(),
            Some(IPC_ERR_STOPPING),
            "IPC must report stopping during drain: {stopping_json}"
        );

        let started = Instant::now();
        gw.wait().await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "shutdown must stay bounded even with open SSE connection"
        );
        drop(sse_resp);

        // After wait() completes: running.json removed, IPC endpoint released, and TCP ports bindable.
        assert!(
            !dirs.state.join("running.json").exists(),
            "clean shutdown must remove running.json"
        );
        let rebound_ipc = IpcServer::bind(&endpoint)
            .await
            .expect("IPC endpoint must be released after wait()");
        drop(rebound_ipc);
        let rebound_inf = tokio::net::TcpListener::bind(inf_addr)
            .await
            .expect("inference port must be released after wait()");
        drop(rebound_inf);
        let rebound_adm = tokio::net::TcpListener::bind(adm_addr)
            .await
            .expect("admin port must be released after wait()");
        drop(rebound_adm);
    }

    #[tokio::test]
    async fn failed_bind_cleans_up_running_json_and_ipc_without_false_crash_history() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let occupied = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("occupy port");
        let busy_addr = occupied.local_addr().expect("busy addr");

        let mut opts = GatewayOptions::local(dirs.clone());
        opts.inference_addr = busy_addr;
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;

        let err = start(opts)
            .await
            .expect_err("must fail with Bind on occupied port");
        assert!(matches!(err, GatewayError::Bind { .. }), "got: {err}");
        assert!(
            !dirs.state.join("running.json").exists(),
            "clean startup bind failure must remove running.json so CrashGuard never trips Safe Mode"
        );

        // A subsequent clean startup must NOT record an abnormal exit or safe mode.
        drop(occupied);
        let mut opts2 = GatewayOptions::local(dirs.clone());
        opts2.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts2.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts2.ipc = true;
        let gw = start(opts2).await.expect("second start succeeds");
        assert!(!gw.shared.safe_mode);
        assert!(
            !dirs.state.join("crash-history.json").exists(),
            "previous bind error must not create crash-history.json"
        );
        gw.shutdown();
        gw.wait().await;
    }
}
