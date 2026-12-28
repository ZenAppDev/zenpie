#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use zenpie_x::ipc::Endpoint;
use zenpie_x::json::{Value, json};
use zenpie_x::ota::AssetFamily;

pub use zenpie_x::daemon::{
    IpcProbe, StartingWait, any_loopback_port_in_use, collect_loopback_addrs, extract_status_addrs,
    extract_status_admin_addr, extract_status_pid, is_ipc_endpoint_still_bound, probe_ipc_state,
    wait_for_ports_or_daemon_before_spawn, wait_for_starting_daemon,
};

use super::DaemonError;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::io;

const WS_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const IPC_CALL_TIMEOUT: Duration = Duration::from_secs(5);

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

pub async fn ipc(endpoint: &Endpoint, req: Value) -> Result<Value, DaemonError> {
    zenpie_x::daemon::ipc_request(endpoint, req, IPC_CALL_TIMEOUT)
        .await
        .map_err(DaemonError::Ipc)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[inline(never)]
fn new_current_thread_runtime() -> Result<tokio::runtime::Runtime, DaemonError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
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

pub async fn wait_for_endpoint_released(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    zenpie_x::daemon::wait_for_endpoint_released(
        endpoint,
        prev_addrs,
        prev_pid,
        bin_path,
        deadline,
        waited_for_live_child,
    )
    .await
    .map_err(DaemonError::NotReady)
}

pub async fn wait_graceful_or_force_terminate(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), DaemonError> {
    zenpie_x::daemon::wait_graceful_or_force_terminate(
        endpoint,
        prev_addrs,
        prev_pid,
        bin_path,
        deadline,
        waited_for_live_child,
    )
    .await
    .map_err(DaemonError::NotReady)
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
    zenpie_x::ota::cleanup_previous_binaries(
        data_dir,
        AssetFamily::Gateway,
        std::slice::from_ref(&bin_buf),
    );
    Ok(())
}

pub async fn stop_running_daemon(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    zenpie_x::daemon::stop_running_daemon(runtime_dir, bin_path, deadline)
        .await
        .map_err(DaemonError::NotReady)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn stop_local_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, DaemonError> {
    block_on_current_thread(stop_running_daemon(runtime_dir, bin_path, deadline))
}
