//! Local IPC probing, loopback port release checks, Windows executable image lock detection,
//! and graceful daemon shutdown waits.

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::client::AdminClient;
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_x::ipc::Endpoint;

use super::{ADMIN_KEY_FILE, DaemonError, io};

/// Graceful wait budget before escalating to OS process termination for a verified daemon PID.
const GRACEFUL_STOP_BUDGET: Duration = Duration::from_secs(4);

/// Brief settle check after IPC `stop` before falling back to HTTP `POST /admin/shutdown`.
const IPC_STOP_CONFIRM_WAIT: Duration = Duration::from_millis(350);

/// Bounded timeout for HTTP `POST /admin/shutdown` fallback calls.
const HTTP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Alternate admin key filename checked when `desktop-admin.key` is absent.
const ALT_ADMIN_KEY_FILE: &str = "admin-key.json";

#[derive(Debug, Deserialize)]
struct StoredAdminSecret {
    secret: String,
}

/// Bounded wait for Windows to unmap an exiting attached `zenpie.exe` image after IPC/ports close.
const WINDOWS_IMAGE_UNMAP_BUDGET: Duration = Duration::from_secs(3);

/// Settle delay for an attached daemon to finish `flush_on_shutdown()` and `clean_shutdown()`.
const ATTACHED_EXIT_SETTLE: Duration = Duration::from_millis(200);

/// Bounded timeout for standard local IPC control calls (`status`, `stop`, `admin-key.add`).
const IPC_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounded timeout for fast local IPC readiness probes.
const IPC_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub(super) enum IpcProbe {
    Ready(Value),
    Starting,
    Stopping,
    Busy,
    NotRunning,
}

pub(super) fn classify_ipc_err_message(msg: &str) -> IpcProbe {
    let lower = msg.to_ascii_lowercase();
    if msg.contains("正在启动") || lower.contains("starting") {
        IpcProbe::Starting
    } else if msg.contains("正在排空") || msg.contains("正在停止") || lower.contains("stopping")
    {
        IpcProbe::Stopping
    } else {
        IpcProbe::Busy
    }
}

pub(super) async fn probe_ipc_state(endpoint: &Endpoint) -> IpcProbe {
    let raw =
        match zenpie_x::ipc::call_with_timeout(endpoint, br#"{"cmd":"status"}"#, IPC_PROBE_TIMEOUT)
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                return match e.kind() {
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                        IpcProbe::NotRunning
                    }
                    std::io::ErrorKind::TimedOut => IpcProbe::Busy,
                    std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::UnexpectedEof => IpcProbe::Stopping,
                    _ => IpcProbe::NotRunning,
                };
            }
        };
    let Ok(mut v) = serde_json::from_slice::<Value>(&raw) else {
        return IpcProbe::Stopping;
    };
    if let Some(map) = v.as_object_mut() {
        if let Some(ok) = map.remove("ok") {
            return IpcProbe::Ready(ok);
        }
        if let Some(e) = map.get("err") {
            return classify_ipc_err_message(e.as_str().unwrap_or("未知错误"));
        }
    }
    IpcProbe::Busy
}

pub(super) async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    let bytes = serde_json::to_vec(&req).map_err(io)?;
    let raw = zenpie_x::ipc::call_with_timeout(endpoint, &bytes, IPC_CALL_TIMEOUT)
        .await
        .map_err(|e| DaemonError::Ipc(format!("{}：{e}", endpoint.display())))?;
    let mut v: Value = serde_json::from_slice(&raw).map_err(|e| DaemonError::Ipc(e.to_string()))?;
    if let Some(map) = v.as_object_mut() {
        if let Some(ok) = map.remove("ok") {
            return Ok(ok);
        }
        if let Some(e) = map.get("err") {
            return Err(DaemonError::Ipc(
                e.as_str().unwrap_or("未知错误").to_string(),
            ));
        }
    }
    Err(DaemonError::Ipc("响应格式错误".into()))
}

pub(super) fn block_on_current_thread<T, F>(fut: F) -> Result<T, DaemonError>
where
    F: Future<Output = Result<T, DaemonError>>,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)?
        .block_on(fut)
}

pub(super) fn collect_loopback_addrs<'a>(
    raw_addrs: impl IntoIterator<Item = &'a str>,
) -> Vec<SocketAddr> {
    let mut addrs = Vec::with_capacity(2);
    for raw in raw_addrs {
        if let Ok(addr) = raw.trim().parse::<SocketAddr>()
            && addr.ip().is_loopback()
            && addr.port() != 0
            && !addrs.contains(&addr)
        {
            addrs.push(addr);
        }
    }
    addrs
}

pub(super) fn extract_status_pid(status: &Value) -> Option<u32> {
    status
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p != 0 && p != std::process::id())
}

