use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use zenpie_x::ipc::Endpoint;
use zenpie_x::json::{Value, json};

pub use zenpie_x::daemon::{
    any_loopback_port_in_use, collect_loopback_addrs, extract_status_addrs,
    extract_status_admin_addr, extract_status_pid,
};

use super::{DaemonError, io};

const GRACEFUL_STOP_BUDGET: Duration = Duration::from_secs(4);
const IPC_STOP_CONFIRM_WAIT: Duration = Duration::from_millis(350);
const WS_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const WINDOWS_IMAGE_UNMAP_BUDGET: Duration = Duration::from_secs(3);
const ATTACHED_EXIT_SETTLE: Duration = Duration::from_millis(200);
const IPC_CALL_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub enum IpcProbe {
    Ready(Value),
    Starting,
    Stopping,
    Busy,
    NotRunning,
}

pub(super) async fn sleep_ms(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

pub(super) fn stop_target(status: &Value) -> (Vec<SocketAddr>, Option<u32>, Option<String>) {
    (
        extract_status_addrs(status),
        extract_status_pid(status),
        extract_status_admin_addr(status),
    )
}

pub fn classify_ipc_err_message(msg: &str) -> IpcProbe {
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

fn decode_envelope(raw: &[u8]) -> Result<Option<Result<Value, String>>, zenpie_x::json::JsonError> {
    let mut v: Value = zenpie_x::json::from_slice(raw)?;
    Ok(zenpie_x::ipc::take_envelope_response(&mut v))
}

pub async fn probe_ipc_state(endpoint: &Endpoint) -> IpcProbe {
    let raw =
        match zenpie_x::ipc::call_with_timeout(endpoint, br#"{"cmd":"status"}"#, IPC_PROBE_TIMEOUT)
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                return match e.kind() {
                    std::io::ErrorKind::TimedOut => IpcProbe::Busy,
                    std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::UnexpectedEof => IpcProbe::Stopping,
                    _ => IpcProbe::NotRunning,
                };
            }
        };
    match decode_envelope(&raw) {
        Ok(Some(Ok(ok))) => IpcProbe::Ready(ok),
        Ok(Some(Err(msg))) => classify_ipc_err_message(&msg),
        Ok(None) => IpcProbe::Busy,
        Err(_) => IpcProbe::Stopping,
    }
}

pub async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    let bytes = zenpie_x::json::to_vec(&req).map_err(io)?;
    let raw = zenpie_x::ipc::call_with_timeout(endpoint, &bytes, IPC_CALL_TIMEOUT)
        .await
        .map_err(|e| DaemonError::Ipc(format!("{}：{e}", endpoint.display())))?;
    match decode_envelope(&raw).map_err(|e| DaemonError::Ipc(e.to_string()))? {
        Some(Ok(ok)) => Ok(ok),
        Some(Err(msg)) => Err(DaemonError::Ipc(msg)),
        None => Err(DaemonError::Ipc("响应格式错误".into())),
    }
}

#[inline(never)]
fn new_current_thread_runtime() -> Result<tokio::runtime::Runtime, DaemonError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)
}

pub fn block_on_current_thread<T, F: Future<Output = Result<T, DaemonError>>>(
    fut: F,
) -> Result<T, DaemonError> {
    new_current_thread_runtime()?.block_on(fut)
}

pub async fn try_ws_admin_shutdown(runtime_dir: &Path, admin_addr: Option<&str>) -> bool {
    zenpie_x::daemon::try_ws_admin_shutdown(
        runtime_dir,
        admin_addr,
        zenpie_api::DEFAULT_ADMIN_PORT,
        zenpie_api::paths::SHUTDOWN,
        WS_SHUTDOWN_TIMEOUT,
    )
    .await
}

pub fn force_terminate_daemon_pid(pid: u32) -> bool {
    zenpie_x::process::force_terminate_pid(pid)
}

