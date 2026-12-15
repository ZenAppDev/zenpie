//! `daemonctl`：桌面端托管本机 `zenpie serve` 网关进程（01-architecture.md、04-cicd-ota.md）。
//!
//! ```text
//! start() ──IPC status──▶ 已在运行：核对版本
//!            │              ├─ 版本一致：接管（不另起进程）
//!            │              └─ 版本不一致且磁盘新二进制匹配期望版本：排空旧进程 → 等端口与 PID 释放 → 拉起新版本
//!            └─ 未运行：spawn `zenpie serve`，读 `{"event":"ready"}` 行等待就绪
//!                 │
//!                 ▼
//!   管理 Key：`<data>/desktop-admin.key` 仍有效则复用；缺失或失效时经本机 IPC 签发
//!   （IPC 只有同一用户能连，是本机信任根；桌面端从不需要用户手抄管理 Key）
//! stop() ──IPC stop──▶ 网关排空退出并等待 IPC、端口与守护进程 PID 退出（OTA 替换前必须先调用）
//! ```
//!
//! 纯 Rust、无 GUI 依赖，可在 e2e 中无头驱动。

mod lifecycle;
#[cfg(test)]
mod tests;
mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::client::AdminClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

#[cfg(test)]
use self::lifecycle::classify_ipc_err_message;
use self::lifecycle::{
    IpcProbe, StartingWait, any_loopback_port_in_use, collect_loopback_addrs,
    drain_stale_daemon_for_upgrade, extract_status_addrs, extract_status_pid, ipc,
    is_ipc_endpoint_still_bound, probe_ipc_state, stop_daemon_on_endpoint, try_http_admin_shutdown,
    wait_for_endpoint_released, wait_for_ports_or_daemon_before_spawn, wait_for_starting_daemon,
    wait_graceful_or_force_terminate,
};
#[cfg(test)]
use self::lifecycle::{derive_admin_key_paths, force_terminate_daemon_pid};
pub use self::lifecycle::{
    is_same_exe_as_current, is_windows_image_locked, stop_local_daemon_blocking,
    stop_running_daemon,
};
pub use self::version::{
    AlignOutcome, VersionAlignmentDecision, align_running_daemon_version,
    align_running_daemon_version_blocking, decide_version_alignment, normalize_version,
    parse_daemon_version_output, probe_binary_version,
};
use self::version::{evaluate_version_alignment, mark_upgrade_attempted};

/// 桌面端管理 Key 文件（`<data>` 下，权限 0600）。
pub const ADMIN_KEY_FILE: &str = "desktop-admin.key";

/// Default timeout when waiting for a local `zenpie` daemon to drain and release IPC/ports.
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Bounded wait before spawning a new `zenpie` when target loopback TCP ports are still draining.
const PRE_SPAWN_PORT_WAIT_BUDGET: Duration = Duration::from_secs(5);

/// Maximum outer attach/spawn state transitions & recovery attempts in [`DaemonCtl::start`].
const MAX_START_ATTEMPTS: usize = 6;

/// Per-endpoint in-process single-flight locks serializing concurrent `DaemonCtl::start` calls
/// (e.g. system tray worker and main-window session worker booting simultaneously).
static START_LOCKS: OnceLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

/// daemonctl 失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DaemonError {
    /// 无法启动本地 `zenpie` 网关。
    #[error("无法启动 zenpie 网关：{0}")]
    Spawn(String),
    /// 本地 `zenpie` 网关未在时限内就绪。
    #[error("zenpie 网关未就绪：{0}")]
    NotReady(String),
    /// IPC 失败。
    #[error("本机 IPC 失败：{0}")]
    Ipc(String),
    /// 管理 API 失败。
    #[error("管理 API 失败：{0}")]
    Api(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

fn io(e: impl std::fmt::Display) -> DaemonError {
    DaemonError::Io(e.to_string())
}

/// 启动选项。
#[derive(Debug, Clone)]
pub struct DaemonOptions {
    /// `zenpie` 可执行文件。
    pub bin: PathBuf,
    /// 实例根目录（等价于 `--home`）；`None` 用平台标准目录。
    pub home: Option<PathBuf>,
    /// 推理面监听地址。
    pub inference_addr: String,
    /// 管理面监听地址。
    pub admin_addr: String,
    /// 额外 `serve` 参数。
    pub extra_args: Vec<String>,
    /// 额外环境变量。
    pub env: Vec<(String, String)>,
    /// 就绪等待上限。
    pub ready_timeout: Duration,
    /// 桌面端退出（drop）时是否强杀自己拉起的网关。默认否：正常路径先 `stop()` 排空。
    pub kill_on_drop: bool,
    /// Expected version of the local managed `zenpie` (defaults to the desktop crate version).
    ///
    /// When attaching to an already-running local `zenpie` whose reported version differs,
    /// `start()` verifies that `bin` on disk matches `expected_version` (guarded against restart
    /// loops), drains the stale local daemon, waits for port release, and spawns the new binary.
    /// Set to `None` to skip version alignment.
    pub expected_version: Option<String>,
}

impl DaemonOptions {
    /// 默认端口 3625 / 3626。
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            home: None,
            inference_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
            admin_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_ADMIN_PORT),
            extra_args: Vec::new(),
            env: Vec::new(),
            ready_timeout: Duration::from_secs(30),
            kill_on_drop: false,
            expected_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }
    }
}

