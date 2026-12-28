mod lifecycle;
mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use deser::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;
use zenpie_x::json::{Value, json};

use self::lifecycle::{
    IpcProbe, StartingWait, any_loopback_port_in_use, collect_loopback_addrs,
    drain_stale_daemon_for_upgrade, ipc, is_ipc_endpoint_still_bound, probe_ipc_state, sleep_ms,
    stop_daemon_on_endpoint, stop_target, try_ws_admin_shutdown, wait_for_endpoint_released,
    wait_for_ports_or_daemon_before_spawn, wait_for_starting_daemon,
    wait_graceful_or_force_terminate,
};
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
use crate::client::AdminClient;

pub const ADMIN_KEY_FILE: &str = "desktop-admin.key";
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(15);
const PRE_SPAWN_PORT_WAIT_BUDGET: Duration = Duration::from_secs(5);
const MAX_START_ATTEMPTS: usize = 6;
static START_LOCKS: OnceLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

#[derive(Debug)]
#[non_exhaustive]
pub enum DaemonError {
    Spawn(String),
    NotReady(String),
    Ipc(String),
    Api(String),
    Io(String),
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(v) => write!(f, "无法启动 zenpie 网关：{v}"),
            Self::NotReady(v) => write!(f, "zenpie 网关未就绪：{v}"),
            Self::Ipc(v) => write!(f, "本机 IPC 失败：{v}"),
            Self::Api(v) => write!(f, "管理 API 失败：{v}"),
            Self::Io(v) => write!(f, "IO 失败：{v}"),
        }
    }
}

impl std::error::Error for DaemonError {}

fn io(e: impl std::fmt::Display) -> DaemonError {
    DaemonError::Io(e.to_string())
}

#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub bin: PathBuf,
    pub home: Option<PathBuf>,
    pub inference_addr: String,
    pub admin_addr: String,
    pub extra_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub ready_timeout: Duration,
    pub kill_on_drop: bool,
    pub expected_version: Option<String>,
}

impl DaemonOptions {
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

fn start_lock_for(ep: &Endpoint) -> Arc<tokio::sync::Mutex<()>> {
    let map = START_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut g = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        g.entry(ep.display())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

fn is_port_conflict(tail: &str) -> bool {
    let l = tail.to_ascii_lowercase();
    [
        "10048",
        "addrinuse",
        "address already in use",
        "only one usage of each socket address",
    ]
    .iter()
    .any(|n| l.contains(n))
        || tail.contains("只允许使用一次")
}

fn is_transient_spawn_failure(tail: &str) -> bool {
    [
        "已有 zenpie 网关实例",
        "已有 zenpied 网关实例",
        "正在启动中",
        "正在排空停止",
    ]
    .iter()
    .any(|n| tail.contains(n))
        || is_port_conflict(tail)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    id: String,
    secret: String,
}

fn dirs_of(home: Option<&Path>) -> Result<Dirs, DaemonError> {
    home.map_or_else(|| Dirs::resolve(None).map_err(io), |h| Ok(Dirs::under(h)))
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn open_boot_log(logs_dir: &Path) -> Result<(PathBuf, std::fs::File), DaemonError> {
    std::fs::create_dir_all(logs_dir).map_err(io)?;
    let p = logs_dir.join("zenpie-boot.log");
    std::fs::write(&p, b"").map_err(io)?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .map_err(io)?;
    Ok((p, f))
}

fn drain_stdout(mut lines: tokio::io::Lines<BufReader<ChildStdout>>) {
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
}

enum SpawnOutcome {
    Ready(Box<Child>),
    ExitedEarly(String),
    TimedOut(String),
}

async fn spawn(
    opts: &DaemonOptions,
    dirs: &Dirs,
    ep: &Endpoint,
) -> Result<SpawnOutcome, DaemonError> {
    let (log_path, log) = open_boot_log(&dirs.logs)?;
    let mut cmd = Command::new(&opts.bin);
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
    let mut lines = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| DaemonError::Spawn("拿不到 stdout".into()))?,
    )
    .lines();
    let ready = tokio::time::timeout(opts.ready_timeout, async {
        while let Ok(Some(line)) = lines.next_line().await {
            if zenpie_x::json::from_str::<Value>(&line).is_ok_and(|v| v["event"] == "ready") {
                return true;
            }
        }
        false
    })
    .await;
    match ready {
        Ok(true) => {
            drain_stdout(lines);
            Ok(SpawnOutcome::Ready(Box::new(child)))
        }
        Ok(false) => {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Ok(SpawnOutcome::ExitedEarly(log_tail(&log_path)))
        }
        Err(_) => {
            if matches!(probe_ipc_state(ep).await, IpcProbe::Ready(_)) {
                drain_stdout(lines);
                return Ok(SpawnOutcome::Ready(Box::new(child)));
            }
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Ok(SpawnOutcome::TimedOut(log_tail(&log_path)))
        }
    }
}

async fn handle_legacy(legacy: &Endpoint, dirs: &Dirs, bin: &Path) -> Result<bool, DaemonError> {
    match probe_ipc_state(legacy).await {
        IpcProbe::Ready(st) => {
            tracing::info!(legacy_version = ?st.get("version").and_then(zenpie_x::json::Value::as_str).and_then(normalize_version), endpoint = %legacy.display(), "legacy zenpied IPC daemon detected; draining before spawning updated zenpie");
            drain_stale_daemon_for_upgrade(
                legacy,
                &st,
                &dirs.runtime,
                &dirs.data,
                bin,
                DEFAULT_STOP_TIMEOUT,
            )
            .await?;
            Ok(true)
        }
        IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
            let _ = stop_daemon_on_endpoint(legacy, &dirs.runtime, Some(bin), DEFAULT_STOP_TIMEOUT)
                .await;
            Ok(true)
        }
        IpcProbe::NotRunning => {
            legacy.cleanup_stale_socket().await;
            Ok(false)
        }
    }
}

