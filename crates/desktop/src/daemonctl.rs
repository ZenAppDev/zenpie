//! `daemonctl`：桌面端托管本机 `zenpied`（01-architecture.md §2.1、04-cicd-ota.md §5.5）。
//!
//! ```text
//! start() ──IPC status──▶ 已在运行：核对版本
//!            │              ├─ 版本一致：接管（不另起进程）
//!            │              └─ 版本不一致且磁盘新二进制匹配期望版本：排空旧进程 → 等端口释放 → 拉起新版本
//!            └─ 未运行：spawn `zenpied serve`，读 `{"event":"ready"}` 行等待就绪
//!                 │
//!                 ▼
//!   管理 Key：`<data>/desktop-admin.key` 仍有效则复用；缺失或失效时经本机 IPC 签发
//!   （IPC 只有同一用户能连，是本机信任根；桌面端从不需要用户手抄管理 Key）
//! stop() ──IPC stop──▶ 网关排空退出并等待 IPC、端口与映像锁释放（OTA 替换前必须先调用）
//! ```
//!
//! 纯 Rust、无 GUI 依赖，可在 e2e 中无头驱动。

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use zenpie_client::AdminClient;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

/// 桌面端管理 Key 文件（`<data>` 下，权限 0600）。
pub const ADMIN_KEY_FILE: &str = "desktop-admin.key";

/// Default timeout when waiting for a local `zenpied` daemon to drain and release IPC/ports.
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout for probing the on-disk `zenpied --version` binary before attempting auto-upgrade.
const BINARY_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounded wait for Windows to unmap an exiting attached `zenpied.exe` image after IPC/ports close.
const WINDOWS_IMAGE_UNMAP_BUDGET: Duration = Duration::from_secs(3);

/// Settle delay for an attached daemon to finish `flush_on_shutdown()` and `clean_shutdown()`.
const ATTACHED_EXIT_SETTLE: Duration = Duration::from_millis(200);

/// Session-scoped guard preventing infinite auto-upgrade restart loops for the same
/// `(ipc_endpoint, expected_version)` pair.
static UPGRADE_ATTEMPTS: OnceLock<Mutex<BTreeSet<(String, String)>>> = OnceLock::new();

/// daemonctl 失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DaemonError {
    /// 无法启动 `zenpied`。
    #[error("无法启动 zenpied：{0}")]
    Spawn(String),
    /// `zenpied` 未在时限内就绪。
    #[error("zenpied 未就绪：{0}")]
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
    /// `zenpied` 可执行文件。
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
    /// Expected version of the local managed `zenpied` (defaults to the desktop crate version).
    ///
    /// When attaching to an already-running local `zenpied` whose reported version differs,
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
            ready_timeout: Duration::from_secs(20),
            kill_on_drop: false,
            expected_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }
    }
}

/// Decision for attaching to an already-running local `zenpied` when checking version alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionAlignmentDecision {
    /// Skip version check (no expected version configured or daemon did not report a version).
    SkipCheck,
    /// Running local daemon already matches the expected desktop version; attach normally.
    AttachMatches,
    /// Running version differs, and the on-disk `zenpied` binary matches `expected_version`
    /// (and no auto-upgrade restart has been attempted for this endpoint/version in this session).
    RestartToUpgrade {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Target version verified on disk and expected by desktop.
        expected: String,
    },
    /// Running version differs, but the on-disk `zenpied` binary is missing, unreadable, or does
    /// not match `expected_version`; attach instead of entering a futile restart loop.
    AttachBinaryMismatch {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Version expected by desktop.
        expected: String,
        /// Version reported by the on-disk `zenpied` binary, if probed successfully.
        binary: Option<String>,
    },
    /// Running version still differs after an auto-upgrade restart was already attempted in
    /// this session; attach to prevent an infinite restart loop.
    AttachLoopGuardTriggered {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Version expected by desktop.
        expected: String,
    },
}

/// Outcome of pre-startup local daemon version alignment (`align_running_daemon_version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlignOutcome {
    /// No local `zenpied` is currently listening on IPC.
    NotRunning,
    /// Running local `zenpied` already matches `expected_version` (or version check was skipped).
    UpToDate,
    /// Stale local `zenpied` was detected and cleanly stopped so desktop can spawn the new binary.
    DrainedStale {
        /// Old version reported by the stopped daemon.
        from_version: String,
        /// New version verified on disk and expected by desktop.
        to_version: String,
    },
    /// Mismatch detected, but auto-restart was skipped (binary mismatch or loop guard).
    Skipped(VersionAlignmentDecision),
}

