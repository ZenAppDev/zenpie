use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::sha256_hex;

use super::SyncError;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeychainChange {
    pub service: String,
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_key: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_apps: Vec<String>,
}

impl fmt::Debug for KeychainChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeychainChange")
            .field("service", &self.service)
            .field("account", &self.account)
            .field("env_key", &self.env_key)
            .field("value", &self.value.as_ref().map(|_| "[REDACTED]"))
            .field("trusted_apps", &self.trusted_apps)
            .finish()
    }
}

impl KeychainChange {
    fn same_entry(&self, service: &str, account: &str) -> bool {
        self.service == service && self.account == account
    }

    fn fingerprint(&self) -> String {
        let mut raw = String::new();
        raw.push_str(self.value.as_deref().unwrap_or_default());
        for app in &self.trusted_apps {
            raw.push('\0');
            raw.push_str(app);
        }
        sha256_hex(raw.as_bytes())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeychainRecord {
    pub service: String,
    pub account: String,
    pub sha256: String,
}

impl KeychainRecord {
    pub fn written(change: &KeychainChange) -> Option<Self> {
        change.value.as_ref()?;
        Some(Self {
            service: change.service.clone(),
            account: change.account.clone(),
            sha256: change.fingerprint(),
        })
    }
}

pub trait KeychainStore: Send + Sync + fmt::Debug {
    fn apply(&self, change: &KeychainChange) -> Result<(), String>;
}

pub fn os_keychain() -> Option<Arc<dyn KeychainStore>> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(MacKeychain))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn denied(msg: impl Into<String>) -> SyncError {
    SyncError::Denied(msg.into())
}

fn http_url(service: &str) -> bool {
    service
        .strip_prefix("http://")
        .or_else(|| service.strip_prefix("https://"))
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

fn under_gateway(service: &str, gateway: Option<&str>) -> bool {
    let Some(base) = gateway.map(|g| g.trim_end_matches('/')) else {
        return false;
    };
    http_url(base)
        && service
            .strip_prefix(base)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn bundle_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

pub(super) fn validate(change: &KeychainChange) -> Result<(), SyncError> {
    let KeychainChange {
        service,
        account,
        value,
        trusted_apps,
        ..
    } = change;
    if service.chars().any(|c| c.is_control() || c.is_whitespace()) || !http_url(service) {
        return Err(denied(format!(
            "钥匙串条目 {service:?} 必须是 http(s) 地址"
        )));
    }
    if account.trim().is_empty() || account.len() > 128 || account.chars().any(char::is_control) {
        return Err(denied(format!("钥匙串账号 {account:?} 不合法")));
    }
    if value
        .as_deref()
        .is_some_and(|v| v.is_empty() || v.chars().any(char::is_control))
    {
        return Err(denied("钥匙串凭据为空或含控制字符"));
    }
    if let Some(app) = trusted_apps.iter().find(|a| !bundle_id(a)) {
        return Err(denied(format!("可信 App 标识 {app:?} 不合法")));
    }
    Ok(())
}

pub(super) fn reconcile(
    planned: Vec<KeychainChange>,
    recorded: &[KeychainRecord],
    gateway: Option<&str>,
    unsync: bool,
) -> Vec<KeychainChange> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut out: Vec<KeychainChange> = Vec::new();
    for change in planned {
        if change.value.is_some() && (unsync || !under_gateway(&change.service, gateway)) {
            continue;
        }
        let rec = recorded
            .iter()
            .find(|r| change.same_entry(&r.service, &r.account));
        let pending = match (&change.value, rec) {
            (Some(_), Some(r)) => r.sha256 != change.fingerprint(),
            (Some(_), None) => true,
            (None, rec) => rec.is_some(),
        };
        seen.push((change.service.clone(), change.account.clone()));
        if pending {
            out.push(change);
        }
    }
    for rec in recorded {
        if seen
            .iter()
            .any(|(s, a)| *s == rec.service && *a == rec.account)
        {
            continue;
        }
        out.push(KeychainChange {
            service: rec.service.clone(),
            account: rec.account.clone(),
            env_key: None,
            value: None,
            trusted_apps: Vec::new(),
        });
    }
    out
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
struct MacKeychain;

#[cfg(target_os = "macos")]
const SECURITY: &str = "/usr/bin/security";

#[cfg(target_os = "macos")]
const SECURITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(target_os = "macos")]
impl KeychainStore for MacKeychain {
    fn apply(&self, change: &KeychainChange) -> Result<(), String> {
        let mut cmd = std::process::Command::new(SECURITY);
        match &change.value {
            Some(value) => {
                cmd.args(["add-internet-password", "-U", "-T", SECURITY]);
                for app in installed_apps(&change.trusted_apps) {
                    cmd.arg("-T").arg(app);
                }
                cmd.args(["-s", &change.service, "-a", &change.account, "-w", value]);
            }
            None => {
                cmd.args([
                    "delete-internet-password",
                    "-s",
                    &change.service,
                    "-a",
                    &change.account,
                ]);
            }
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("{SECURITY}: {e}"))?;
        let action = if change.value.is_some() {
            "写入"
        } else {
            "删除"
        };
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| format!("{SECURITY}: {e}"))? {
                break status;
            }
            if started.elapsed() >= SECURITY_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{action}系统钥匙串超时（{} 秒内没有完成，可能在等待钥匙串授权）",
                    SECURITY_TIMEOUT.as_secs()
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        if status.success() || (change.value.is_none() && status.code() == Some(44)) {
            return Ok(());
        }
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
        }
        Err(format!(
            "{action}系统钥匙串失败（{SECURITY} 退出码 {:?}）：{}",
            status.code(),
            stderr.trim()
        ))
    }
}

#[cfg(target_os = "macos")]
fn installed_apps(bundle_ids: &[String]) -> Vec<String> {
    let mut apps = Vec::new();
    for id in bundle_ids {
        let Ok(out) = std::process::Command::new("/usr/bin/mdfind")
            .arg(format!("kMDItemCFBundleIdentifier == '{id}'"))
            .output()
        else {
            continue;
        };
        for path in String::from_utf8_lossy(&out.stdout).lines() {
            if path.ends_with(".app")
                && std::path::Path::new(path).is_dir()
                && !apps.iter().any(|a| a == path)
            {
                apps.push(path.to_string());
            }
        }
    }
    apps
}