pub(super) fn extract_status_addrs(status: &Value) -> Vec<SocketAddr> {
    collect_loopback_addrs(
        ["inference_addr", "admin_addr"]
            .into_iter()
            .filter_map(|k| status.get(k).and_then(Value::as_str)),
    )
}

pub(super) fn extract_status_admin_addr(status: &Value) -> Option<String> {
    status
        .get("admin_addr")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Derive candidate admin key paths (`<root>/data/desktop-admin.key` and
/// `<root>/data/admin-key.json`) from an instance `<root>/run` directory.
pub(super) fn derive_admin_key_paths(runtime_dir: &Path) -> Vec<PathBuf> {
    let Some(root) = runtime_dir.parent() else {
        return Vec::new();
    };
    let data_dir = root.join("data");
    vec![
        data_dir.join(ADMIN_KEY_FILE),
        data_dir.join(ALT_ADMIN_KEY_FILE),
    ]
}

fn read_admin_secret_for_runtime(runtime_dir: &Path) -> Option<String> {
    for path in derive_admin_key_paths(runtime_dir) {
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        if let Ok(parsed) = serde_json::from_slice::<StoredAdminSecret>(&raw) {
            let trimmed = parsed.secret.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Best-effort HTTP `POST /admin/shutdown` fallback using the persisted local admin key.
pub(super) async fn try_http_admin_shutdown(runtime_dir: &Path, admin_addr: Option<&str>) -> bool {
    let Some(secret) = read_admin_secret_for_runtime(runtime_dir) else {
        return false;
    };
    let default_addr = format!("127.0.0.1:{}", zenpie_api::DEFAULT_ADMIN_PORT);
    let addr = admin_addr
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_addr.as_str());
    let base_url = if addr.starts_with("http://") || addr.starts_with("https://") {
        addr.to_string()
    } else {
        format!("http://{addr}")
    };
    let Ok(client) = AdminClient::new(base_url, &secret) else {
        return false;
    };
    matches!(
        tokio::time::timeout(HTTP_SHUTDOWN_TIMEOUT, client.shutdown()).await,
        Ok(Ok(_))
    )
}

/// Safely terminate a verified local daemon process by PID using OS CLI tools (100% safe Rust).
///
/// Refuses `pid == 0` and `pid == std::process::id()` so the desktop process can never kill itself.
pub(super) fn force_terminate_daemon_pid(pid: u32) -> bool {
    zenpie_x::process::force_terminate_pid(pid)
}

async fn is_daemon_pid_still_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid.filter(|&p| p != 0 && p != std::process::id()) else {
        return false;
    };
    tokio::task::spawn_blocking(move || zenpie_x::ota::replace::is_pid_alive(pid))
        .await
        .unwrap_or(false)
}

/// Wait gracefully up to `GRACEFUL_STOP_BUDGET` for the daemon to release IPC/ports and exit;
/// if it is still alive and a verified non-self `prev_pid` is known, force-terminate it safely
/// and wait for final release within the remaining `deadline`.
pub(super) async fn wait_graceful_or_force_terminate(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    let started = tokio::time::Instant::now();
    let grace = deadline.min(GRACEFUL_STOP_BUDGET);
    let graceful_res = wait_for_endpoint_released(
        endpoint,
        prev_addrs,
        prev_pid,
        bin_path,
        grace,
        waited_for_live_child,
    )
    .await;

    let still_alive = !waited_for_live_child && is_daemon_pid_still_alive(prev_pid).await;
    if graceful_res.is_ok() && !still_alive {
        return Ok(());
    }

    if let Some(pid) = prev_pid.filter(|&p| p != 0 && p != std::process::id()) {
        tracing::warn!(
            pid,
            graceful_ok = graceful_res.is_ok(),
            still_alive,
            "local zenpie daemon did not exit cleanly within grace period; force-terminating PID"
        );
        let _ = tokio::task::spawn_blocking(move || force_terminate_daemon_pid(pid)).await;
    }

    let remaining = deadline
        .saturating_sub(started.elapsed())
        .max(Duration::from_secs(2));
    wait_for_endpoint_released(endpoint, prev_addrs, prev_pid, bin_path, remaining, false).await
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

/// Return `true` if `path` refers to the currently executing binary image.
///
/// With unified single-binary `zenpie`, the running GUI process itself maps `zenpie.exe` on
/// Windows, so callers waiting for a child/attached `zenpie serve` process to exit must NOT wait
/// for `is_windows_image_locked(current_exe)` (which would stall until timeout).
pub fn is_same_exe_as_current(path: &Path) -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    let cur_canon = std::fs::canonicalize(&cur).unwrap_or(cur);
    let path_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if cfg!(windows) {
        crate::win_install::normalize_windows_path(&cur_canon)
            == crate::win_install::normalize_windows_path(&path_canon)
    } else {
        cur_canon == path_canon
    }
}

/// Wait boundedly for a distinct (non-self) Windows `.exe` image to become unmapped.
async fn wait_for_distinct_windows_image_unmapped(
    bin_path: Option<&Path>,
    remaining_deadline: Duration,
) -> Option<bool> {
    let bin = bin_path.filter(|b| !is_same_exe_as_current(b))?;
    if !is_windows_image_locked(bin) {
        return None;
    }
    let unmap_started = tokio::time::Instant::now();
    let budget = remaining_deadline.min(WINDOWS_IMAGE_UNMAP_BUDGET);
    while is_windows_image_locked(bin) && unmap_started.elapsed() < budget {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Some(!is_windows_image_locked(bin))
}

pub(super) async fn is_loopback_port_in_use(addr: SocketAddr) -> bool {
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

pub(super) async fn any_loopback_port_in_use(addrs: &[SocketAddr]) -> bool {
    for addr in addrs {
        if is_loopback_port_in_use(*addr).await {
            return true;
        }
    }
    false
}

pub(super) async fn is_ipc_endpoint_still_bound(endpoint: &Endpoint) -> bool {
    match probe_ipc_state(endpoint).await {
        IpcProbe::Ready(_) | IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
            return true;
        }
        IpcProbe::NotRunning => {}
    }
    #[cfg(windows)]
    {
        // On Windows, `IpcServer::bind` uses `first_pipe_instance(true)` so it returns `AddrInUse`
        // until every pipe handle owned by the exiting `zenpie` process is closed by the kernel.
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

/// Wait until a stopping local `zenpie serve` has closed its IPC endpoint, released its loopback
/// TCP ports, and (for attached daemons) exited its OS process / unmapped its Windows image.
pub(super) async fn wait_for_endpoint_released(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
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
    // the reported daemon PID to exit (avoiding Windows self-lock stall when GUI and daemon share
    // `zenpie.exe`) or, if PID was unavailable and `bin_path != current_exe`, for image unmap.
    if !waited_for_live_child {
        let mut confirmed_exit = false;
        if let Some(pid) = prev_pid.filter(|&p| p != 0 && p != std::process::id()) {
            let exit_started = tokio::time::Instant::now();
            let remaining = deadline.saturating_sub(started.elapsed());
            let budget = remaining.min(WINDOWS_IMAGE_UNMAP_BUDGET);
            while exit_started.elapsed() < budget {
                let alive =
                    tokio::task::spawn_blocking(move || zenpie_x::ota::replace::is_pid_alive(pid))
                        .await
                        .unwrap_or(false);
                if !alive {
                    confirmed_exit = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        } else if let Some(unmapped) = wait_for_distinct_windows_image_unmapped(
            bin_path,
            deadline.saturating_sub(started.elapsed()),
        )
        .await
        {
            confirmed_exit = unmapped;
        }
        if !confirmed_exit {
            let remaining = deadline.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                tokio::time::sleep(ATTACHED_EXIT_SETTLE.min(remaining)).await;
            }
        }
    }

    Ok(())
}

pub(super) async fn drain_stale_daemon_for_upgrade(
    endpoint: &Endpoint,
    running_status: &Value,
    data_dir: &Path,
    bin: &Path,
    deadline: Duration,
) -> Result<(), DaemonError> {
    let prev_addrs = extract_status_addrs(running_status);
    let prev_pid = extract_status_pid(running_status);
    let admin_addr = extract_status_admin_addr(running_status);
    let runtime_dir = data_dir.parent().map(|root| root.join("run"));
    let ipc_err = ipc(endpoint, json!({"cmd": "stop"})).await.err();
    if (ipc_err.is_some() || matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_)))
        && let Some(run_dir) = runtime_dir.as_deref()
    {
        let _ = try_http_admin_shutdown(run_dir, admin_addr.as_deref()).await;
    }
    wait_graceful_or_force_terminate(endpoint, &prev_addrs, prev_pid, Some(bin), deadline, false)
        .await?;
    endpoint.cleanup_stale_socket().await;
    let bin_buf = bin.to_path_buf();
    zenpie_x::ota::cleanup_previous_binaries(data_dir, std::slice::from_ref(&bin_buf));
    Ok(())
}

pub(super) enum StartingWait {
    Ready,
    Cleared,
    TimedOut,
}

pub(super) async fn wait_for_starting_daemon(
    endpoint: &Endpoint,
    budget: Duration,
) -> StartingWait {
    let started = tokio::time::Instant::now();
    while started.elapsed() < budget {
        match probe_ipc_state(endpoint).await {
            IpcProbe::Ready(_) => return StartingWait::Ready,
            IpcProbe::NotRunning => return StartingWait::Cleared,
            IpcProbe::Stopping => {
                let remaining = budget.saturating_sub(started.elapsed());
                let _ =
                    wait_for_endpoint_released(endpoint, &[], None, None, remaining, false).await;
                return StartingWait::Cleared;
            }
            IpcProbe::Starting | IpcProbe::Busy => {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
    }
    StartingWait::TimedOut
}

pub(super) async fn wait_for_ports_or_daemon_before_spawn(
    endpoint: &Endpoint,
    addrs: &[SocketAddr],
    budget: Duration,
) -> bool {
    if addrs.is_empty() || budget.is_zero() {
        return false;
    }
    let started = tokio::time::Instant::now();
    loop {
        let mut any_busy = false;
        for addr in addrs {
            if is_loopback_port_in_use(*addr).await {
                any_busy = true;
                break;
            }
        }
        if !any_busy {
            return false;
        }
        if !matches!(probe_ipc_state(endpoint).await, IpcProbe::NotRunning) {
            return true;
        }
        if started.elapsed() >= budget {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Poll briefly after IPC `stop` until the daemon transitions out of `Ready`, returning `true`
/// if shutdown took effect within `budget` (avoiding a fixed 350ms sleep on prompt exits).
async fn confirm_ipc_stop_took_effect(endpoint: &Endpoint, budget: Duration) -> bool {
    let started = tokio::time::Instant::now();
    loop {
        if !matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_)) {
            return true;
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50).min(remaining)).await;
    }
}

pub(super) async fn stop_daemon_on_endpoint(
    endpoint: &Endpoint,
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let started = tokio::time::Instant::now();
    match probe_ipc_state(endpoint).await {
        IpcProbe::Ready(status) => {
            let prev_addrs = extract_status_addrs(&status);
            let prev_pid = extract_status_pid(&status);
            let admin_addr = extract_status_admin_addr(&status);
            let ipc_ok = ipc(endpoint, json!({"cmd": "stop"})).await.is_ok();
            let need_http_fallback = if !ipc_ok {
                true
            } else {
                !confirm_ipc_stop_took_effect(endpoint, IPC_STOP_CONFIRM_WAIT.min(deadline)).await
            };
            if need_http_fallback {
                let _ = try_http_admin_shutdown(runtime_dir, admin_addr.as_deref()).await;
            }
            wait_graceful_or_force_terminate(
                endpoint,
                &prev_addrs,
                prev_pid,
                bin_path,
                deadline.saturating_sub(started.elapsed()),
                false,
            )
            .await?;
            endpoint.cleanup_stale_socket().await;
            Ok(true)
        }
        IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
            let _ = ipc(endpoint, json!({"cmd": "stop"})).await;
            let _ = try_http_admin_shutdown(runtime_dir, None).await;
            wait_graceful_or_force_terminate(
                endpoint,
                &[],
                None,
                bin_path,
                deadline.saturating_sub(started.elapsed()),
                false,
            )
            .await?;
            endpoint.cleanup_stale_socket().await;
            Ok(true)
        }
        IpcProbe::NotRunning => {
            endpoint.cleanup_stale_socket().await;
            Ok(false)
        }
    }
}

/// Gracefully stop any local `zenpie serve` (including legacy `<= v0.0.6` `zenpied` IPC listeners)
/// listening on `runtime_dir`'s IPC endpoint and wait until IPC, loopback TCP ports, and the
/// daemon process exit cleanly.
///
/// Returns `Ok(true)` if a running daemon was stopped, or `Ok(false)` if none was listening.
pub async fn stop_running_daemon(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let started = tokio::time::Instant::now();
    let endpoint = Endpoint::for_runtime(runtime_dir);
    let stopped_primary =
        stop_daemon_on_endpoint(&endpoint, runtime_dir, bin_path, deadline).await?;
    let legacy_endpoint = Endpoint::for_legacy_runtime(runtime_dir);
    let remaining = deadline.saturating_sub(started.elapsed());
    let stopped_legacy = if !remaining.is_zero() {
        stop_daemon_on_endpoint(&legacy_endpoint, runtime_dir, bin_path, remaining).await?
    } else {
        legacy_endpoint.cleanup_stale_socket().await;
        false
    };
    if !stopped_primary && !stopped_legacy {
        // Only wait for Windows image lock if `bin_path` is a distinct executable (never self).
        let _ = wait_for_distinct_windows_image_unmapped(
            bin_path,
            deadline.saturating_sub(started.elapsed()),
        )
        .await;
        return Ok(false);
    }
    Ok(true)
}

/// Blocking wrapper around [`stop_running_daemon`] for synchronous startup/quit/install hooks.
pub fn stop_local_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    block_on_current_thread(stop_running_daemon(runtime_dir, bin_path, deadline))
}