async fn wait_draining(
    ep: &Endpoint,
    addrs: &[std::net::SocketAddr],
    bin: &Path,
    ready_timeout: Duration,
) {
    let budget = DEFAULT_STOP_TIMEOUT.min(ready_timeout.max(Duration::from_secs(5)));
    let started = tokio::time::Instant::now();
    while started.elapsed() < budget {
        match probe_ipc_state(ep).await {
            IpcProbe::Ready(_) => break,
            IpcProbe::NotRunning => {
                let _ = wait_for_endpoint_released(
                    ep,
                    addrs,
                    None,
                    Some(bin),
                    budget.saturating_sub(started.elapsed()),
                    false,
                )
                .await;
                break;
            }
            IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => sleep_ms(120).await,
        }
    }
}

async fn reclaim_ports(
    ep: &Endpoint,
    run_dir: &Path,
    admin_addr: &str,
    addrs: &[std::net::SocketAddr],
    timeout: Duration,
) -> Option<bool> {
    if !any_loopback_port_in_use(addrs).await {
        return Some(false);
    }
    if wait_for_ports_or_daemon_before_spawn(ep, addrs, Duration::from_millis(800).min(timeout))
        .await
    {
        return None;
    }
    if !any_loopback_port_in_use(addrs).await {
        return Some(false);
    }
    let budget = if try_ws_admin_shutdown(run_dir, Some(admin_addr)).await {
        tracing::info!(admin_addr = %admin_addr, "reclaimed orphaned local zenpie daemon via authenticated WS shutdown");
        PRE_SPAWN_PORT_WAIT_BUDGET
    } else {
        Duration::from_millis(700)
    };
    if wait_for_ports_or_daemon_before_spawn(ep, addrs, budget.min(timeout)).await {
        return None;
    }
    Some(any_loopback_port_in_use(addrs).await)
}

#[derive(Debug)]
pub struct DaemonCtl {
    dirs: Dirs,
    bin: PathBuf,
    endpoint: Endpoint,
    child: Option<Child>,
    admin: AdminClient,
    inference: String,
    attached: bool,
}

impl DaemonCtl {
    pub fn current_binary() -> Option<PathBuf> {
        let exe = zenpie_x::ota::resolve_main_app_exe(&std::env::current_exe().ok()?);
        exe.is_file().then_some(exe)
    }