/// Normalize a version string for equality comparison (`" v0.4.4 "` -> `"0.4.4"`).
pub fn normalize_version(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

/// Parse a daemon version from `zenpied --version` (`"zenpied 0.4.4"`) or `zenpied version --json`.
pub fn parse_daemon_version_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(ver) = val.get("version").and_then(Value::as_str)
        && let Some(norm) = normalize_version(ver)
    {
        return Some(norm.to_string());
    }
    let first_line = trimmed.lines().find(|l| !l.trim().is_empty())?.trim();
    let tokens: Vec<&str> = first_line.split_whitespace().collect();
    let looks_like_version = |tok: &str| {
        normalize_version(tok).is_some_and(|v| {
            v.as_bytes().first().is_some_and(u8::is_ascii_digit) && v.contains('.')
        })
    };
    let candidate = match tokens.as_slice() {
        [single] => Some(*single),
        [first, second, ..] if first.eq_ignore_ascii_case("zenpied") => Some(*second),
        many => many
            .iter()
            .rev()
            .copied()
            .find(|tok| looks_like_version(tok)),
    }?;
    let norm = normalize_version(candidate)?;
    if norm.as_bytes().first().is_some_and(u8::is_ascii_digit) && norm.contains('.') {
        Some(norm.to_string())
    } else {
        None
    }
}

/// Pure decision function for local `zenpied` version alignment on startup / attach.
pub fn decide_version_alignment(
    running_version: Option<&str>,
    expected_version: Option<&str>,
    binary_version: Option<&str>,
    already_attempted_in_session: bool,
) -> VersionAlignmentDecision {
    let (Some(running), Some(expected)) = (
        running_version.and_then(normalize_version),
        expected_version.and_then(normalize_version),
    ) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if running == expected {
        return VersionAlignmentDecision::AttachMatches;
    }
    if already_attempted_in_session {
        return VersionAlignmentDecision::AttachLoopGuardTriggered {
            running: running.to_string(),
            expected: expected.to_string(),
        };
    }
    let bin_norm = binary_version.and_then(normalize_version);
    if bin_norm == Some(expected) {
        VersionAlignmentDecision::RestartToUpgrade {
            running: running.to_string(),
            expected: expected.to_string(),
        }
    } else {
        VersionAlignmentDecision::AttachBinaryMismatch {
            running: running.to_string(),
            expected: expected.to_string(),
            binary: bin_norm.map(str::to_string),
        }
    }
}

fn upgrade_attempt_key(endpoint: &Endpoint, expected_version: &str) -> (String, String) {
    (
        endpoint.display(),
        normalize_version(expected_version)
            .unwrap_or(expected_version)
            .to_string(),
    )
}

fn has_attempted_upgrade(endpoint: &Endpoint, expected_version: &str) -> bool {
    let set = UPGRADE_ATTEMPTS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let key = upgrade_attempt_key(endpoint, expected_version);
    set.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&key)
}

fn mark_upgrade_attempted(endpoint: &Endpoint, expected_version: &str) {
    let set = UPGRADE_ATTEMPTS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let key = upgrade_attempt_key(endpoint, expected_version);
    set.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key);
}

