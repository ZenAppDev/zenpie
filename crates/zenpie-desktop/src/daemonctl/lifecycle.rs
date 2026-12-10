//! Local IPC probing, loopback port release checks, Windows executable image lock detection,
//! and graceful daemon shutdown waits.

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use zenpie_x::ipc::Endpoint;

use super::{DaemonError, io};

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
    let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
        return IpcProbe::Stopping;
    };
    match (v.get("ok"), v.get("err")) {
        (Some(ok), _) => IpcProbe::Ready(ok.clone()),
        (_, Some(e)) => classify_ipc_err_message(e.as_str().unwrap_or("未知错误")),
        _ => IpcProbe::Busy,
    }
}

pub(super) async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    let bytes = serde_json::to_vec(&req).map_err(io)?;
    let raw = zenpie_x::ipc::call_with_timeout(endpoint, &bytes, IPC_CALL_TIMEOUT)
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
    if let Err(err) = ipc(endpoint, json!({"cmd": "stop"})).await
        && matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_))
    {
        return Err(err);
    }
    wait_for_endpoint_released(endpoint, &prev_addrs, prev_pid, Some(bin), deadline, false).await?;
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

/// Gracefully stop any local `zenpie serve` listening on `runtime_dir`'s IPC endpoint and wait
/// until IPC, loopback TCP ports, and the daemon process exit cleanly.
///
/// Returns `Ok(true)` if a running daemon was stopped, or `Ok(false)` if none was listening.
pub async fn stop_running_daemon(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let endpoint = Endpoint::for_runtime(runtime_dir);
    match probe_ipc_state(&endpoint).await {
        IpcProbe::Ready(status) => {
            let prev_addrs = extract_status_addrs(&status);
            let prev_pid = extract_status_pid(&status);
            if let Err(err) = ipc(&endpoint, json!({"cmd": "stop"})).await
                && matches!(probe_ipc_state(&endpoint).await, IpcProbe::Ready(_))
            {
                return Err(err);
            }
            wait_for_endpoint_released(&endpoint, &prev_addrs, prev_pid, bin_path, deadline, false)
                .await?;
            Ok(true)
        }
        IpcProbe::Starting => {
            let _ = ipc(&endpoint, json!({"cmd": "stop"})).await;
            wait_for_endpoint_released(&endpoint, &[], None, bin_path, deadline, false).await?;
            Ok(true)
        }
        IpcProbe::Stopping | IpcProbe::Busy => {
            wait_for_endpoint_released(&endpoint, &[], None, bin_path, deadline, false).await?;
            Ok(true)
        }
        IpcProbe::NotRunning => {
            // Only wait for Windows image lock if `bin_path` is a distinct executable (never self).
            let _ = wait_for_distinct_windows_image_unmapped(bin_path, deadline).await;
            Ok(false)
        }
    }
}

/// Blocking wrapper around [`stop_running_daemon`] for synchronous startup/quit/install hooks.
pub fn stop_local_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    block_on_current_thread(stop_running_daemon(runtime_dir, bin_path, deadline))
}