    async fn finalize_connected(
        dirs: &Dirs,
        bin: &Path,
        ep: &Endpoint,
        child: Option<Child>,
        attached: bool,
        initial: Option<Value>,
    ) -> Result<Self, DaemonError> {
        let status = match initial {
            Some(s) => s,
            None => {
                let started = tokio::time::Instant::now();
                loop {
                    match probe_ipc_state(ep).await {
                        IpcProbe::Ready(s) => break s,
                        IpcProbe::Starting if started.elapsed() < Duration::from_secs(3) => {
                            sleep_ms(50).await
                        }
                        _ => break ipc(ep, json!({"cmd": "status"})).await?,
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
        let (admin_base, inference) = (
            format!("http://{}", addr("admin_addr")?),
            format!("http://{}", addr("inference_addr")?),
        );
        let admin = Self::admin_client(dirs, ep, &admin_base).await?;
        Ok(Self {
            dirs: dirs.clone(),
            bin: bin.to_path_buf(),
            endpoint: ep.clone(),
            child,
            admin,
            inference,
            attached,
        })
    }

    pub async fn start(opts: &DaemonOptions) -> Result<Self, DaemonError> {
        let dirs = dirs_of(opts.home.as_deref())?;
        let (ep, legacy) = (
            Endpoint::for_runtime(&dirs.runtime),
            Endpoint::for_legacy_runtime(&dirs.runtime),
        );
        let lock = start_lock_for(&ep);
        let _serial = lock.lock().await;
        let addrs =
            collect_loopback_addrs([opts.inference_addr.as_str(), opts.admin_addr.as_str()]);

        for attempt in 0..MAX_START_ATTEMPTS {
            let can_retry = attempt + 1 < MAX_START_ATTEMPTS;
            match probe_ipc_state(&ep).await {
                IpcProbe::Ready(status) => {
                    match evaluate_version_alignment(
                        &ep,
                        &status,
                        opts.expected_version.as_deref(),
                        &opts.bin,
                    )
                    .await
                    {
                        VersionAlignmentDecision::RestartToUpgrade { running, expected } => {
                            mark_upgrade_attempted(&ep, &expected);
                            tracing::info!(running_version = %running, expected_version = %expected, bin = %opts.bin.display(), "local zenpie version mismatch detected; draining stale daemon and spawning updated binary");
                            drain_stale_daemon_for_upgrade(
                                &ep,
                                &status,
                                &dirs.runtime,
                                &dirs.data,
                                &opts.bin,
                                DEFAULT_STOP_TIMEOUT,
                            )
                            .await?;
                            continue;
                        }
                        VersionAlignmentDecision::SkipCheck
                        | VersionAlignmentDecision::AttachMatches => {}
                        other => {
                            tracing::warn!(decision = ?other, bin = %opts.bin.display(), "attaching to running local zenpie without auto-restart")
                        }
                    }
                    match Self::finalize_connected(&dirs, &opts.bin, &ep, None, true, Some(status))
                        .await
                    {
                        Ok(ctl) => return Ok(ctl),
                        Err(err)
                            if can_retry
                                && !matches!(probe_ipc_state(&ep).await, IpcProbe::Ready(_)) =>
                        {
                            tracing::warn!(
                                attempt = attempt + 1,
                                "attached zenpie exited mid-handshake; retrying startup: {err}"
                            );
                            sleep_ms(150).await;
                        }
                        Err(err) => return Err(err),
                    }
                }
                IpcProbe::Starting => {
                    tracing::info!(endpoint = %ep.display(), "local zenpie is already booting; waiting for ready state");
                    if matches!(
                        wait_for_starting_daemon(&ep, opts.ready_timeout).await,
                        StartingWait::TimedOut
                    ) {
                        return Err(DaemonError::NotReady("等待已有 zenpie 启动超时".into()));
                    }
                }
                IpcProbe::Stopping | IpcProbe::Busy => {
                    tracing::info!(endpoint = %ep.display(), "previous local zenpie is still draining; waiting for release before startup");
                    wait_draining(&ep, &addrs, &opts.bin, opts.ready_timeout).await;
                }
                IpcProbe::NotRunning => {
                    if handle_legacy(&legacy, &dirs, &opts.bin).await? {
                        continue;
                    }
                    let Some(unowned) = reclaim_ports(
                        &ep,
                        &dirs.runtime,
                        &opts.admin_addr,
                        &addrs,
                        opts.ready_timeout,
                    )
                    .await
                    else {
                        continue;
                    };
                    match spawn(opts, &dirs, &ep).await? {
                        SpawnOutcome::Ready(child) => {
                            return Self::finalize_connected(
                                &dirs,
                                &opts.bin,
                                &ep,
                                Some(*child),
                                false,
                                None,
                            )
                            .await;
                        }
                        SpawnOutcome::ExitedEarly(tail) => {
                            if can_retry
                                && !matches!(probe_ipc_state(&ep).await, IpcProbe::NotRunning)
                            {
                                tracing::warn!(
                                    attempt = attempt + 1,
                                    "zenpie exited early while another local instance was active/draining; retrying"
                                );
                                sleep_ms(150).await;
                                continue;
                            }
                            if unowned
                                && is_port_conflict(&tail)
                                && matches!(probe_ipc_state(&legacy).await, IpcProbe::NotRunning)
                            {
                                return Err(DaemonError::NotReady(tail));
                            }
                            if can_retry && is_transient_spawn_failure(&tail) {
                                tracing::warn!(
                                    attempt = attempt + 1,
                                    "zenpie hit transient port/instance conflict during startup; retrying"
                                );
                                sleep_ms(400).await;
                                continue;
                            }
                            return Err(DaemonError::NotReady(tail));
                        }
                        SpawnOutcome::TimedOut(tail) => {
                            return Err(DaemonError::NotReady(if tail.trim().is_empty() {
                                "等待 zenpie 就绪超时".into()
                            } else {
                                tail
                            }));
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
        ep: &Endpoint,
        base: &str,
    ) -> Result<AdminClient, DaemonError> {
        let path = dirs.data.join(ADMIN_KEY_FILE);
        if let Some(k) = std::fs::read(&path)
            .ok()
            .and_then(|b| zenpie_x::json::from_slice::<KeyFile>(&b).ok())
        {
            let client =
                AdminClient::new(base, &k.secret).map_err(|e| DaemonError::Api(e.to_string()))?;
            if client.status().await.is_ok() {
                return Ok(client);
            }
        }
        let issued = ipc(ep, json!({"cmd": "admin-key.add", "label": "desktop"})).await?;
        let key: KeyFile =
            zenpie_x::json::from_value(issued).map_err(|e| DaemonError::Ipc(e.to_string()))?;
        zenpie_x::atomic_write(&path, &zenpie_x::json::to_vec(&key).map_err(io)?).map_err(io)?;
        let _ = zenpie_x::dirs::restrict_file(&path);
        AdminClient::new(base, &key.secret).map_err(|e| DaemonError::Api(e.to_string()))
    }

    pub fn admin(&self) -> &AdminClient {
        &self.admin
    }
    pub fn inference_url(&self) -> &str {
        &self.inference
    }
    pub fn attached(&self) -> bool {
        self.attached
    }
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }
    pub async fn stop(mut self) -> Result<(), DaemonError> {
        let (deadline, started) = (DEFAULT_STOP_TIMEOUT, tokio::time::Instant::now());
        let prev = ipc(&self.endpoint, json!({"cmd": "status"})).await.ok();
        let (prev_addrs, prev_pid, _) = prev.as_ref().map(stop_target).unwrap_or_default();
        if prev.is_none() {
            let stop_res = ipc(&self.endpoint, json!({"cmd": "stop"})).await;
            if let Some(mut c) = self.child.take()
                && (stop_res.is_err()
                    || tokio::time::timeout(Duration::from_secs(5), c.wait())
                        .await
                        .is_err())
            {
                let _ = c.start_kill();
                let _ = c.wait().await;
            }
            stop_res?;
            return wait_for_endpoint_released(
                &self.endpoint,
                &[],
                None,
                Some(&self.bin),
                deadline.saturating_sub(started.elapsed()),
                false,
            )
            .await;
        }
        let mut stop_err: Option<DaemonError> = None;
        if let Err(err) = ipc(&self.endpoint, json!({"cmd": "stop"})).await {
            let http_ok = matches!(
                tokio::time::timeout(Duration::from_secs(3), self.admin.shutdown()).await,
                Ok(Ok(_))
            );
            if !http_ok {
                stop_err = Some(err);
            }
        }
        let mut waited_child = false;
        if let Some(mut c) = self.child.take() {
            let st = if stop_err.is_some() {
                let _ = c.start_kill();
                let _ = c.wait().await;
                None
            } else {
                match tokio::time::timeout(Duration::from_secs(4).min(deadline), c.wait()).await {
                    Ok(Ok(s)) => Some(s),
                    Ok(Err(e)) => return Err(io(e)),
                    Err(_) => {
                        let _ = tokio::time::timeout(Duration::from_secs(2), self.admin.shutdown())
                            .await;
                        if let Ok(Ok(s)) =
                            tokio::time::timeout(Duration::from_secs(2), c.wait()).await
                        {
                            Some(s)
                        } else {
                            let _ = c.start_kill();
                            let _ = c.wait().await;
                            None
                        }
                    }
                }
            };
            if !is_ipc_endpoint_still_bound(&self.endpoint).await {
                if stop_err.is_none()
                    && let Some(s) = st
                    && !s.success()
                {
                    return Err(DaemonError::Spawn(format!("zenpie 网关退出码 {s}")));
                }
                waited_child = true;
            }
        }
        if stop_err.is_some()
            && !waited_child
            && let Some(pid) = prev_pid
        {
            let _ =
                tokio::task::spawn_blocking(move || zenpie_x::process::force_terminate_pid(pid))
                    .await;
        }
        wait_graceful_or_force_terminate(
            &self.endpoint,
            &prev_addrs,
            prev_pid,
            Some(&self.bin),
            deadline.saturating_sub(started.elapsed()),
            waited_child,
        )
        .await
    }
}
