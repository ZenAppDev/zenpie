use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deser::Deserialize;

use crate::ipc::Endpoint;
use crate::json::{Value, json};

pub const LOCAL_ADMIN_KEY_FILE: &str = "local-admin.key";
pub const ALT_ADMIN_KEY_FILE: &str = "admin-key.json";

const GRACEFUL_STOP_BUDGET: Duration = Duration::from_secs(4);
const IPC_STOP_CONFIRM_WAIT: Duration = Duration::from_millis(350);
const WS_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const WINDOWS_IMAGE_UNMAP_BUDGET: Duration = Duration::from_secs(3);
const ATTACHED_EXIT_SETTLE: Duration = Duration::from_millis(200);
const IPC_CALL_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Deserialize)]
struct StoredAdminSecret {
    secret: String,
}

#[derive(Debug)]
pub enum IpcProbe {
    Ready(Value),
    Starting,
    Stopping,
    Busy,
    NotRunning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartingWait {
    Ready,
    Cleared,
    TimedOut,
}

pub fn collect_loopback_addrs<'a>(raw_addrs: impl IntoIterator<Item = &'a str>) -> Vec<SocketAddr> {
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

pub fn extract_status_pid(status: &Value) -> Option<u32> {
    status
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p != 0 && p != std::process::id())
}

pub fn extract_status_addrs(status: &Value) -> Vec<SocketAddr> {
    collect_loopback_addrs(
        ["inference_addr", "admin_addr"]
            .into_iter()
            .filter_map(|k| status.get(k).and_then(Value::as_str)),
    )
}