fn start_lock_for(endpoint: &Endpoint) -> Arc<tokio::sync::Mutex<()>> {
    let map = START_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        guard
            .entry(endpoint.display())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

fn is_port_conflict_failure(log_tail: &str) -> bool {
    let lower = log_tail.to_ascii_lowercase();
    lower.contains("10048")
        || lower.contains("addrinuse")
        || lower.contains("address already in use")
        || lower.contains("only one usage of each socket address")
        || log_tail.contains("只允许使用一次")
}

fn is_transient_spawn_failure(log_tail: &str) -> bool {
    log_tail.contains("已有 zenpie 网关实例")
        || log_tail.contains("已有 zenpied 网关实例")
        || log_tail.contains("正在启动中")
        || log_tail.contains("正在排空停止")
        || is_port_conflict_failure(log_tail)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    id: String,
    secret: String,
}

fn dirs_of(home: Option<&Path>) -> Result<Dirs, DaemonError> {
    match home {
        Some(h) => Ok(Dirs::under(h)),
        None => Dirs::resolve(None).map_err(io),
    }
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn open_boot_log(logs_dir: &Path) -> Result<(PathBuf, std::fs::File), DaemonError> {
    std::fs::create_dir_all(logs_dir).map_err(io)?;
    let log_path = logs_dir.join("zenpie-boot.log");
    // 每次拉起守护进程时先截断再以追加模式打开：运行期点击「清理日志」对
    // `zenpie-boot.log` 执行就地 `set_len(0)` 截断后，追加句柄后续写入会落在新的文件尾
    // （偏移 0），不会在文件开头产生前导 NUL (`\0`) 字节。
    std::fs::write(&log_path, b"").map_err(io)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(io)?;
    Ok((log_path, log))
}

enum SpawnOutcome {
    Ready(Box<Child>),
    ExitedEarly(String),
    TimedOut(String),
}

async fn spawn(
    opts: &DaemonOptions,
    dirs: &Dirs,
    endpoint: &Endpoint,
) -> Result<SpawnOutcome, DaemonError> {
    let (log_path, log) = open_boot_log(&dirs.logs)?;
    let mut cmd = Command::new(&opts.bin);
    // Windows 上桌面端为 GUI 子系统，拉起控制台形态的 zenpie serve 必须带 CREATE_NO_WINDOW，
    // 否则系统会弹出常驻黑色控制台窗口（01-architecture.md）。
    zenpie_x::process::configure_tokio_no_window(&mut cmd);
    if let Some(h) = &opts.home {
        cmd.arg("--home").arg(h).env_remove("ZENPIE_HOME");
    }
    cmd.args([
        "serve",
        "--inference-addr",
        &opts.inference_addr,
        "--admin-addr",
        &opts.admin_addr,
    ])
    .args(&opts.extra_args)
    // 桌面端经 IPC 自行签发管理 Key，不吃环境里的引导 Key，并移除 macOS .app 的 ZENPIE_GUI 标记；
    // 同时标记 ZENPIE_DAEMON_MANAGED=1，使网关运行期 tracing 仅走脱敏 JSONL 而不重复刷入 zenpie-boot.log。
    .env_remove("ZENPIE_ADMIN_KEY")
    .env_remove("ZENPIE_GUI")
    .env("ZENPIE_DAEMON_MANAGED", "1")
    .envs(opts.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::from(log))
    .kill_on_drop(opts.kill_on_drop);
    let mut child = cmd
        .spawn()
        .map_err(|e| DaemonError::Spawn(format!("{}：{e}", opts.bin.display())))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DaemonError::Spawn("拿不到 stdout".into()))?;
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(opts.ready_timeout, async {
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line)
                        && v["event"] == "ready"
                    {
                        return true;
                    }
                }
                _ => return false,
            }
        }
    })
    .await;
    match ready {
        Ok(true) => {
            // 继续读走 stdout，避免管道写满阻塞网关
            tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
            Ok(SpawnOutcome::Ready(Box::new(child)))
        }
        Ok(false) => {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Ok(SpawnOutcome::ExitedEarly(log_tail(&log_path)))
        }
        Err(_) => {
            // If the daemon actually became ready right as the stdout timer expired, attach cleanly
            // instead of killing a healthy process.
            if matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_)) {
                tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
                return Ok(SpawnOutcome::Ready(Box::new(child)));
            }
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Ok(SpawnOutcome::TimedOut(log_tail(&log_path)))
        }
    }
}