/// Probe the version reported by a local `zenpied` binary on disk via `<bin> --version`.
///
/// Uses `CREATE_NO_WINDOW` on Windows so GUI desktop processes never flash a console window.
pub async fn probe_binary_version(bin: &Path) -> Option<String> {
    if !bin.is_file() {
        return None;
    }
    let mut cmd = Command::new(bin);
    zenpie_x::process::configure_tokio_no_window(&mut cmd);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(BINARY_VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_daemon_version_output(&String::from_utf8_lossy(&output.stdout))
}

/// Check whether `path` is currently sharing/lock-held by a running executable image on Windows.
///
/// Opening a mapped `.exe` with write access fails with `ERROR_SHARING_VIOLATION (32)` /
/// `ERROR_LOCK_VIOLATION (33)` while the process is alive, and succeeds immediately once the OS
/// unmaps the image without modifying file contents. Read-only / ACL denials (`ERROR_ACCESS_DENIED`,
/// code 5) intentionally return `false` so non-writable paths never stall shutdown waits.
pub fn is_windows_image_locked(path: &Path) -> bool {
    #[cfg(windows)]
    {
        if !path.is_file() {
            return false;
        }
        match std::fs::OpenOptions::new().write(true).open(path) {
            Ok(_) => false,
            Err(e) => matches!(e.raw_os_error(), Some(32) | Some(33)),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn extract_status_addrs(status: &Value) -> Vec<SocketAddr> {
    let mut addrs = Vec::with_capacity(2);
    for key in ["inference_addr", "admin_addr"] {
        if let Some(raw) = status.get(key).and_then(Value::as_str)
            && let Ok(addr) = raw.trim().parse::<SocketAddr>()
            && addr.ip().is_loopback()
            && addr.port() != 0
            && !addrs.contains(&addr)
        {
            addrs.push(addr);
        }
    }
    addrs
}

async fn is_loopback_port_in_use(addr: SocketAddr) -> bool {
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return false;
    }
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            drop(listener);
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => true,
        Err(_) => false,
    }
}

async fn is_ipc_endpoint_still_bound(endpoint: &Endpoint) -> bool {
    if ipc(endpoint, json!({"cmd": "status"})).await.is_ok() {
        return true;
    }
    #[cfg(windows)]
    {
        // On Windows, `IpcServer::bind` uses `first_pipe_instance(true)` so it returns `AddrInUse`
        // until every pipe handle owned by the exiting `zenpied` process is closed by the kernel.
        match zenpie_x::ipc::IpcServer::bind(endpoint).await {
            Ok(server) => {
                drop(server);
                false
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => true,
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Wait until a stopping local `zenpied` has closed its IPC endpoint, released its loopback TCP
/// ports, and (for attached daemons) settled / unmapped its Windows executable image.
async fn wait_for_endpoint_released(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    let started = tokio::time::Instant::now();
    loop {
        let ipc_busy = is_ipc_endpoint_still_bound(endpoint).await;
        let mut port_busy = false;
        if !ipc_busy {
            for addr in prev_addrs {
                if is_loopback_port_in_use(*addr).await {
                    port_busy = true;
                    break;
                }
            }
        }
        if !ipc_busy && !port_busy {
            break;
        }
        if started.elapsed() >= deadline {
            return Err(DaemonError::NotReady("排空超时".into()));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // If `Child::wait()` already confirmed the exact process exited, its image and data flushes
    // are already complete. Otherwise (attached daemon or stale child handle), wait boundedly for
    // Windows image unmap and/or a brief shutdown flush settle.
    if !waited_for_live_child {
        let mut observed_unmap = false;
        if let Some(bin) = bin_path
            && is_windows_image_locked(bin)
        {
            let unmap_started = tokio::time::Instant::now();
            let remaining = deadline.saturating_sub(started.elapsed());
            let budget = remaining.min(WINDOWS_IMAGE_UNMAP_BUDGET);
            while is_windows_image_locked(bin) && unmap_started.elapsed() < budget {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            observed_unmap = !is_windows_image_locked(bin);
        }
        if !observed_unmap {
            let remaining = deadline.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                tokio::time::sleep(ATTACHED_EXIT_SETTLE.min(remaining)).await;
            }
        }
    }

    Ok(())
}

/// Gracefully stop any local `zenpied` listening on `runtime_dir`'s IPC endpoint and wait until
/// IPC, loopback TCP ports, and (boundedly on Windows) executable image lock are released.
///
/// Returns `Ok(true)` if a running daemon was stopped, or `Ok(false)` if none was listening.
pub async fn stop_running_daemon(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let endpoint = Endpoint::for_runtime(runtime_dir);
    let Ok(status) = ipc(&endpoint, json!({"cmd": "status"})).await else {
        // Even if IPC already dropped (e.g. daemon is mid-exit), briefly wait for Windows image
        // unmap if a target binary path was supplied.
        if let Some(bin) = bin_path
            && is_windows_image_locked(bin)
        {
            let unmap_started = tokio::time::Instant::now();
            let budget = deadline.min(WINDOWS_IMAGE_UNMAP_BUDGET);
            while is_windows_image_locked(bin) && unmap_started.elapsed() < budget {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        return Ok(false);
    };
    let prev_addrs = extract_status_addrs(&status);
    if let Err(err) = ipc(&endpoint, json!({"cmd": "stop"})).await
        && ipc(&endpoint, json!({"cmd": "status"})).await.is_ok()
    {
        return Err(err);
    }
    wait_for_endpoint_released(&endpoint, &prev_addrs, bin_path, deadline, false).await?;
    Ok(true)
}

/// Blocking wrapper around [`stop_running_daemon`] for synchronous startup/quit/install hooks.
pub fn stop_local_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)?;
    rt.block_on(stop_running_daemon(runtime_dir, bin_path, deadline))
}

async fn evaluate_version_alignment(
    endpoint: &Endpoint,
    running_status: &Value,
    expected_version: Option<&str>,
    bin: &Path,
) -> VersionAlignmentDecision {
    let running_ver = running_status.get("version").and_then(Value::as_str);
    let Some(expected) = expected_version.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    let Some(running) = running_ver.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if running == expected {
        return VersionAlignmentDecision::AttachMatches;
    }
    let already_attempted = has_attempted_upgrade(endpoint, expected);
    if already_attempted {
        return decide_version_alignment(Some(running), Some(expected), None, true);
    }
    let bin_ver = probe_binary_version(bin).await;
    decide_version_alignment(Some(running), Some(expected), bin_ver.as_deref(), false)
}

/// Inspect any currently running local `zenpied` for `dirs` and, if its version differs from
/// `expected_version` while `bin` on disk matches `expected_version`, cleanly drain the stale
/// daemon and clean up unlocked `.zenpie-previous*` backups before desktop spawns the new version.
///
/// Only touches the local managed daemon via local IPC — never contacts remote federated nodes.
pub async fn align_running_daemon_version(
    dirs: &Dirs,
    bin: &Path,
    expected_version: &str,
    deadline: Duration,
) -> Result<AlignOutcome, DaemonError> {
    let endpoint = Endpoint::for_runtime(&dirs.runtime);
    let Ok(running_status) = ipc(&endpoint, json!({"cmd": "status"})).await else {
        return Ok(AlignOutcome::NotRunning);
    };
    match evaluate_version_alignment(&endpoint, &running_status, Some(expected_version), bin).await
    {
        VersionAlignmentDecision::SkipCheck | VersionAlignmentDecision::AttachMatches => {
            Ok(AlignOutcome::UpToDate)
        }
        VersionAlignmentDecision::RestartToUpgrade { running, expected } => {
            mark_upgrade_attempted(&endpoint, &expected);
            tracing::info!(
                running_version = %running,
                expected_version = %expected,
                bin = %bin.display(),
                "detected stale local zenpied on startup; draining so desktop spawns updated version"
            );
            let prev_addrs = extract_status_addrs(&running_status);
            if let Err(err) = ipc(&endpoint, json!({"cmd": "stop"})).await
                && ipc(&endpoint, json!({"cmd": "status"})).await.is_ok()
            {
                return Err(err);
            }
            wait_for_endpoint_released(&endpoint, &prev_addrs, Some(bin), deadline, false).await?;
            zenpie_x::ota::cleanup_previous_binaries(
                &dirs.data,
                std::slice::from_ref(&bin.to_path_buf()),
            );
            Ok(AlignOutcome::DrainedStale {
                from_version: running,
                to_version: expected,
            })
        }
        other => {
            tracing::warn!(
                decision = ?other,
                bin = %bin.display(),
                "skipping automatic local zenpied restart"
            );
            Ok(AlignOutcome::Skipped(other))
        }
    }
}

/// Blocking wrapper around [`align_running_daemon_version`] for `main.rs` startup alignment.
pub fn align_running_daemon_version_blocking(
    dirs: &Dirs,
    bin: &Path,
    expected_version: &str,
    deadline: Duration,
) -> Result<AlignOutcome, DaemonError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)?;
    rt.block_on(align_running_daemon_version(
        dirs,
        bin,
        expected_version,
        deadline,
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    id: String,
    secret: String,
}

fn dirs_of(home: Option<&Path>) -> Result<Dirs, DaemonError> {
    match home {
        Some(h) => Ok(Dirs::under(h)),
        None => {
            let dirs = Dirs::resolve(None).map_err(io)?;
            let _ = dirs.migrate_legacy_if_needed(None);
            Ok(dirs)
        }
    }
}

async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    let bytes = serde_json::to_vec(&req).map_err(io)?;
    let raw = zenpie_x::ipc::call(endpoint, &bytes)
        .await
        .map_err(|e| DaemonError::Ipc(format!("{}：{e}", endpoint.display())))?;
    let v: Value = serde_json::from_slice(&raw).map_err(|e| DaemonError::Ipc(e.to_string()))?;
    match (v.get("ok"), v.get("err")) {
        (Some(ok), _) => Ok(ok.clone()),
        (_, Some(e)) => Err(DaemonError::Ipc(
            e.as_str().unwrap_or("未知错误").to_string(),
        )),
        _ => Err(DaemonError::Ipc("响应格式错误".into())),
    }
}

fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn open_boot_log(logs_dir: &Path) -> Result<(PathBuf, std::fs::File), DaemonError> {
    std::fs::create_dir_all(logs_dir).map_err(io)?;
    let log_path = logs_dir.join("zenpied-boot.log");
    // 每次拉起守护进程时截断 pre-tracing 引导日志，避免长期运行无限增长
    // （运行期诊断日志已由 zenpied 写入按日滚动的 `zenpied-runtime.YYYY-MM-DD.log`）。
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
        .map_err(io)?;
    Ok((log_path, log))
}

async fn spawn(opts: &DaemonOptions, dirs: &Dirs) -> Result<Child, DaemonError> {
    let (log_path, log) = open_boot_log(&dirs.logs)?;
    let mut cmd = Command::new(&opts.bin);
    // Windows 上桌面端为 GUI 子系统，拉起控制台形态的 zenpied 必须带 CREATE_NO_WINDOW，
    // 否则系统会弹出常驻黑色控制台窗口（01-architecture.md §2.2）。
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
    // 桌面端经 IPC 自行签发管理 Key，不吃环境里的引导 Key
    .env_remove("ZENPIE_ADMIN_KEY")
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
    if ready == Ok(true) {
        // 继续读走 stdout，避免管道写满阻塞网关
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok(child)
    } else {
        let _ = child.start_kill();
        Err(DaemonError::NotReady(log_tail(&log_path)))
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
    /// 与当前可执行文件同目录的 `zenpied`（桌面套件同版本双二进制，04 §4）。
    pub fn sibling_binary() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let p = exe
            .parent()?
            .join(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
        p.is_file().then_some(p)
    }

    /// 某个实例的网关是否在运行（经 IPC 探测）。
    pub async fn probe(home: Option<&Path>) -> bool {
        match dirs_of(home) {
            Ok(d) => ipc(&Endpoint::for_runtime(&d.runtime), json!({"cmd": "status"}))
                .await
                .is_ok(),
            Err(_) => false,
        }
    }

    /// 接管运行中的网关，或拉起一个新的；随后确保桌面端持有有效的管理 Key。
    ///
    /// 若接管到的本机 `zenpied` 版本与 `opts.expected_version` 不一致（例如 OTA 后旧进程仍驻留），
    /// 且磁盘上的 `opts.bin` 经 `--version` 确认匹配期望版本，则自动排空旧进程、等待端口释放并拉起新版本。
    pub async fn start(opts: &DaemonOptions) -> Result<Self, DaemonError> {
        let dirs = dirs_of(opts.home.as_deref())?;
        let endpoint = Endpoint::for_runtime(&dirs.runtime);
        let (child, attached, upgraded_from) = match ipc(&endpoint, json!({"cmd": "status"})).await
        {
            Ok(running_status) => {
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
                            "local zenpied version mismatch detected; draining stale daemon and spawning updated binary"
                        );
                        let prev_addrs = extract_status_addrs(&running_status);
                        if let Err(err) = ipc(&endpoint, json!({"cmd": "stop"})).await
                            && ipc(&endpoint, json!({"cmd": "status"})).await.is_ok()
                        {
                            return Err(err);
                        }
                        wait_for_endpoint_released(
                            &endpoint,
                            &prev_addrs,
                            Some(&opts.bin),
                            DEFAULT_STOP_TIMEOUT,
                            false,
                        )
                        .await?;
                        zenpie_x::ota::cleanup_previous_binaries(
                            &dirs.data,
                            std::slice::from_ref(&opts.bin),
                        );
                        (Some(spawn(opts, &dirs).await?), false, Some(running))
                    }
                    VersionAlignmentDecision::SkipCheck
                    | VersionAlignmentDecision::AttachMatches => (None, true, None),
                    other => {
                        tracing::warn!(
                            decision = ?other,
                            bin = %opts.bin.display(),
                            "attaching to running local zenpied without auto-restart"
                        );
                        (None, true, None)
                    }
                }
            }
            Err(_) => (Some(spawn(opts, &dirs).await?), false, None),
        };
        let status = ipc(&endpoint, json!({"cmd": "status"})).await?;
        let addr = |k: &str| {
            status[k]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| DaemonError::Ipc(format!("status 缺少 {k}")))
        };
        let admin_base = format!("http://{}", addr("admin_addr")?);
        let inference = format!("http://{}", addr("inference_addr")?);
        let admin = Self::admin_client(&dirs, &endpoint, &admin_base).await?;
        Ok(Self {
            dirs,
            bin: opts.bin.clone(),
            endpoint,
            child,
            admin,
            inference,
            attached,
            upgraded_from,
        })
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
        ipc(&self.endpoint, json!({"cmd": "status"})).await.is_ok()
    }

    /// 让网关排空退出并等待 IPC、端口与映像锁释放（OTA 双二进制替换前调用）。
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
                Some(&self.bin),
                deadline.saturating_sub(started.elapsed()),
                false,
            )
            .await?;
            return Ok(());
        }

        if let Err(err) = ipc(&self.endpoint, json!({"cmd": "stop"})).await
            && (!allow_already_stopped
                || ipc(&self.endpoint, json!({"cmd": "status"})).await.is_ok())
        {
            return Err(err);
        }

        let mut waited_for_live_child = false;
        if let Some(mut child) = self.child.take() {
            let status = match tokio::time::timeout(deadline, child.wait()).await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => return Err(DaemonError::Io(e.to_string())),
                Err(_) => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return Err(DaemonError::NotReady("排空超时，已强制结束".into()));
                }
            };
            // If another daemon instance (e.g. restarted via system tray) is still serving the IPC
            // endpoint, `self.child` was an already-dead handle; do not exit early or blame its
            // exit status — fall through and wait for the live endpoint to release.
            if !is_ipc_endpoint_still_bound(&self.endpoint).await {
                if !allow_already_stopped && !status.success() {
                    return Err(DaemonError::Spawn(format!("zenpied 退出码 {status}")));
                }
                waited_for_live_child = true;
            }
        }

        wait_for_endpoint_released(
            &self.endpoint,
            &prev_addrs,
            Some(&self.bin),
            deadline.saturating_sub(started.elapsed()),
            waited_for_live_child,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use serde_json::json;
    use zenpie_x::dirs::Dirs;
    use zenpie_x::ipc::{Endpoint, IpcServer};

    #[cfg(windows)]
    use super::is_windows_image_locked;
    use super::{
        AlignOutcome, VersionAlignmentDecision, align_running_daemon_version,
        decide_version_alignment, normalize_version, open_boot_log, parse_daemon_version_output,
        probe_binary_version, stop_running_daemon,
    };

    fn write_fake_version_binary(dir: &Path, name: &str, output_line: &str) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join(format!("{name}.cmd"));
            std::fs::write(&path, format!("@echo off\r\necho {output_line}\r\n"))
                .expect("write fake cmd");
            path
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\necho '{output_line}'\n"))
                .expect("write fake sh");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod +x");
            path
        }
    }

    async fn spawn_mock_ipc_daemon(
        runtime_dir: &Path,
        version: &str,
        port_release_delay: Duration,
    ) -> (
        std::net::SocketAddr,
        Arc<AtomicBool>,
        tokio::task::JoinHandle<()>,
    ) {
        std::fs::create_dir_all(runtime_dir).expect("mkdir runtime");
        let ep = Endpoint::for_runtime(runtime_dir);
        let ipc_server = IpcServer::bind(&ep).await.expect("bind mock ipc");
        let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock tcp");
        let tcp_addr = tcp_listener.local_addr().expect("local addr");
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_flag = Arc::clone(&stopped);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
        let ver = version.to_string();
        let addr_str = tcp_addr.to_string();

        let task = tokio::spawn(async move {
            let _ = ipc_server
                .serve(
                    move |req| {
                        let ver = ver.clone();
                        let addr_str = addr_str.clone();
                        let stop_tx = Arc::clone(&stop_tx);
                        let stopped_flag = Arc::clone(&stopped_flag);
                        async move {
                            let v: serde_json::Value =
                                serde_json::from_slice(&req).unwrap_or_default();
                            match v.get("cmd").and_then(serde_json::Value::as_str) {
                                Some("status") => serde_json::to_vec(&json!({
                                    "ok": {
                                        "version": ver,
                                        "inference_addr": addr_str,
                                        "admin_addr": addr_str,
                                    }
                                }))
                                .unwrap_or_default(),
                                Some("stop") => {
                                    stopped_flag.store(true, Ordering::SeqCst);
                                    if let Some(tx) = stop_tx
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .take()
                                    {
                                        let _ = tx.send(());
                                    }
                                    br#"{"ok":"stopping"}"#.to_vec()
                                }
                                _ => br#"{"err":"unknown"}"#.to_vec(),
                            }
                        }
                    },
                    async {
                        let _ = stop_rx.await;
                    },
                )
                .await;
            // Simulate zenpied draining HTTP/observers AFTER IPC stops accepting connections.
            if !port_release_delay.is_zero() {
                tokio::time::sleep(port_release_delay).await;
            }
            drop(tcp_listener);
        });

        (tcp_addr, stopped, task)
    }

    #[test]
    fn boot_log_truncates_previous_run_output() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");

        let (path, mut first) = open_boot_log(&logs_dir).expect("open first boot log");
        writeln!(first, "stale boot error from previous session").expect("write first");
        drop(first);

        let (path2, mut second) = open_boot_log(&logs_dir).expect("open second boot log");
        assert_eq!(path, path2);
        writeln!(second, "fresh boot line").expect("write second");
        drop(second);

        let content = std::fs::read_to_string(&path).expect("read boot log");
        assert_eq!(content.trim(), "fresh boot line");
    }

    #[test]
    fn normalizes_and_parses_daemon_version_outputs() {
        assert_eq!(normalize_version("0.4.3"), Some("0.4.3"));
        assert_eq!(normalize_version(" v0.4.4 "), Some("0.4.4"));
        assert_eq!(normalize_version("V1.2.3-rc.1"), Some("1.2.3-rc.1"));
        assert_eq!(normalize_version(""), None);
        assert_eq!(normalize_version("  v  "), None);

        assert_eq!(
            parse_daemon_version_output("zenpied 0.4.4\n"),
            Some("0.4.4".into())
        );
        assert_eq!(
            parse_daemon_version_output("zenpied v0.4.4\r\n"),
            Some("0.4.4".into())
        );
        assert_eq!(parse_daemon_version_output("0.4.4"), Some("0.4.4".into()));
        assert_eq!(
            parse_daemon_version_output(r#"{"name":"zenpied","version":"0.4.5","stage":"m2"}"#),
            Some("0.4.5".into())
        );
        assert_eq!(parse_daemon_version_output("usage: zenpied [CMD]"), None);
        assert_eq!(parse_daemon_version_output(""), None);
    }

    #[test]
    fn version_alignment_decision_matrix_and_loop_guard() {
        assert_eq!(
            decide_version_alignment(None, Some("0.4.4"), Some("0.4.4"), false),
            VersionAlignmentDecision::SkipCheck
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.3"), None, Some("0.4.4"), false),
            VersionAlignmentDecision::SkipCheck
        );
        assert_eq!(
            decide_version_alignment(Some("v0.4.4"), Some("0.4.4"), Some("0.4.4"), false),
            VersionAlignmentDecision::AttachMatches
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.4"), false),
            VersionAlignmentDecision::RestartToUpgrade {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.3"), Some("0.4.4"), None, false),
            VersionAlignmentDecision::AttachBinaryMismatch {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
                binary: None,
            }
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.3"), false),
            VersionAlignmentDecision::AttachBinaryMismatch {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
                binary: Some("0.4.3".into()),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.3"), Some("0.4.4"), Some("0.4.4"), true),
            VersionAlignmentDecision::AttachLoopGuardTriggered {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
            }
        );
    }

    #[tokio::test]
    async fn stop_running_daemon_waits_for_ipc_and_tcp_port_release() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = tmp.path().join("run");
        let delay = Duration::from_millis(350);
        let (addr, stopped, task) = spawn_mock_ipc_daemon(&runtime, "0.4.3", delay).await;

        let started = Instant::now();
        let did_stop = stop_running_daemon(&runtime, None, Duration::from_secs(5))
            .await
            .expect("stop running daemon");
        let elapsed = started.elapsed();

        assert!(did_stop);
        assert!(stopped.load(Ordering::SeqCst));
        assert!(
            elapsed >= Duration::from_millis(300),
            "must wait until TCP ports finish draining after IPC closes (elapsed={elapsed:?})"
        );
        // Port must be immediately bindable right after stop_running_daemon returns.
        let rebound = tokio::net::TcpListener::bind(addr)
            .await
            .expect("port must be released before stop_running_daemon returns");
        drop(rebound);
        let _ = task.await;
    }

    #[tokio::test]
    async fn align_running_daemon_drains_stale_version_and_guards_restart_loop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("ensure dirs");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let new_bin = write_fake_version_binary(&bin_dir, "zenpied-new", "zenpied 0.4.4");
        assert_eq!(
            probe_binary_version(&new_bin).await.as_deref(),
            Some("0.4.4")
        );

        // 1. Stale 0.4.3 daemon running while on-disk binary is 0.4.4 -> must drain cleanly.
        let (addr, stopped1, task1) =
            spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::from_millis(120)).await;
        let outcome1 =
            align_running_daemon_version(&dirs, &new_bin, "0.4.4", Duration::from_secs(5))
                .await
                .expect("align first attempt");
        assert_eq!(
            outcome1,
            AlignOutcome::DrainedStale {
                from_version: "0.4.3".into(),
                to_version: "0.4.4".into(),
            }
        );
        assert!(stopped1.load(Ordering::SeqCst));
        let rebound = tokio::net::TcpListener::bind(addr)
            .await
            .expect("stale daemon port released");
        drop(rebound);
        let _ = task1.await;

        // 2. If another 0.4.3 daemon appears on the same runtime in the same session, the restart
        // loop guard must prevent a second automatic stop/restart cycle.
        let (_, stopped2, task2) =
            spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::ZERO).await;
        let outcome2 =
            align_running_daemon_version(&dirs, &new_bin, "0.4.4", Duration::from_secs(5))
                .await
                .expect("align second attempt");
        assert_eq!(
            outcome2,
            AlignOutcome::Skipped(VersionAlignmentDecision::AttachLoopGuardTriggered {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
            })
        );
        assert!(
            !stopped2.load(Ordering::SeqCst),
            "loop guard must not stop daemon a second time in the same session"
        );
        let _ = stop_running_daemon(&dirs.runtime, None, Duration::from_secs(5)).await;
        let _ = task2.await;
    }

    #[tokio::test]
    async fn align_running_daemon_skips_restart_when_on_disk_binary_is_still_old() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("ensure dirs");
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let stale_bin = write_fake_version_binary(&bin_dir, "zenpied-old", "zenpied 0.4.3");

        let (_, stopped, task) =
            spawn_mock_ipc_daemon(&dirs.runtime, "0.4.3", Duration::ZERO).await;
        let outcome =
            align_running_daemon_version(&dirs, &stale_bin, "0.4.4", Duration::from_secs(5))
                .await
                .expect("align with stale binary");
        assert_eq!(
            outcome,
            AlignOutcome::Skipped(VersionAlignmentDecision::AttachBinaryMismatch {
                running: "0.4.3".into(),
                expected: "0.4.4".into(),
                binary: Some("0.4.3".into()),
            })
        );
        assert!(
            !stopped.load(Ordering::SeqCst),
            "must not stop running daemon if on-disk binary does not match expected version"
        );
        let _ = stop_running_daemon(&dirs.runtime, None, Duration::from_secs(5)).await;
        let _ = task.await;
    }

    #[cfg(windows)]
    #[test]
    fn windows_image_lock_detects_running_executable_only() {
        let current = std::env::current_exe().expect("current_exe");
        assert!(
            is_windows_image_locked(&current),
            "running test executable must report image-locked on Windows"
        );
        let tmp = tempfile::tempdir().expect("tempdir");
        let idle = tmp.path().join("idle.exe");
        std::fs::write(&idle, b"not-running").expect("write idle");
        assert!(!is_windows_image_locked(&idle));
        assert!(!is_windows_image_locked(&tmp.path().join("missing.exe")));
    }
}
