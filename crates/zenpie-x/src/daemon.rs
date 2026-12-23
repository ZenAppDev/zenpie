use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

pub const DESKTOP_ADMIN_KEY_FILE: &str = "desktop-admin.key";
pub const ALT_ADMIN_KEY_FILE: &str = "admin-key.json";

#[derive(Debug, Deserialize)]
struct StoredAdminSecret {
    secret: String,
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
        data_dir.join(DESKTOP_ADMIN_KEY_FILE),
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

pub async fn try_http_admin_shutdown(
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
    let base = if addr.starts_with("http://") || addr.starts_with("https://") {
        addr.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", addr.trim_end_matches('/'))
    };
    let url = format!("{base}{shutdown_path}");
    let Ok(tls) = crate::tls::client_config_with_options(true, true, &[], false) else {
        return false;
    };
    let Ok(client) = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .timeout(timeout)
        .build()
    else {
        return false;
    };
    client
        .post(url)
        .bearer_auth(secret)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}
