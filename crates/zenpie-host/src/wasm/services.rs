//! 宿主能力服务：宿主导入背后的真实实现（03-plugin-abi.md §3.1 `interface host`）。
//!
//! 运行时只依赖这里的 trait，具体实现由进程装配：`zenpied` 注入纯 Rust `reqwest` 传输与加密存储，
//! 测试注入内存假实现。**能力授权在宿主导入处判定**（core-wasm-abi.md §7 第 5 条），
//! 这些服务只负责「被允许之后怎么做」。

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

// ------------------------------------------------------------------ HTTP

/// 插件发出的 HTTP 请求（WIT `http-request`，请求体已从句柄表取出）。
#[derive(Debug)]
pub struct OutboundRequest {
    /// 方法。
    pub method: String,
    /// 完整 URL。
    pub url: String,
    /// 请求头（值为原始字节）。
    pub headers: Vec<(String, Vec<u8>)>,
    /// 请求体。
    pub body: Option<Body>,
    /// 单次超时。
    pub timeout: Option<Duration>,
}

/// 上游响应（WIT `http-response`，响应体以流交付）。
#[derive(Debug)]
pub struct InboundResponse {
    /// 状态码。
    pub status: u16,
    /// 响应头。
    pub headers: Vec<(String, Vec<u8>)>,
    /// 响应体。
    pub body: Body,
}

/// 受控 HTTP 传输：`http-send` 经授权检查后交给它。
pub trait HttpTransport: Send + Sync + 'static {
    /// 发出请求。
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>>;
}

/// `http-send` 的出站策略（03-plugin-abi.md §7 Stage 5）。默认最严格。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HttpPolicy {
    /// 是否允许明文 `http://`（仅测试与本地开发）。
    pub allow_plain_http: bool,
    /// 是否允许 IP 字面量指向私有、回环或链路本地地址（仅测试）。
    pub allow_private_ip: bool,
}

impl HttpPolicy {
    /// 测试用：允许本地回环上的明文假上游。
    pub const fn permissive_for_tests() -> Self {
        Self {
            allow_plain_http: true,
            allow_private_ip: true,
        }
    }

    /// 核验普通插件 URL：HTTPS、`http_allow_hosts` 白名单（含用户运行期授权的主机 `granted`）与私有 IP 策略。
    ///
    /// 字面量在此复核，网关直连的域名由出站客户端在建立连接前复核。
    pub fn check(
        &self,
        url: &str,
        caps: &Capabilities,
        granted: &[String],
    ) -> Result<(), PluginError> {
        self.check_inner(url, caps, granted, false)
    }

    /// 核验 provider 插件 URL：额外允许白名单内的 HTTP；仅声明 `allow_private_network` 时放行内网。
    pub fn check_provider(
        &self,
        url: &str,
        caps: &Capabilities,
        granted: &[String],
    ) -> Result<(), PluginError> {
        self.check_inner(url, caps, granted, true)
    }

    fn check_inner(
        &self,
        url: &str,
        caps: &Capabilities,
        granted: &[String],
        provider: bool,
    ) -> Result<(), PluginError> {
        let allow_private = provider && caps.allow_private_network;
        let parsed = reqwest::Url::parse(url)
            .map_err(|e| PluginError::invalid_input(format!("URL 不合法：{e}")))?;
        match parsed.scheme() {
            "https" => {}
            "http" if self.allow_plain_http || provider => {}
            other => {
                return Err(PluginError::capability_denied(format!(
                    "只允许 https，当前为 `{other}`"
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
            self.check_ip(ip, allow_private)?;
            ip.to_string()
        } else {
            raw_host.to_ascii_lowercase()
        };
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

    fn check_ip(&self, ip: IpAddr, allow_private: bool) -> Result<(), PluginError> {
        let allowed = self.allow_private_ip
            || zenpie_core::net::public_destination(ip)
            || allow_private && zenpie_core::net::private_network_destination(ip);
        if allowed {
            Ok(())
        } else {
            Err(PluginError::capability_denied(format!(
                "目标地址 `{ip}` 不在允许的网络范围内"
            )))
        }
    }
}

/// 用户在运行期为插件授权的额外主机（例如在 MCP Hub 里添加自建 MCP 服务时一并授权其主机）。
///
/// 这是「人工确认」在运行期的延伸：主机由用户在宿主原生界面里显式添加，插件无法自行扩权。
pub trait HostGrants: Send + Sync + 'static {
    /// 某个插件被授权的额外主机。
    fn granted_hosts(&self, plugin_id: &str) -> Vec<String>;
}

// ------------------------------------------------------------------ 设置 / 事件 / 日志

/// `settings` 导入的数据源。
pub trait SettingsProvider: Send + Sync + 'static {
    /// 读取插件某个模块在某个作用域下的设置 JSON。
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        scope_id: Option<&str>,
    ) -> Result<Value, PluginError>;
}

/// 内存设置表，键为 `(plugin_id, module_id)`；找不到时返回空对象。
#[derive(Debug, Default)]
pub struct MemorySettings {
    values: Mutex<BTreeMap<(String, String), Value>>,
}

impl MemorySettings {
    /// 写入一项设置。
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

/// `emit` 导入的事件去向。
pub trait EventSink: Send + Sync + 'static {
    /// 发布一条插件事件。
    fn emit(&self, plugin_id: &str, module_id: &str, event: Value);
}

/// 插件日志的一条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 级别：0=trace 1=debug 2=info 3=warn 4=error。
    pub level: u8,
    /// 目标。
    pub target: String,
    /// 消息（已打码）。
    pub message: String,
}

/// 插件日志的去向。默认只写 `tracing`；测试可以接一个收集器断言诊断信息。
pub trait LogSink: Send + Sync + 'static {
    /// 记录一条日志。
    fn log(&self, record: LogRecord);
}