pub async fn wait_graceful_or_force_terminate(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    let started = tokio::time::Instant::now();
    let graceful = wait_for_endpoint_released(
        endpoint,
        prev_addrs,
        prev_pid,
        bin_path,
        deadline.min(GRACEFUL_STOP_BUDGET),
        waited_for_live_child,
    )
    .await;
    let still_alive =
        !waited_for_live_child && zenpie_x::daemon::is_daemon_pid_alive(prev_pid).await;
    if graceful.is_ok() && !still_alive {
        return Ok(());
    }
    if let Some(pid) = prev_pid.filter(|&p| p != 0 && p != std::process::id()) {
        tracing::warn!(
            pid,
            graceful_ok = graceful.is_ok(),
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

pub fn is_windows_image_locked(path: &Path) -> bool {
    #[cfg(windows)]
    {
        path.is_file()
            && matches!(
                std::fs::OpenOptions::new().write(true).open(path),
                Err(e) if matches!(e.raw_os_error(), Some(32 | 33))
            )
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

pub fn is_same_exe_as_current(path: &Path) -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    let cur = zenpie_x::ota::resolve_main_app_exe(&cur);
    let path = zenpie_x::ota::resolve_main_app_exe(path);
    let (cur_c, path_c) = (
        std::fs::canonicalize(&cur).unwrap_or(cur),
        std::fs::canonicalize(&path).unwrap_or(path),
    );
    if cfg!(windows) {
        zenpie_x::normalize_windows_path(&cur_c) == zenpie_x::normalize_windows_path(&path_c)
    } else {
        cur_c == path_c
    }
}

async fn wait_for_distinct_windows_image_unmapped(
    bin_path: Option<&Path>,
    remaining: Duration,
) -> Option<bool> {
    let bin = bin_path.filter(|b| !is_same_exe_as_current(b))?;
    if !is_windows_image_locked(bin) {
        return None;
    }
    let (started, budget) = (
        tokio::time::Instant::now(),
        remaining.min(WINDOWS_IMAGE_UNMAP_BUDGET),
    );
    while is_windows_image_locked(bin) && started.elapsed() < budget {
        sleep_ms(50).await;
    }
    Some(!is_windows_image_locked(bin))
}

pub async fn is_ipc_endpoint_still_bound(endpoint: &Endpoint) -> bool {
    let still_probed = !matches!(probe_ipc_state(endpoint).await, IpcProbe::NotRunning);
    #[cfg(windows)]
    {
        still_probed
            || matches!(zenpie_x::ipc::IpcServer::bind(endpoint).await, Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
    }
    #[cfg(not(windows))]
    {
        still_probed
    }
}

pub async fn wait_for_endpoint_released(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    let started = tokio::time::Instant::now();
    while is_ipc_endpoint_still_bound(endpoint).await || any_loopback_port_in_use(prev_addrs).await
    {
        if started.elapsed() >= deadline {
            return Err(DaemonError::NotReady("排空超时".into()));
        }
        sleep_ms(100).await;
    }
    if waited_for_live_child {
        return Ok(());
    }
    let remaining = deadline.saturating_sub(started.elapsed());
    let confirmed = if let Some(pid) = prev_pid.filter(|&p| p != 0 && p != std::process::id()) {
        let (exit_started, budget) = (
            tokio::time::Instant::now(),
            remaining.min(WINDOWS_IMAGE_UNMAP_BUDGET),
        );
        let mut exited = false;
        while exit_started.elapsed() < budget {
            if !tokio::task::spawn_blocking(move || zenpie_x::ota::replace::is_pid_alive(pid))
                .await
                .unwrap_or(false)
            {
                exited = true;
                break;
            }
            sleep_ms(50).await;
        }
        exited
    } else {
        wait_for_distinct_windows_image_unmapped(bin_path, remaining)
            .await
            .unwrap_or(false)
    };
    if !confirmed {
        let left = deadline.saturating_sub(started.elapsed());
        if !left.is_zero() {
            tokio::time::sleep(ATTACHED_EXIT_SETTLE.min(left)).await;
        }
    }
    Ok(())
}

pub async fn drain_stale_daemon_for_upgrade(
    endpoint: &Endpoint,
    running_status: &Value,
    runtime_dir: &Path,
    data_dir: &Path,
    bin: &Path,
    deadline: Duration,
) -> Result<(), DaemonError> {
    let (prev_addrs, prev_pid, admin_addr) = stop_target(running_status);
    let ipc_err = ipc(endpoint, json!({"cmd": "stop"})).await.err();
    if ipc_err.is_some() || matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_)) {
        let _ = try_ws_admin_shutdown(runtime_dir, admin_addr.as_deref()).await;
    }
    wait_graceful_or_force_terminate(endpoint, &prev_addrs, prev_pid, Some(bin), deadline, false)
        .await?;
    endpoint.cleanup_stale_socket().await;
    let bin_buf = bin.to_path_buf();
    zenpie_x::ota::cleanup_previous_binaries(data_dir, std::slice::from_ref(&bin_buf));
    Ok(())
}

pub enum StartingWait {
    Ready,
    Cleared,
    TimedOut,
}

pub async fn wait_for_starting_daemon(endpoint: &Endpoint, budget: Duration) -> StartingWait {
    let started = tokio::time::Instant::now();
    while started.elapsed() < budget {
        match probe_ipc_state(endpoint).await {
            IpcProbe::Ready(_) => return StartingWait::Ready,
            IpcProbe::NotRunning => return StartingWait::Cleared,
            IpcProbe::Stopping => {
                let _ = wait_for_endpoint_released(
                    endpoint,
                    &[],
                    None,
                    None,
                    budget.saturating_sub(started.elapsed()),
                    false,
                )
                .await;
                return StartingWait::Cleared;
            }
            IpcProbe::Starting | IpcProbe::Busy => sleep_ms(150).await,
        }
    }
    StartingWait::TimedOut
}

pub async fn wait_for_ports_or_daemon_before_spawn(
    endpoint: &Endpoint,
    addrs: &[SocketAddr],
    budget: Duration,
) -> bool {
    if addrs.is_empty() || budget.is_zero() {
        return false;
    }
    let started = tokio::time::Instant::now();
    while any_loopback_port_in_use(addrs).await {
        if !matches!(probe_ipc_state(endpoint).await, IpcProbe::NotRunning) {
            return true;
        }
        if started.elapsed() >= budget {
            return false;
        }
        sleep_ms(100).await;
    }
    false
}

async fn confirm_ipc_stop(endpoint: &Endpoint, budget: Duration) -> bool {
    let started = tokio::time::Instant::now();
    while matches!(probe_ipc_state(endpoint).await, IpcProbe::Ready(_)) {
        let left = budget.saturating_sub(started.elapsed());
        if left.is_zero() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50).min(left)).await;
    }
    true
}

pub async fn stop_daemon_on_endpoint(
    endpoint: &Endpoint,
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let started = tokio::time::Instant::now();
    let (prev_addrs, prev_pid, admin_addr, confirm) = match probe_ipc_state(endpoint).await {
        IpcProbe::Ready(status) => {
            let (a, p, adm) = stop_target(&status);
            (a, p, adm, true)
        }
        IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => (Vec::new(), None, None, false),
        IpcProbe::NotRunning => {
            endpoint.cleanup_stale_socket().await;
            return Ok(false);
        }
    };
    let ipc_ok = ipc(endpoint, json!({"cmd": "stop"})).await.is_ok();
    if !confirm || !ipc_ok || !confirm_ipc_stop(endpoint, IPC_STOP_CONFIRM_WAIT.min(deadline)).await
    {
        let _ = try_ws_admin_shutdown(runtime_dir, admin_addr.as_deref()).await;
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

pub async fn stop_running_daemon(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    let started = tokio::time::Instant::now();
    let (ep, legacy) = (
        Endpoint::for_runtime(runtime_dir),
        Endpoint::for_legacy_runtime(runtime_dir),
    );
    let s1 = stop_daemon_on_endpoint(&ep, runtime_dir, bin_path, deadline).await?;
    let rem = deadline.saturating_sub(started.elapsed());
    let s2 = if !rem.is_zero() {
        stop_daemon_on_endpoint(&legacy, runtime_dir, bin_path, rem).await?
    } else {
        legacy.cleanup_stale_socket().await;
        false
    };
    if !s1 && !s2 {
        let _ = wait_for_distinct_windows_image_unmapped(
            bin_path,
            deadline.saturating_sub(started.elapsed()),
        )
        .await;
        return Ok(false);
    }
    Ok(true)
}

pub fn stop_local_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    block_on_current_thread(stop_running_daemon(runtime_dir, bin_path, deadline))
}
