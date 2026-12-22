mod keypool;
mod local_probe;
mod storage;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;

use super::body::Body;
use crate::Capabilities;
use crate::bus::{BoxFuture, PluginError, SlotBus};

pub use keypool::{
    HostKeyPools, KeyLease, KeyOutcome, KeyPoolRegistry, KeyPoolReportHook, PersistedKeyHealth,
};
pub use local_probe::{FsLocalProbe, LocalProbe};
pub use storage::{
    DirStorage, MAX_VOLATILE_BYTES_PER_PLUGIN, MAX_VOLATILE_KEYS_PER_PLUGIN,
    MAX_VOLATILE_VALUE_BYTES, PluginStorage, VOLATILE_CAS_MAGIC, VOLATILE_KEY_PREFIX,
    validate_storage_key,
};

#[derive(Debug)]
pub struct OutboundRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Option<Body>,
    pub timeout: Option<Duration>,
    pub proxy_override: Option<zenpie_x::proxy::ResolvedProxy>,
}

#[derive(Debug)]
pub struct InboundResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Body,
}

pub trait HttpTransport: Send + Sync + 'static {
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HttpPolicy {
    pub allow_plain_http: bool,
    pub allow_private_ip: bool,
}

fn is_local_or_private_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return zenpie_core::net::private_network_destination(ip);
    }
    let lower = host.trim_end_matches('.');
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
        || !lower.contains('.')
}

impl HttpPolicy {
    pub const fn permissive_for_tests() -> Self {
        Self {
            allow_plain_http: true,
            allow_private_ip: true,
        }
    }

    pub fn check(
        &self,
        url: &str,
        caps: &Capabilities,
        granted: &[String],
    ) -> Result<(), PluginError> {
        let parsed = reqwest::Url::parse(url)
            .map_err(|e| PluginError::invalid_input(format!("URL 不合法：{e}")))?;
        match parsed.scheme() {
            "https" | "http" => {}
            other => {
                return Err(PluginError::capability_denied(format!(
                    "只允许 http 或 https，当前为 `{other}`"
                )));
            }
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(PluginError::invalid_input("URL 不允许携带用户名或密码"));
        }
        let raw_host = parsed
            .host_str()
            .ok_or_else(|| PluginError::invalid_input("URL 缺少主机名"))?;
        let unbracketed = raw_host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(raw_host);
        let host = if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            self.check_ip(ip)?;
            ip.to_string()
        } else {
            raw_host.to_ascii_lowercase()
        };
        if parsed.scheme() == "http" && !self.allow_plain_http && !is_local_or_private_host(&host) {
            return Err(PluginError::capability_denied(format!(
                "明文 HTTP 仅允许本地或内网地址，公网主机 `{host}` 需要 HTTPS 或显式开启 allow_plain_http"
            )));
        }
        let allowed = caps
            .http_allow_hosts
            .iter()
            .chain(granted)
            .any(|h| h.eq_ignore_ascii_case(&host));
        if allowed {
            Ok(())
        } else {
            Err(PluginError::capability_denied(format!(
                "主机 `{host}` 不在 http_allow_hosts 白名单内"
            )))
        }
    }

    fn check_ip(&self, ip: IpAddr) -> Result<(), PluginError> {
        let allowed = self.allow_private_ip || zenpie_core::net::allowed_outbound_destination(ip);
        if allowed {
            Ok(())
        } else {
            Err(PluginError::capability_denied(format!(
                "目标地址 `{ip}` 不在允许的网络范围内"
            )))
        }
    }
}

pub trait HostGrants: Send + Sync + 'static {
    fn granted_hosts(&self, plugin_id: &str) -> Vec<String>;
}

pub trait SettingsProvider: Send + Sync + 'static {
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        scope_id: Option<&str>,
    ) -> Result<Value, PluginError>;
}

#[derive(Debug, Default)]
pub struct MemorySettings {
    values: Mutex<BTreeMap<(String, String), Value>>,
}

impl MemorySettings {
    pub fn set(&self, plugin_id: &str, module_id: &str, value: Value) {
        self.values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((plugin_id.to_string(), module_id.to_string()), value);
    }
}

impl SettingsProvider for MemorySettings {
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        _scope_id: Option<&str>,
    ) -> Result<Value, PluginError> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(plugin_id.to_string(), module_id.to_string()))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default())))
    }
}

pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, plugin_id: &str, module_id: &str, event: Value);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    pub plugin_id: String,
    pub level: u8,
    pub target: String,
    pub message: String,
}

pub trait LogSink: Send + Sync + 'static {
    fn log(&self, record: LogRecord);
}

#[derive(Debug, Default)]
pub struct MemorySink {
    logs: Mutex<Vec<LogRecord>>,
    events: Mutex<Vec<(String, String, Value)>>,
}

impl MemorySink {
    pub fn logs(&self) -> Vec<LogRecord> {
        self.logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn events(&self) -> Vec<(String, String, Value)> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub const MEMORY_SINK_CAPACITY: usize = 2000;

fn push_bounded<T>(v: &mut Vec<T>, item: T) {
    if v.len() >= MEMORY_SINK_CAPACITY {
        v.drain(..MEMORY_SINK_CAPACITY / 2);
    }
    v.push(item);
}

impl LogSink for MemorySink {
    fn log(&self, record: LogRecord) {
        push_bounded(
            &mut self.logs.lock().unwrap_or_else(PoisonError::into_inner),
            record,
        );
    }
}

impl EventSink for MemorySink {
    fn emit(&self, plugin_id: &str, module_id: &str, event: Value) {
        push_bounded(
            &mut self.events.lock().unwrap_or_else(PoisonError::into_inner),
            (plugin_id.to_string(), module_id.to_string(), event),
        );
    }
}

#[derive(Clone, Default)]
pub struct HostServices {
    pub http: Option<Arc<dyn HttpTransport>>,
    pub http_private: Option<Arc<dyn HttpTransport>>,
    pub http_policy: HttpPolicy,
    pub host_grants: Option<Arc<dyn HostGrants>>,
    pub settings: Option<Arc<dyn SettingsProvider>>,
    pub events: Option<Arc<dyn EventSink>>,
    pub logs: Option<Arc<dyn LogSink>>,
    pub storage: Option<Arc<dyn PluginStorage>>,
    pub keypools: Option<Arc<dyn KeyPoolRegistry>>,
    pub bus: Option<Arc<SlotBus>>,
    pub local_probe: Option<Arc<dyn LocalProbe>>,
    pub allow_stdio_mcp: bool,
}

impl fmt::Debug for HostServices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostServices")
            .field("http", &self.http.is_some())
            .field("http_private", &self.http_private.is_some())
            .field("http_policy", &self.http_policy)
            .field("host_grants", &self.host_grants.is_some())
            .field("settings", &self.settings.is_some())
            .field("events", &self.events.is_some())
            .field("logs", &self.logs.is_some())
            .field("storage", &self.storage.is_some())
            .field("keypools", &self.keypools.is_some())
            .field("bus", &self.bus.is_some())
            .field("local_probe", &self.local_probe.is_some())
            .field("allow_stdio_mcp", &self.allow_stdio_mcp)
            .finish()
    }
}