/// 收集到内存的日志与事件，测试与诊断用。
#[derive(Debug, Default)]
pub struct MemorySink {
    logs: Mutex<Vec<LogRecord>>,
    events: Mutex<Vec<(String, String, Value)>>,
}

impl MemorySink {
    /// 已收集的日志。
    pub fn logs(&self) -> Vec<LogRecord> {
        self.logs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 已收集的事件 `(plugin_id, module_id, event)`。
    pub fn events(&self) -> Vec<(String, String, Value)> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// [`MemorySink`] 最多保留的日志与事件条数（超出后丢弃最旧的一半）。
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

/// 受控浏览器扩展通道：`browser-list` / `browser-call` / `browser-ext-control` 经 `browser_relay` 权限校验后交给它。
pub trait BrowserRelayService: Send + Sync + 'static {
    /// 列出指定作用域可见的已连接浏览器扩展实例。
    fn list(&self, plugin_id: &str, scope: Value) -> Result<Value, PluginError>;

    /// 向指定连接发送 JSON 请求并等待扩展响应。
    fn call(
        &self,
        plugin_id: &str,
        conn_id: String,
        payload: Value,
        timeout: Duration,
    ) -> BoxFuture<'static, Result<Value, PluginError>>;

    /// 查询或控制扩展资产状态（写出本机目录、获取版本与连接概览等）。
    fn ext_control(
        &self,
        plugin_id: &str,
        cmd: Value,
    ) -> BoxFuture<'static, Result<Value, PluginError>>;
}

// ------------------------------------------------------------------ 装配

/// 一个插件运行时可用的全部宿主服务。缺省的服务对应导入一律返回 `unsupported`。
#[derive(Clone, Default)]
pub struct HostServices {
    /// 默认出站 HTTP；直连时只解析公网地址。
    pub http: Option<Arc<dyn HttpTransport>>,
    /// 声明 `allow_private_network` 的 provider 使用的出站 HTTP，仅额外放行 RFC1918 与 IPv6 ULA。
    pub http_private: Option<Arc<dyn HttpTransport>>,
    /// 出站策略。
    pub http_policy: HttpPolicy,
    /// 用户运行期授权的额外主机。
    pub host_grants: Option<Arc<dyn HostGrants>>,
    /// 设置。
    pub settings: Option<Arc<dyn SettingsProvider>>,
    /// 事件。
    pub events: Option<Arc<dyn EventSink>>,
    /// 日志；缺省只写 `tracing`。
    pub logs: Option<Arc<dyn LogSink>>,
    /// 隔离存储。
    pub storage: Option<Arc<dyn PluginStorage>>,
    /// KeyPool。
    pub keypools: Option<Arc<dyn KeyPoolRegistry>>,
    /// 能力槽位总线（`bus-invoke`）。
    pub bus: Option<Arc<SlotBus>>,
    /// 本地只读探测（仅 `zenpie-agent`）。
    pub local_probe: Option<Arc<dyn LocalProbe>>,
    /// 受控浏览器扩展通道（仅 `zenpie-gateway` 向声明 `browser_relay` 的 `tools` 插件提供）。
    pub browser: Option<Arc<dyn BrowserRelayService>>,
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
            .field("browser", &self.browser.is_some())
            .finish()
    }
}