/// 一个被托管（或接管）的本机网关。
#[derive(Debug)]
pub struct DaemonCtl {
    dirs: Dirs,
    bin: PathBuf,
    endpoint: Endpoint,
    child: Option<Child>,
    admin: AdminClient,
    inference: String,
    attached: bool,
    upgraded_from: Option<String>,
}

impl DaemonCtl {
    /// 当前统一可执行文件 `zenpie` 路径（单二进制多模式：GUI 与 `serve` 共用同一可执行文件）。
    pub fn current_binary() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        exe.is_file().then_some(exe)
    }

    /// 某个实例的网关是否在运行（经 IPC 探测）。
    pub async fn probe(home: Option<&Path>) -> bool {
        match dirs_of(home) {
            Ok(d) => matches!(
                probe_ipc_state(&Endpoint::for_runtime(&d.runtime)).await,
                IpcProbe::Ready(_)
            ),
            Err(_) => false,
        }
    }

    async fn finalize_connected(
        dirs: &Dirs,
        bin: &Path,
        endpoint: &Endpoint,
        child: Option<Child>,
        attached: bool,
        upgraded_from: Option<String>,
        initial_status: Option<Value>,
    ) -> Result<Self, DaemonError> {
        let status = match initial_status {
            Some(s) => s,
            None => {
                let started = tokio::time::Instant::now();
                loop {
                    match probe_ipc_state(endpoint).await {
                        IpcProbe::Ready(s) => break s,
                        IpcProbe::Starting if started.elapsed() < Duration::from_secs(3) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        _ => break ipc(endpoint, json!({"cmd": "status"})).await?,
                    }
                }
            }
        };
        let addr = |k: &str| {
            status[k]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| DaemonError::Ipc(format!("status 缺少 {k}")))
        };
        let admin_base = format!("http://{}", addr("admin_addr")?);
        let inference = format!("http://{}", addr("inference_addr")?);
        let admin = Self::admin_client(dirs, endpoint, &admin_base).await?;
        Ok(Self {
            dirs: dirs.clone(),
            bin: bin.to_path_buf(),
            endpoint: endpoint.clone(),
            child,
            admin,
            inference,
            attached,
            upgraded_from,
        })
    }

    /// 接管运行中的网关，或拉起一个新的；随后确保桌面端持有有效的管理 Key。
    ///
    /// - 同进程内按 IPC 端点串行化（防止托盘后台与主窗口会话并发抢起 `zenpie serve`）；
    /// - 若旧进程仍在启动或排空释放端口，自动等待就绪或释放后再接管/拉起，并在退出重开瞬态竞态下有限重试；
    /// - 若接管到的本机 `zenpie` 版本与 `opts.expected_version` 不一致（例如 OTA 后旧进程仍驻留），
    ///   且磁盘上的 `opts.bin` 经 `--version` 确认匹配期望版本，则自动排空旧进程、等待端口释放并拉起新版本。
    pub async fn start(opts: &DaemonOptions) -> Result<Self, DaemonError> {
        let dirs = dirs_of(opts.home.as_deref())?;
        let endpoint = Endpoint::for_runtime(&dirs.runtime);
        let legacy_endpoint = Endpoint::for_legacy_runtime(&dirs.runtime);
        let start_lock = start_lock_for(&endpoint);
        let _serial = start_lock.lock().await;

        let configured_addrs =
            collect_loopback_addrs([opts.inference_addr.as_str(), opts.admin_addr.as_str()]);
        let mut upgraded_from: Option<String> = None;

        for attempt in 0..MAX_START_ATTEMPTS {
            match probe_ipc_state(&endpoint).await {
                IpcProbe::Ready(running_status) => {
                    match evaluate_version_alignment(
                        &endpoint,
                        &running_status,
                        opts.expected_version.as_deref(),
                        &opts.bin,
                    )
                    .await
                    {
                        VersionAlignmentDecision::RestartToUpgrade { running, expected } => {
                            mark_upgrade_attempted(&endpoint, &expected);
                            tracing::info!(
                                running_version = %running,
                                expected_version = %expected,
                                bin = %opts.bin.display(),
                                "local zenpie version mismatch detected; draining stale daemon and spawning updated binary"
                            );
                            drain_stale_daemon_for_upgrade(
                                &endpoint,
                                &running_status,
                                &dirs.data,
                                &opts.bin,
                                DEFAULT_STOP_TIMEOUT,
                            )
                            .await?;
                            upgraded_from = Some(running);
                            continue;
                        }
                        VersionAlignmentDecision::SkipCheck
                        | VersionAlignmentDecision::AttachMatches => {}
                        other => {
                            tracing::warn!(
                                decision = ?other,
                                bin = %opts.bin.display(),
                                "attaching to running local zenpie without auto-restart"
                            );
                        }
                    }

                    match Self::finalize_connected(
                        &dirs,
                        &opts.bin,
                        &endpoint,
                        None,
                        true,
                        None,
                        Some(running_status),
                    )
                    .await
                    {
                        Ok(ctl) => return Ok(ctl),
                        Err(err) if attempt + 1 < MAX_START_ATTEMPTS => {
                            if !matches!(probe_ipc_state(&endpoint).await, IpcProbe::Ready(_)) {
                                tracing::warn!(
                                    attempt = attempt + 1,
                                    "attached zenpie exited mid-handshake; retrying startup: {err}"
                                );
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                continue;
                            }
                            return Err(err);
                        }
                        Err(err) => return Err(err),
                    }
                }
                IpcProbe::Starting => {
                    tracing::info!(
                        endpoint = %endpoint.display(),
                        "local zenpie is already booting; waiting for ready state"
                    );
                    match wait_for_starting_daemon(&endpoint, opts.ready_timeout).await {
                        StartingWait::Ready | StartingWait::Cleared => continue,
                        StartingWait::TimedOut => {
                            return Err(DaemonError::NotReady("等待已有 zenpie 启动超时".into()));
                        }
                    }
                }
                IpcProbe::Stopping | IpcProbe::Busy => {
                    tracing::info!(
                        endpoint = %endpoint.display(),
                        "previous local zenpie is still draining; waiting for release before startup"
                    );
                    let wait_budget =
                        DEFAULT_STOP_TIMEOUT.min(opts.ready_timeout.max(Duration::from_secs(5)));
                    let wait_started = tokio::time::Instant::now();
                    while wait_started.elapsed() < wait_budget {
                        match probe_ipc_state(&endpoint).await {
                            IpcProbe::Ready(_) => break,
                            IpcProbe::NotRunning => {
                                let remaining = wait_budget.saturating_sub(wait_started.elapsed());
                                let _ = wait_for_endpoint_released(
                                    &endpoint,
                                    &configured_addrs,
                                    None,
                                    Some(&opts.bin),
                                    remaining,
                                    false,
                                )
                                .await;
                                break;
                            }
                            IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                            }
                        }
                    }
                    continue;
                }
                IpcProbe::NotRunning => {
                    match probe_ipc_state(&legacy_endpoint).await {
                        IpcProbe::Ready(legacy_status) => {
                            let from_ver = legacy_status
                                .get("version")
                                .and_then(Value::as_str)
                                .and_then(normalize_version)
                                .map(str::to_string);
                            tracing::info!(
                                legacy_version = ?from_ver,
                                endpoint = %legacy_endpoint.display(),
                                "legacy zenpied IPC daemon detected; draining before spawning updated zenpie"
                            );
                            drain_stale_daemon_for_upgrade(
                                &legacy_endpoint,
                                &legacy_status,
                                &dirs.data,
                                &opts.bin,
                                DEFAULT_STOP_TIMEOUT,
                            )
                            .await?;
                            upgraded_from = from_ver;
                            continue;
                        }
                        IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
                            let _ = stop_daemon_on_endpoint(
                                &legacy_endpoint,
                                &dirs.runtime,
                                Some(&opts.bin),
                                DEFAULT_STOP_TIMEOUT,
                            )
                            .await;
                            continue;
                        }
                        IpcProbe::NotRunning => {
                            legacy_endpoint.cleanup_stale_socket().await;
                        }
                    }

                    let mut unowned_port_occupied = false;
                    if any_loopback_port_in_use(&configured_addrs).await {
                        let initial_wait = Duration::from_millis(800).min(opts.ready_timeout);
                        if wait_for_ports_or_daemon_before_spawn(
                            &endpoint,
                            &configured_addrs,
                            initial_wait,
                        )
                        .await
                        {
                            continue;
                        }
                        if any_loopback_port_in_use(&configured_addrs).await {
                            if try_http_admin_shutdown(&dirs.runtime, Some(&opts.admin_addr)).await
                            {
                                tracing::info!(
                                    admin_addr = %opts.admin_addr,
                                    "reclaimed orphaned local zenpie daemon via authenticated HTTP shutdown"
                                );
                                let port_wait = PRE_SPAWN_PORT_WAIT_BUDGET.min(opts.ready_timeout);
                                if wait_for_ports_or_daemon_before_spawn(
                                    &endpoint,
                                    &configured_addrs,
                                    port_wait,
                                )
                                .await
                                {
                                    continue;
                                }
                            } else {
                                let settle_wait =
                                    Duration::from_millis(700).min(opts.ready_timeout);
                                if wait_for_ports_or_daemon_before_spawn(
                                    &endpoint,
                                    &configured_addrs,
                                    settle_wait,
                                )
                                .await
                                {
                                    continue;
                                }
                            }
                            unowned_port_occupied =
                                any_loopback_port_in_use(&configured_addrs).await;
                        }
                    }

                    match spawn(opts, &dirs, &endpoint).await? {
                        SpawnOutcome::Ready(child) => {
                            return Self::finalize_connected(
                                &dirs,
                                &opts.bin,
                                &endpoint,
                                Some(*child),
                                false,
                                upgraded_from,
                                None,
                            )
                            .await;
                        }
                        SpawnOutcome::ExitedEarly(tail) => {
                            let post_probe = probe_ipc_state(&endpoint).await;
                            if !matches!(post_probe, IpcProbe::NotRunning)
                                && attempt + 1 < MAX_START_ATTEMPTS
                            {
                                tracing::warn!(
                                    attempt = attempt + 1,
                                    "zenpie exited early while another local instance was active/draining; retrying"
                                );
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                continue;
                            }
                            if unowned_port_occupied
                                && is_port_conflict_failure(&tail)
                                && matches!(
                                    probe_ipc_state(&legacy_endpoint).await,
                                    IpcProbe::NotRunning
                                )
                            {
                                return Err(DaemonError::NotReady(tail));
                            }
                            if is_transient_spawn_failure(&tail) && attempt + 1 < MAX_START_ATTEMPTS
                            {
                                tracing::warn!(
                                    attempt = attempt + 1,
                                    "zenpie hit transient port/instance conflict during startup; retrying"
                                );
                                tokio::time::sleep(Duration::from_millis(400)).await;
                                continue;
                            }
                            return Err(DaemonError::NotReady(tail));
                        }
                        SpawnOutcome::TimedOut(tail) => {
                            let msg = if tail.trim().is_empty() {
                                "等待 zenpie 就绪超时".to_string()
                            } else {
                                tail
                            };
                            return Err(DaemonError::NotReady(msg));
                        }
                    }
                }
            }
        }

        Err(DaemonError::NotReady(
            "多次重试后仍无法连接或启动本机 zenpie".into(),
        ))
    }

    async fn admin_client(
        dirs: &Dirs,
        endpoint: &Endpoint,
        base: &str,
    ) -> Result<AdminClient, DaemonError> {
        let path = dirs.data.join(ADMIN_KEY_FILE);
        let stored: Option<KeyFile> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(k) = &stored {
            let client =
                AdminClient::new(base, &k.secret).map_err(|e| DaemonError::Api(e.to_string()))?;
            if client.status().await.is_ok() {
                return Ok(client);
            }
        }
        // 缺失或已失效（例如用户在别处撤销了它）：经本机 IPC 重新签发
        let issued = ipc(
            endpoint,
            json!({"cmd": "admin-key.add", "label": "desktop"}),
        )
        .await?;
        let key: KeyFile =
            serde_json::from_value(issued).map_err(|e| DaemonError::Ipc(e.to_string()))?;
        zenpie_x::atomic_write(&path, &serde_json::to_vec(&key).map_err(io)?).map_err(io)?;
        let _ = zenpie_x::dirs::restrict_file(&path);
        AdminClient::new(base, &key.secret).map_err(|e| DaemonError::Api(e.to_string()))
    }

    /// 管理面客户端。
    pub fn admin(&self) -> &AdminClient {
        &self.admin
    }

    /// 推理面基础地址。
    pub fn inference_url(&self) -> &str {
        &self.inference
    }

    /// 是否接管的是已在运行的网关（而不是本次拉起的）。
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// If `start()` automatically drained and replaced a stale-version local daemon, returns the
    /// previous daemon version string.
    pub fn upgraded_from(&self) -> Option<&str> {
        self.upgraded_from.as_deref()
    }

    /// 实例目录。
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    /// 网关是否仍在响应 IPC。
    pub async fn is_running(&self) -> bool {
        matches!(probe_ipc_state(&self.endpoint).await, IpcProbe::Ready(_))
    }

    /// 让网关排空退出并等待 IPC、端口与映像锁释放（OTA 替换前调用）。
    pub async fn stop(self) -> Result<(), DaemonError> {
        self.stop_inner(false).await
    }

    /// Drain the local daemon before OTA binary replacement, succeeding cleanly even if the daemon
    /// was already stopped (e.g. paused from the system tray before clicking "立即重启更新").
    pub async fn stop_for_update(self) -> Result<(), DaemonError> {
        self.stop_inner(true).await
    }

    async fn stop_inner(mut self, allow_already_stopped: bool) -> Result<(), DaemonError> {
        let deadline = DEFAULT_STOP_TIMEOUT;
        let started = tokio::time::Instant::now();
        let prev_status = ipc(&self.endpoint, json!({"cmd": "status"})).await.ok();
        let prev_addrs = prev_status
            .as_ref()
            .map(extract_status_addrs)
            .unwrap_or_default();
        let prev_pid = prev_status.as_ref().and_then(extract_status_pid);

        if prev_status.is_none() {
            if !allow_already_stopped {
                // Preserve explicit IPC error when caller expects a running daemon.
                ipc(&self.endpoint, json!({"cmd": "stop"})).await?;
            }
            if let Some(mut child) = self.child.take()
                && tokio::time::timeout(Duration::from_secs(5), child.wait())
                    .await
                    .is_err()
            {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            wait_for_endpoint_released(
                &self.endpoint,
                &[],
                None,
                Some(&self.bin),
                deadline.saturating_sub(started.elapsed()),
                false,
            )
            .await?;
            return Ok(());
        }

        if let Err(err) = ipc(&self.endpoint, json!({"cmd": "stop"})).await {
            let http_ok = matches!(
                tokio::time::timeout(Duration::from_secs(3), self.admin.shutdown()).await,
                Ok(Ok(_))
            );
            if !http_ok
                && (!allow_already_stopped
                    || ipc(&self.endpoint, json!({"cmd": "status"})).await.is_ok())
            {
                return Err(err);
            }
        }

        let mut waited_for_live_child = false;
        if let Some(mut child) = self.child.take() {
            let child_grace = Duration::from_secs(4).min(deadline);
            let status = match tokio::time::timeout(child_grace, child.wait()).await {
                Ok(Ok(s)) => Some(s),
                Ok(Err(e)) => return Err(DaemonError::Io(e.to_string())),
                Err(_) => {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), self.admin.shutdown()).await;
                    if let Ok(Ok(s)) =
                        tokio::time::timeout(Duration::from_secs(2), child.wait()).await
                    {
                        Some(s)
                    } else {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        None
                    }
                }
            };
            // If another daemon instance (e.g. restarted via system tray) is still serving the IPC
            // endpoint, `self.child` was an already-dead handle; do not exit early or blame its
            // exit status — fall through and wait for the live endpoint to release.
            if !is_ipc_endpoint_still_bound(&self.endpoint).await {
                if let Some(s) = status
                    && !allow_already_stopped
                    && !s.success()
                {
                    return Err(DaemonError::Spawn(format!("zenpie 网关退出码 {s}")));
                }
                waited_for_live_child = true;
            }
        }

        wait_graceful_or_force_terminate(
            &self.endpoint,
            &prev_addrs,
            prev_pid,
            Some(&self.bin),
            deadline.saturating_sub(started.elapsed()),
            waited_for_live_child,
        )
        .await
    }
}