pub fn extract_status_admin_addr(status: &Value) -> Option<String> {
    status
        .get("admin_addr")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn derive_admin_key_paths(runtime_dir: &Path) -> Vec<PathBuf> {
    let Some(root) = runtime_dir.parent() else {
        return Vec::new();
    };
    let data_dir = root.join("data");
    vec![
        data_dir.join(LOCAL_ADMIN_KEY_FILE),
        data_dir.join(ALT_ADMIN_KEY_FILE),
    ]
}

pub fn read_admin_secret_for_runtime(runtime_dir: &Path) -> Option<String> {
    for path in derive_admin_key_paths(runtime_dir) {
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        if let Ok(parsed) = crate::json::from_slice::<StoredAdminSecret>(&raw) {
            let trimmed = parsed.secret.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub async fn is_daemon_pid_alive(pid: Option<u32>) -> bool {
    let Some(pid) = pid.filter(|&p| p != 0 && p != std::process::id()) else {
        return false;
    };
    tokio::task::spawn_blocking(move || crate::ota::replace::is_pid_alive(pid))
        .await
        .unwrap_or(false)
}

pub async fn is_loopback_port_in_use(addr: SocketAddr) -> bool {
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

pub async fn any_loopback_port_in_use(addrs: &[SocketAddr]) -> bool {
    for addr in addrs {
        if is_loopback_port_in_use(*addr).await {
            return true;
        }
    }
    false
}

pub async fn try_ws_admin_shutdown(
    runtime_dir: &Path,
    admin_addr: Option<&str>,
    default_port: u16,
    shutdown_path: &str,
    timeout: Duration,
) -> bool {
    let Some(secret) = read_admin_secret_for_runtime(runtime_dir) else {
        return false;
    };
    let default_addr = format!("127.0.0.1:{default_port}");
    let addr = admin_addr
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_addr.as_str());
    let base = if addr.starts_with("http://")
        || addr.starts_with("https://")
        || addr.starts_with("ws://")
        || addr.starts_with("wss://")
    {
        addr.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", addr.trim_end_matches('/'))
    };
    matches!(
        crate::ws_rpc::oneshot_rpc(
            &base,
            &secret,
            false,
            "POST",
            shutdown_path,
            b"{}".to_vec(),
            timeout,
        )
        .await,
        Ok((200..=299, _))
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

fn decode_envelope(raw: &[u8]) -> Result<Option<Result<Value, String>>, crate::json::JsonError> {
    let mut v: Value = crate::json::from_slice(raw)?;
    Ok(crate::ipc::take_envelope_response(&mut v))
}

pub async fn probe_ipc_state(endpoint: &Endpoint) -> IpcProbe {
    let raw =
        match crate::ipc::call_with_timeout(endpoint, br#"{"cmd":"status"}"#, IPC_PROBE_TIMEOUT)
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

pub async fn ipc_request(
    endpoint: &Endpoint,
    req: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let bytes = crate::json::to_vec(&req).map_err(|e| e.to_string())?;
    let raw = crate::ipc::call_with_timeout(endpoint, &bytes, timeout)
        .await
        .map_err(|e| format!("{}：{e}", endpoint.display()))?;
    match decode_envelope(&raw).map_err(|e| e.to_string())? {
        Some(Ok(ok)) => Ok(ok),
        Some(Err(msg)) => Err(msg),
        None => Err("响应格式错误".into()),
    }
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
    let cur = crate::ota::resolve_main_app_exe(&cur);
    let path = crate::ota::resolve_main_app_exe(path);
    let (cur_c, path_c) = (
        std::fs::canonicalize(&cur).unwrap_or(cur),
        std::fs::canonicalize(&path).unwrap_or(path),
    );
    if cfg!(windows) {
        crate::normalize_windows_path(&cur_c) == crate::normalize_windows_path(&path_c)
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
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Some(!is_windows_image_locked(bin))
}

pub async fn is_ipc_endpoint_still_bound(endpoint: &Endpoint) -> bool {
    let still_probed = !matches!(probe_ipc_state(endpoint).await, IpcProbe::NotRunning);
    #[cfg(windows)]
    {
        still_probed
            || matches!(crate::ipc::IpcServer::bind(endpoint).await, Err(e) if e.kind() == std::io::ErrorKind::AddrInUse)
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
) -> Result<(), String> {
    let started = tokio::time::Instant::now();
    while is_ipc_endpoint_still_bound(endpoint).await || any_loopback_port_in_use(prev_addrs).await
    {
        if started.elapsed() >= deadline {
            return Err("排空超时".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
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
            if !tokio::task::spawn_blocking(move || crate::ota::replace::is_pid_alive(pid))
                .await
                .unwrap_or(false)
            {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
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

pub async fn wait_graceful_or_force_terminate(
    endpoint: &Endpoint,
    prev_addrs: &[SocketAddr],
    prev_pid: Option<u32>,
    bin_path: Option<&Path>,
    deadline: Duration,
    waited_for_live_child: bool,
) -> Result<(), String> {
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
    let still_alive = !waited_for_live_child && is_daemon_pid_alive(prev_pid).await;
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
        let _ = tokio::task::spawn_blocking(move || crate::process::force_terminate_pid(pid)).await;
    }
    let remaining = deadline
        .saturating_sub(started.elapsed())
        .max(Duration::from_secs(2));
    wait_for_endpoint_released(endpoint, prev_addrs, prev_pid, bin_path, remaining, false).await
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
            IpcProbe::Starting | IpcProbe::Busy => {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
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
        tokio::time::sleep(Duration::from_millis(100)).await;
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
) -> Result<bool, String> {
    let started = tokio::time::Instant::now();
    let (prev_addrs, prev_pid, admin_addr, confirm) = match probe_ipc_state(endpoint).await {
        IpcProbe::Ready(status) => (
            extract_status_addrs(&status),
            extract_status_pid(&status),
            extract_status_admin_addr(&status),
            true,
        ),
        IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => (Vec::new(), None, None, false),
        IpcProbe::NotRunning => {
            endpoint.cleanup_stale_socket().await;
            return Ok(false);
        }
    };
    let ipc_ok = ipc_request(endpoint, json!({"cmd": "stop"}), IPC_CALL_TIMEOUT)
        .await
        .is_ok();
    if !confirm || !ipc_ok || !confirm_ipc_stop(endpoint, IPC_STOP_CONFIRM_WAIT.min(deadline)).await
    {
        let _ = try_ws_admin_shutdown(
            runtime_dir,
            admin_addr.as_deref(),
            zenpie_api::DEFAULT_ADMIN_PORT,
            zenpie_api::paths::SHUTDOWN,
            WS_SHUTDOWN_TIMEOUT,
        )
        .await;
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
) -> Result<bool, String> {
    let started = tokio::time::Instant::now();
    let ep = Endpoint::for_runtime(runtime_dir);
    let stopped = stop_daemon_on_endpoint(&ep, runtime_dir, bin_path, deadline).await?;
    if !stopped {
        let _ = wait_for_distinct_windows_image_unmapped(
            bin_path,
            deadline.saturating_sub(started.elapsed()),
        )
        .await;
        return Ok(false);
    }
    Ok(true)
}

pub fn stop_daemon_blocking(
    runtime_dir: &Path,
    bin_path: Option<&Path>,
    deadline: Duration,
) -> Result<bool, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(stop_running_daemon(runtime_dir, bin_path, deadline))
}

pub fn query_ipc_peer_pid_blocking(runtime_dir: &Path, name: &str) -> Option<u32> {
    let ep = Endpoint::for_named(runtime_dir, name);
    let raw =
        crate::ipc::call_blocking(&ep, br#"{"cmd":"status"}"#, Duration::from_millis(500)).ok()?;
    let mut val: Value = crate::json::from_slice(&raw).ok()?;
    let ok = crate::ipc::take_envelope_response(&mut val)?.ok()?;
    ok.get("pid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

pub fn quiesce_ipc_peer_blocking(runtime_dir: &Path, name: &str, timeout: Duration) {
    let ep = Endpoint::for_named(runtime_dir, name);
    let pid = query_ipc_peer_pid_blocking(runtime_dir, name);
    let sent =
        crate::ipc::call_blocking_ok(
            &ep,
            br#"{"cmd":"quiesce_for_update"}"#,
            Duration::from_millis(600),
        ) || crate::ipc::call_blocking_ok(&ep, br#"{"cmd":"quit"}"#, Duration::from_millis(600));
    if !sent && pid.is_none() {
        return;
    }
    let started = Instant::now();
    while started.elapsed() < timeout {
        let ipc_up =
            crate::ipc::call_blocking_ok(&ep, br#"{"cmd":"ping"}"#, Duration::from_millis(200));
        let pid_up = pid.is_some_and(|p| {
            p != 0 && p != std::process::id() && crate::ota::replace::is_pid_alive(p)
        });
        if !ipc_up && !pid_up {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some(p) = pid
        && p != 0
        && p != std::process::id()
        && crate::ota::replace::is_pid_alive(p)
    {
        let _ = crate::process::force_terminate_pid(p);
        std::thread::sleep(Duration::from_millis(150));
    }
}
