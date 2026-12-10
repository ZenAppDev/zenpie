//! 宿主能力服务：宿主导入背后的真实实现（03-plugin-abi.md §3.1 `interface host`）。
//!
//! 运行时只依赖这里的 trait，具体实现由进程装配：`zenpied` 注入纯 Rust `reqwest` 传输与加密存储，
//! 测试注入内存假实现。**能力授权在宿主导入处判定**（core-wasm-abi.md §7 第 5 条），
//! 这些服务只负责「被允许之后怎么做」。

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;

use super::body::Body;
use crate::Capabilities;
use crate::bus::{BoxFuture, ErrorCode, PluginError, SlotBus};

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
        let parsed = url::Url::parse(url)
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
        let host = match parsed.host() {
            Some(url::Host::Domain(d)) => d.to_ascii_lowercase(),
            Some(url::Host::Ipv4(ip)) => {
                self.check_ip(IpAddr::V4(ip), allow_private)?;
                ip.to_string()
            }
            Some(url::Host::Ipv6(ip)) => {
                self.check_ip(IpAddr::V6(ip), allow_private)?;
                ip.to_string()
            }
            None => return Err(PluginError::invalid_input("URL 缺少主机名")),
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

// ------------------------------------------------------------------ 存储

/// 易失内存存储键前缀：仅存于宿主进程内存，绝不落盘至 `data/`（03-plugin-abi.md §6.1）。
pub const VOLATILE_KEY_PREFIX: &str = "mem.";

/// 可选原子版本比较（CAS）帧魔数（8 字节，首字节 `0x00` 不会与合法 UTF-8 / JSON 冲突）。
pub const VOLATILE_CAS_MAGIC: &[u8; 8] = b"\x00ZPCAS01";

/// 单条易失键值大小上限（1 MiB）。
pub const MAX_VOLATILE_VALUE_BYTES: usize = 1 << 20;

/// 单插件易失键数量上限（4,096 个）。
pub const MAX_VOLATILE_KEYS_PER_PLUGIN: usize = 4_096;

/// 单插件易失存储总字节上限（16 MiB）。
pub const MAX_VOLATILE_BYTES_PER_PLUGIN: usize = 16 << 20;

/// 插件隔离 KV 存储（`capabilities.storage = true` 时开放）。
pub trait PluginStorage: Send + Sync + 'static {
    /// 读；键不存在返回 `None`。
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError>;
    /// 写（覆盖）。
    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError>;
    /// 删除；键不存在视为成功。
    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError>;
    /// 清空指定插件的全部 `mem.*` 易失内存键；持久化键不受影响。
    fn clear_volatile(&self, _plugin_id: &str) {}
}

/// 键名约束：1–128 字节，只允许 `[A-Za-z0-9._-]`，不允许以 `.` 开头（防 `..` 与隐藏文件）。
pub fn validate_storage_key(key: &str) -> Result<(), PluginError> {
    let ok = !key.is_empty()
        && key.len() <= 128
        && !key.starts_with('.')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(PluginError::invalid_input(format!(
            "存储键 `{key}` 不合法：1–128 字节，只允许字母、数字与 . _ -，且不能以 . 开头"
        )))
    }
}

#[derive(Debug, Default)]
struct VolatileEntry {
    version: u64,
    cas_framed: bool,
    payload: Vec<u8>,
}

#[derive(Debug, Default)]
struct PluginVolatileStore {
    entries: BTreeMap<String, VolatileEntry>,
    total_bytes: usize,
}

/// 落在 `<plugins-dir>/<id>/data/` 下的文件存储（03-plugin-abi.md §6.1）；每个键一个文件，原子写入。
///
/// 以 `mem.` 开头的键直接读写宿主进程内的隔离内存表（跨并发实例共享，绝不落盘，支持可选 `\x00ZPCAS01` 乐观 CAS 帧）。
#[derive(Debug, Clone)]
pub struct DirStorage {
    plugins_dir: PathBuf,
    volatile: Arc<Mutex<BTreeMap<String, PluginVolatileStore>>>,
}

impl DirStorage {
    /// 以插件根目录构造。
    pub fn new(plugins_dir: impl Into<PathBuf>) -> Self {
        Self {
            plugins_dir: plugins_dir.into(),
            volatile: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn path(&self, plugin_id: &str, key: &str) -> PathBuf {
        self.plugins_dir.join(plugin_id).join("data").join(key)
    }

    fn is_volatile(key: &str) -> bool {
        key.starts_with(VOLATILE_KEY_PREFIX)
    }

    fn read_volatile(&self, plugin_id: &str, key: &str) -> Option<Vec<u8>> {
        let map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.get(plugin_id)?.entries.get(key)?;
        if entry.cas_framed {
            let mut framed = Vec::with_capacity(16 + entry.payload.len());
            framed.extend_from_slice(VOLATILE_CAS_MAGIC);
            framed.extend_from_slice(&entry.version.to_le_bytes());
            framed.extend_from_slice(&entry.payload);
            Some(framed)
        } else {
            Some(entry.payload.clone())
        }
    }

    fn write_volatile(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        let (expected_ver, cas_framed, payload) =
            if data.len() >= VOLATILE_CAS_MAGIC.len() && &data[..8] == VOLATILE_CAS_MAGIC {
                if data.len() < 16 {
                    return Err(PluginError::invalid_input(
                        "易失存储 CAS 帧长度不足 16 字节",
                    ));
                }
                let mut ver_bytes = [0u8; 8];
                ver_bytes.copy_from_slice(&data[8..16]);
                (Some(u64::from_le_bytes(ver_bytes)), true, &data[16..])
            } else {
                (None, false, data)
            };

        if payload.len() > MAX_VOLATILE_VALUE_BYTES {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单个 mem.* 值超过 {MAX_VOLATILE_VALUE_BYTES} 字节上限"),
            ));
        }

        let mut map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let store = map.entry(plugin_id.to_string()).or_default();
        let (actual_ver, old_len, existed) = match store.entries.get(key) {
            Some(e) => (e.version, e.payload.len(), true),
            None => (0, 0, false),
        };
        if let Some(expected) = expected_ver
            && actual_ver != expected
        {
            return Err(PluginError::new(
                ErrorCode::StateMismatch,
                "易失存储键并发版本冲突",
            ));
        }
        if !existed && store.entries.len() >= MAX_VOLATILE_KEYS_PER_PLUGIN {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件 mem.* 键数超过 {MAX_VOLATILE_KEYS_PER_PLUGIN} 上限"),
            ));
        }
        let new_total = store
            .total_bytes
            .saturating_sub(old_len)
            .saturating_add(payload.len());
        if new_total > MAX_VOLATILE_BYTES_PER_PLUGIN {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件 mem.* 总字节超过 {MAX_VOLATILE_BYTES_PER_PLUGIN} 上限"),
            ));
        }
        store.entries.insert(
            key.to_string(),
            VolatileEntry {
                version: actual_ver.wrapping_add(1),
                cas_framed,
                payload: payload.to_vec(),
            },
        );
        store.total_bytes = new_total;
        Ok(())
    }

    fn delete_volatile(&self, plugin_id: &str, key: &str) {
        let mut map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let remove_plugin = if let Some(store) = map.get_mut(plugin_id) {
            if let Some(old) = store.entries.remove(key) {
                store.total_bytes = store.total_bytes.saturating_sub(old.payload.len());
            }
            store.entries.is_empty()
        } else {
            false
        };
        if remove_plugin {
            map.remove(plugin_id);
        }
    }
}

fn io_err(e: &std::io::Error) -> PluginError {
    PluginError::internal(format!("存储 IO 失败：{e}"))
}

impl PluginStorage for DirStorage {
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            return Ok(self.read_volatile(plugin_id, key));
        }
        match std::fs::read(self.path(plugin_id, key)) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(&e)),
        }
    }

    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            return self.write_volatile(plugin_id, key, data);
        }
        zenpie_x::atomic_write(&self.path(plugin_id, key), data).map_err(|e| io_err(&e))
    }

    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            self.delete_volatile(plugin_id, key);
            return Ok(());
        }
        zenpie_x::remove_if_exists(&self.path(plugin_id, key)).map_err(|e| io_err(&e))
    }

    fn clear_volatile(&self, plugin_id: &str) {
        self.volatile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(plugin_id);
    }
}

// ------------------------------------------------------------------ KeyPool

/// 从池里领到的一把 Key。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLease {
    /// 池内稳定标识（可以写日志）。
    pub key_id: String,
    /// Key 明文（只交给插件，不写日志）。
    pub secret: String,
}

/// 插件回报的一次 Key 使用结果（`keypool-report` 的 `outcome`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// 成功。
    Ok,
    /// `429` / 额度耗尽，带上游建议的等待。
    RateLimited(Option<Duration>),
    /// `5xx` / 超时等暂时性错误。
    TransientError,
    /// `401` / `403` 凭证失效。
    Unauthorized,
}

impl KeyOutcome {
    /// 解析线上形态 `{"outcome": "...", "retry-after-ms": n}`；不认识的结果按暂时性错误处理。
    pub fn from_wire(value: &Value) -> Self {
        let retry = value
            .get("retry-after-ms")
            .and_then(Value::as_u64)
            .map(Duration::from_millis);
        match value.get("outcome").and_then(Value::as_str) {
            Some("ok") => KeyOutcome::Ok,
            Some("rate-limited" | "quota-exhausted") => KeyOutcome::RateLimited(retry),
            Some("unauthorized") => KeyOutcome::Unauthorized,
            _ => KeyOutcome::TransientError,
        }
    }
}

/// 宿主 KeyPool 注册表：池按插件隔离，插件只能领自己的池。
pub trait KeyPoolRegistry: Send + Sync + 'static {
    /// 领一把健康 Key。
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError>;
    /// 回报使用结果，驱动冷却状态机。
    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome);
    /// 日志打码：把活跃池里出现的 Key 明文替换掉（03-plugin-abi.md §2.3「凭证保护」）。
    fn redact(&self, text: &str) -> String {
        text.to_string()
    }
}

struct PoolEntry {
    pool: zenpie_core::KeyPool,
    secrets: BTreeMap<u64, String>,
}

/// KeyPool 上报事件回调：参数依次为 `(plugin_id, pool_id, key_id, outcome)`。
pub type KeyPoolReportHook = Arc<dyn Fn(&str, &str, &str, KeyOutcome) + Send + Sync + 'static>;

/// 持久化到 `state/keypool-health.json` 的单把 Key 健康记录（11-persistence-and-caching.md §3.2）。
///
/// **安全约束**：严禁包含任何明文凭据，仅记录标识与冷却/失效状态。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedKeyHealth {
    /// 所属插件 id。
    pub plugin_id: String,
    /// 池 id。
    pub pool_id: String,
    /// Key 稳定 id。
    pub key_id: u64,
    /// 状态：`cooldown` 或 `invalid`。
    pub status: String,
    /// 冷却截止时间（Unix 毫秒，仅 `cooldown` 有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_unix_ms: Option<u64>,
    /// 连续失败次数。
    #[serde(default)]
    pub consecutive_failures: u32,
}

/// 基于 [`zenpie_core::KeyPool`] 的注册表。
#[derive(Default)]
pub struct HostKeyPools {
    pools: Mutex<BTreeMap<(String, String), Arc<PoolEntry>>>,
    on_report: Mutex<Option<KeyPoolReportHook>>,
    on_change: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl fmt::Debug for HostKeyPools {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("HostKeyPools")
            .field("pools", &pools.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl HostKeyPools {
    /// 注册健康状态变更回调（供 `zenpied` 触发 1s 防抖落盘至 `state/keypool-health.json`）。
    pub fn set_on_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(cb);
    }

    fn notify_change(&self) {
        let cb = self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// 为插件登记一个池。`keys` 为 `(配置, 明文)`，配置里的 `KeyId` 作为对外 `key-id`。
    pub fn insert(
        &self,
        plugin_id: &str,
        pool_id: &str,
        config: zenpie_core::PoolConfig,
        keys: Vec<(zenpie_core::KeySlot, String)>,
        clock: Arc<dyn zenpie_core::Clock>,
    ) {
        let secrets = keys
            .iter()
            .map(|(slot, s)| (slot.id.0, s.clone()))
            .collect();
        let slots = keys.into_iter().map(|(slot, _)| slot).collect();
        let entry = PoolEntry {
            pool: zenpie_core::KeyPool::new(config, slots, clock),
            secrets,
        };
        self.pools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                (plugin_id.to_string(), pool_id.to_string()),
                Arc::new(entry),
            );
    }

    /// 移除一个 KeyPool（立即释放内存中的明文缓存），返回该池是否存在。
    pub fn remove(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.pools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(plugin_id.to_string(), pool_id.to_string()))
            .is_some()
    }

    /// 仅保留满足条件的池，用于配置变更后清理已删除池的内存明文。
    pub fn retain_pools<F>(&self, mut keep: F)
    where
        F: FnMut(&str, &str) -> bool,
    {
        self.pools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(plugin_id, pool_id), _| keep(plugin_id, pool_id));
    }

    /// 将指定 Key 的运行态健康状态重置为健康（例如凭据轮换后清除 `invalid`/`cooldown`）。
    pub fn reset_key_health(&self, plugin_id: &str, pool_id: &str, key_id: u64) -> bool {
        let Some(entry) = self.entry(plugin_id, pool_id) else {
            return false;
        };
        entry.pool.reset_health(zenpie_core::KeyId(key_id));
        self.notify_change();
        true
    }

    fn entry(&self, plugin_id: &str, pool_id: &str) -> Option<Arc<PoolEntry>> {
        self.pools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(plugin_id.to_string(), pool_id.to_string()))
            .cloned()
    }

    /// 某个池的健康快照。
    pub fn snapshot(&self, plugin_id: &str, pool_id: &str) -> Vec<zenpie_core::KeySlot> {
        self.entry(plugin_id, pool_id)
            .map(|e| e.pool.snapshot())
            .unwrap_or_default()
    }

    /// 登记 `keypool-report` 回报后的观察回调（供观察者总线发射 `keypool.outcome` 事件）。
    pub fn set_on_report(&self, hook: KeyPoolReportHook) {
        *self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// 导出全部处于冷却或失效态的 Key 健康快照（绝不含任何明文凭据）。
    pub fn export_health(&self, now_unix_ms: u64) -> Vec<PersistedKeyHealth> {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        for ((plugin_id, pool_id), entry) in pools.iter() {
            for slot in entry.pool.snapshot() {
                match slot.health() {
                    zenpie_core::Health::Invalid => out.push(PersistedKeyHealth {
                        plugin_id: plugin_id.clone(),
                        pool_id: pool_id.clone(),
                        key_id: slot.id.0,
                        status: "invalid".into(),
                        cooldown_until_unix_ms: None,
                        consecutive_failures: entry.pool.consecutive_failures(slot.id),
                    }),
                    zenpie_core::Health::Cooldown => {
                        if let Some(rem) = entry.pool.remaining_cooldown(slot.id) {
                            let rem_ms = u64::try_from(rem.as_millis()).unwrap_or(u64::MAX);
                            out.push(PersistedKeyHealth {
                                plugin_id: plugin_id.clone(),
                                pool_id: pool_id.clone(),
                                key_id: slot.id.0,
                                status: "cooldown".into(),
                                cooldown_until_unix_ms: Some(now_unix_ms.saturating_add(rem_ms)),
                                consecutive_failures: entry.pool.consecutive_failures(slot.id),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// 从持久化记录恢复所有池的未过期冷却与失效状态（已过期冷却记录自动跳过）。
    pub fn restore_health(&self, records: &[PersistedKeyHealth], now_unix_ms: u64) {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        for rec in records {
            let Some(entry) = pools.get(&(rec.plugin_id.clone(), rec.pool_id.clone())) else {
                continue;
            };
            match rec.status.as_str() {
                "invalid" => entry.pool.restore_health(
                    zenpie_core::KeyId(rec.key_id),
                    zenpie_core::Health::Invalid,
                    None,
                    rec.consecutive_failures,
                ),
                "cooldown" => {
                    if let Some(until) = rec.cooldown_until_unix_ms
                        && until > now_unix_ms
                    {
                        let rem = Duration::from_millis(until - now_unix_ms);
                        entry.pool.restore_health(
                            zenpie_core::KeyId(rec.key_id),
                            zenpie_core::Health::Cooldown,
                            Some(rem),
                            rec.consecutive_failures,
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

impl KeyPoolRegistry for HostKeyPools {
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError> {
        let entry = self.entry(plugin_id, pool_id).ok_or_else(|| {
            PluginError::invalid_input(format!(
                "插件 `{plugin_id}` 没有名为 `{pool_id}` 的 KeyPool"
            ))
        })?;
        let id = entry.pool.acquire().map_err(|e| match e {
            zenpie_core::AcquireError::Exhausted => {
                PluginError::new(ErrorCode::QuotaExhausted, e.to_string())
            }
            _ => PluginError::new(ErrorCode::NeedsReauth, e.to_string()),
        })?;
        let secret = entry
            .secrets
            .get(&id.0)
            .cloned()
            .ok_or_else(|| PluginError::internal("KeyPool 缺少明文"))?;
        Ok(KeyLease {
            key_id: id.0.to_string(),
            secret,
        })
    }

    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome) {
        let (Some(entry), Ok(id)) = (self.entry(plugin_id, pool_id), key_id.parse::<u64>()) else {
            return;
        };
        let report = match outcome {
            KeyOutcome::Ok => zenpie_core::Report::Success,
            KeyOutcome::RateLimited(retry_after) => zenpie_core::Report::Cooling { retry_after },
            KeyOutcome::TransientError => zenpie_core::Report::Cooling { retry_after: None },
            KeyOutcome::Unauthorized => zenpie_core::Report::InvalidCredential,
        };
        entry.pool.report(zenpie_core::KeyId(id), report);
        let hook = self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = hook {
            cb(plugin_id, pool_id, key_id, outcome);
        }
        self.notify_change();
    }

    fn redact(&self, text: &str) -> String {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = text.to_string();
        for entry in pools.values() {
            for secret in entry.secrets.values() {
                if secret.len() >= 4 && out.contains(secret.as_str()) {
                    out = out.replace(secret.as_str(), "••••");
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------------ 本地只读探测

/// `host-local-probe` 的实现（仅 `zenpie-agent` 本地加载器注入，§3.1）。
pub trait LocalProbe: Send + Sync + 'static {
    /// 路径是否存在。
    fn path_exists(&self, caps: &Capabilities, virtual_path: &str) -> Result<bool, PluginError>;
    /// 读文本文件（截断到 `max_bytes`）；不存在返回 `None`。
    fn read_text_file(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
        max_bytes: u32,
    ) -> Result<Option<String>, PluginError>;
    /// 列目录。
    fn list_dir(&self, caps: &Capabilities, virtual_path: &str)
    -> Result<Vec<String>, PluginError>;
    /// 在 `PATH` 里找二进制；找不到返回 `None`。
    fn probe_binary(&self, caps: &Capabilities, binary: &str)
    -> Result<Option<Value>, PluginError>;
}

/// 虚拟路径的根。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VirtualRoot {
    Home,
    Config,
    Workspace,
    /// 只读技能库根目录（`<data>/skills/`，仅 `skills` 槽位插件只读懒读使用）。
    ZenpieSkills,
}

fn split_virtual(p: &str) -> Option<(VirtualRoot, &str)> {
    for (prefix, root) in [
        ("$HOME", VirtualRoot::Home),
        ("~", VirtualRoot::Home),
        ("$CONFIG_DIR", VirtualRoot::Config),
        ("$WORKSPACE", VirtualRoot::Workspace),
        ("$ZENPIE_SKILLS", VirtualRoot::ZenpieSkills),
    ] {
        if p == prefix {
            return Some((root, ""));
        }
        if let Some(rest) = p.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) {
            return Some((root, rest));
        }
    }
    None
}

/// 以真实文件系统实现的只读探测，按 `agent_paths` 白名单与规范化后的真实路径守门（§7 Stage 5）。
#[derive(Debug, Clone)]
pub struct FsLocalProbe {
    home: PathBuf,
    config_dir: PathBuf,
    local_app_data: PathBuf,
    allow_system_app_dirs: bool,
    workspace: Option<PathBuf>,
    skills_dir: Option<PathBuf>,
    path_env: Option<std::ffi::OsString>,
}

/// 平台配置目录：Windows `%APPDATA%`；其余平台 `$XDG_CONFIG_HOME` 或 `~/.config`
/// （opencode、zed 等 CLI 工具在 macOS 上同样使用 `~/.config`）。
fn default_config_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(a);
        }
        return home.join("AppData/Roaming");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
}

fn default_local_app_data_dir(home: &Path) -> PathBuf {
    if cfg!(windows)
        && let Some(a) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())
    {
        return PathBuf::from(a);
    }
    home.join("AppData").join("Local")
}

impl FsLocalProbe {
    /// 以指定的 `$HOME` 构造（测试传沙箱目录，严禁触碰真实用户目录）。
    pub fn new(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = home.join(".zenpie/data/skills");
        Self {
            config_dir: home.join(".config"),
            local_app_data: home.join("AppData").join("Local"),
            allow_system_app_dirs: false,
            home,
            workspace: None,
            skills_dir: Some(skills_dir),
            path_env: std::env::var_os("PATH"),
        }
    }

    /// 以当前用户真实目录构造（`$CONFIG_DIR` 按平台规则解析）。生产路径专用。
    pub fn for_current_user(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        let skills_dir = zenpie_x::dirs::Dirs::resolve(None)
            .map(|d| d.data.join("skills"))
            .unwrap_or_else(|_| home.join(".zenpie/data/skills"));
        Self {
            config_dir: default_config_dir(&home),
            local_app_data: default_local_app_data_dir(&home),
            allow_system_app_dirs: true,
            skills_dir: Some(skills_dir),
            ..Self::new(home)
        }
    }

    /// Standard non-PATH executable install locations for whitelisted binaries.
    ///
    /// Strictly checks executable binary files only — NEVER inspects config directories or
    /// config files so leftover/third-party configs can never trigger false positives.
    fn standard_binary_candidates(&self, binary: &str, exts: &[String]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let push_in = |out: &mut Vec<PathBuf>, dir: PathBuf| {
            for ext in exts {
                out.push(dir.join(format!("{binary}{ext}")));
            }
        };
        match binary {
            "zed" => {
                if cfg!(windows) {
                    out.push(
                        self.local_app_data
                            .join("Programs")
                            .join("Zed")
                            .join("bin")
                            .join("Zed.exe"),
                    );
                    out.push(
                        self.local_app_data
                            .join("Programs")
                            .join("Zed")
                            .join("Zed.exe"),
                    );
                } else if cfg!(target_os = "macos") && self.allow_system_app_dirs {
                    out.push(PathBuf::from("/Applications/Zed.app/Contents/MacOS/cli"));
                }
                push_in(&mut out, self.home.join(".local").join("bin"));
            }
            "pi" => {
                push_in(&mut out, self.home.join(".pi").join("agent").join("bin"));
                push_in(&mut out, self.home.join(".local").join("bin"));
            }
            "claude" => {
                push_in(&mut out, self.home.join(".local").join("bin"));
                push_in(&mut out, self.home.join(".claude").join("local"));
            }
            "opencode" => {
                push_in(&mut out, self.home.join(".opencode").join("bin"));
                push_in(&mut out, self.home.join(".local").join("bin"));
            }
            "codex" | "dsh" => {
                push_in(&mut out, self.home.join(".local").join("bin"));
            }
            _ => {}
        }
        out
    }

    /// 覆盖 `$ZENPIE_SKILLS` 技能库根目录（只读，供 `zenpie-agent` 按实际 `<data>/skills` 绑定）。
    #[must_use]
    pub fn with_skills_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.skills_dir = Some(dir.into());
        self
    }

    /// 覆盖 `$CONFIG_DIR`。
    #[must_use]
    pub fn with_config_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config_dir = dir.into();
        self
    }

    /// 设置 `$WORKSPACE`（Project Profile 的项目根目录）；未设置时 `$WORKSPACE/...` 一律拒绝。
    #[must_use]
    pub fn with_workspace(mut self, dir: Option<PathBuf>) -> Self {
        self.workspace = dir;
        self
    }

    /// 覆盖 `PATH`（测试用）。
    #[must_use]
    pub fn with_path_env(mut self, path: Option<std::ffi::OsString>) -> Self {
        self.path_env = path;
        self
    }

    /// 把 `$HOME/` / `~/` / `$CONFIG_DIR/` / `$WORKSPACE/` / `$ZENPIE_SKILLS/` 开头的虚拟路径展开成真实路径；拒绝 `..` 与绝对路径。
    fn expand(&self, virtual_path: &str) -> Result<PathBuf, PluginError> {
        let (base, rest) = split_virtual(virtual_path).ok_or_else(|| {
            PluginError::invalid_input(
                "虚拟路径必须以 $HOME/、~/、$CONFIG_DIR/、$WORKSPACE/ 或 $ZENPIE_SKILLS/ 开头",
            )
        })?;
        let base = match base {
            VirtualRoot::Home => self.home.clone(),
            VirtualRoot::Config => self.config_dir.clone(),
            VirtualRoot::Workspace => self.workspace.clone().ok_or_else(|| {
                PluginError::capability_denied("当前没有打开项目（$WORKSPACE 未设置）")
            })?,
            VirtualRoot::ZenpieSkills => self.skills_dir.clone().ok_or_else(|| {
                PluginError::capability_denied("技能库只读目录（$ZENPIE_SKILLS）未配置")
            })?,
        };
        let rel = Path::new(rest);
        if rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(PluginError::invalid_input("虚拟路径不允许 .. 或绝对路径"));
        }
        Ok(base.join(rel))
    }

    /// 白名单前缀：`$HOME/.codex/**` → `<home>/.codex`。
    fn allowed_roots(&self, caps: &Capabilities) -> Vec<PathBuf> {
        caps.agent_paths
            .iter()
            .filter_map(|p| {
                let trimmed = p.trim_end_matches("/**").trim_end_matches("/*");
                self.expand(trimmed).ok()
            })
            .collect()
    }

    /// 核验并返回规范化后的真实路径；不存在时返回 `Ok(None)`。
    ///
    /// 先在规范化之前比一次（防 `..`），再对存在的路径 `canonicalize` 后比一次（防符号链接逃逸）。
    fn resolve(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<Option<PathBuf>, PluginError> {
        let path = self.expand(virtual_path)?;
        let roots = self.allowed_roots(caps);
        if !roots.iter().any(|r| path.starts_with(r)) {
            return Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 不在 agent_paths 白名单内"
            )));
        }
        let real = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(&e)),
        };
        let real_roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        if real_roots.iter().any(|r| real.starts_with(r)) {
            Ok(Some(real))
        } else {
            Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 解析到白名单之外（符号链接逃逸）"
            )))
        }
    }
}

/// 规范化路径；不存在的尾段原样拼回（它们还不存在，不可能是符号链接）。
fn canonical_lenient(path: &Path) -> std::io::Result<PathBuf> {
    let mut rest = Vec::new();
    let mut cur = path;
    loop {
        match std::fs::canonicalize(cur) {
            Ok(base) => {
                let mut out = base;
                for seg in rest.iter().rev() {
                    out.push(seg);
                }
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let name = cur
                    .file_name()
                    .ok_or_else(|| std::io::Error::other("路径没有可规范化的祖先"))?;
                rest.push(name.to_os_string());
                cur = cur
                    .parent()
                    .ok_or_else(|| std::io::Error::other("路径没有可规范化的祖先"))?;
            }
            Err(e) => return Err(e),
        }
    }
}

impl FsLocalProbe {
    /// 写入前的白名单复核：返回真实路径（目标或父目录可以尚不存在）。
    ///
    /// 与只读探测同样两次比较：展开后的字面路径必须在白名单前缀内（防 `..`），
    /// 已存在部分规范化后也必须在规范化的白名单前缀内（防符号链接逃逸）。
    pub fn resolve_for_write(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<PathBuf, PluginError> {
        if matches!(
            split_virtual(virtual_path),
            Some((VirtualRoot::ZenpieSkills, _))
        ) {
            return Err(PluginError::capability_denied(
                "`$ZENPIE_SKILLS/` 仅允许只读访问，禁止写入",
            ));
        }
        let path = self.expand(virtual_path)?;
        // (根, 是否目录通配)：通配条目只放行其下的路径，精确条目只放行它自己
        let entries: Vec<(PathBuf, bool)> = caps
            .agent_paths
            .iter()
            .filter_map(|p| {
                let glob = p.ends_with("/**") || p.ends_with("/*");
                let trimmed = p.trim_end_matches("/**").trim_end_matches("/*");
                self.expand(trimmed).ok().map(|r| (r, glob))
            })
            .collect();
        let allowed = |p: &Path, r: &Path, glob: bool| {
            if glob {
                p.starts_with(r) && p != r
            } else {
                p == r
            }
        };
        if !entries.iter().any(|(r, g)| allowed(&path, r, *g)) {
            return Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 不在 agent_paths 白名单内"
            )));
        }
        let real = canonical_lenient(&path).map_err(|e| io_err(&e))?;
        let real_entries: Vec<(PathBuf, bool)> = entries
            .iter()
            .filter_map(|(r, g)| canonical_lenient(r).ok().map(|r| (r, *g)))
            .collect();
        if real_entries.iter().any(|(r, g)| allowed(&real, r, *g)) {
            Ok(real)
        } else {
            Err(PluginError::capability_denied(format!(
                "`{virtual_path}` 解析到白名单之外（符号链接逃逸）"
            )))
        }
    }
}

impl LocalProbe for FsLocalProbe {
    fn path_exists(&self, caps: &Capabilities, virtual_path: &str) -> Result<bool, PluginError> {
        Ok(self.resolve(caps, virtual_path)?.is_some())
    }

    fn read_text_file(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
        max_bytes: u32,
    ) -> Result<Option<String>, PluginError> {
        let Some(real) = self.resolve(caps, virtual_path)? else {
            return Ok(None);
        };
        let bytes = std::fs::read(&real).map_err(|e| io_err(&e))?;
        let end = bytes.len().min(max_bytes as usize);
        Ok(Some(String::from_utf8_lossy(&bytes[..end]).into_owned()))
    }

    fn list_dir(
        &self,
        caps: &Capabilities,
        virtual_path: &str,
    ) -> Result<Vec<String>, PluginError> {
        let Some(real) = self.resolve(caps, virtual_path)? else {
            return Ok(Vec::new());
        };
        let mut names: Vec<String> = std::fs::read_dir(&real)
            .map_err(|e| io_err(&e))?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        Ok(names)
    }

    fn probe_binary(
        &self,
        caps: &Capabilities,
        binary: &str,
    ) -> Result<Option<Value>, PluginError> {
        if !caps.probe_binaries.iter().any(|b| b == binary) {
            return Err(PluginError::capability_denied(format!(
                "`{binary}` 不在 probe_binaries 白名单内"
            )));
        }
        // M0 只定位、不执行：执行外部二进制取版本号需要子进程回收与超时（zenpie-x，M2）。
        let exts: Vec<String> = if cfg!(windows) {
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
                .split(';')
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec![String::new()]
        };
        if let Some(path_env) = &self.path_env {
            for dir in std::env::split_paths(path_env) {
                for ext in &exts {
                    let candidate = dir.join(format!("{binary}{ext}"));
                    if candidate.is_file() {
                        return Ok(Some(serde_json::json!({
                            "name": binary,
                            "path": candidate.display().to_string(),
                        })));
                    }
                }
            }
        }
        for candidate in self.standard_binary_candidates(binary, &exts) {
            if candidate.is_file() {
                return Ok(Some(serde_json::json!({
                    "name": binary,
                    "path": candidate.display().to_string(),
                })));
            }
        }
        Ok(None)
    }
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
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(hosts: &[&str]) -> Capabilities {
        Capabilities {
            http_allow_hosts: hosts.iter().map(|s| s.to_string()).collect(),
            ..Capabilities::default()
        }
    }

    #[test]
    fn http_policy_enforces_allowlist_scheme_and_private_ip() {
        let strict = HttpPolicy::default();
        let c = caps(&["api.tavily.com", "127.0.0.1"]);
        assert!(
            strict
                .check("https://api.tavily.com/search", &c, &[])
                .is_ok()
        );
        assert!(
            strict
                .check("https://API.Tavily.com/search", &c, &[])
                .is_ok()
        );
        let deny = |r: Result<(), PluginError>| r.expect_err("must deny").code;
        assert_eq!(
            deny(strict.check("https://evil.com/", &c, &[])),
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            deny(strict.check("http://api.tavily.com/", &c, &[])),
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            deny(strict.check("https://127.0.0.1/", &c, &[])),
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            deny(strict.check("https://u:p@api.tavily.com/", &c, &[])),
            ErrorCode::InvalidInput
        );
        assert_eq!(
            deny(strict.check("not a url", &c, &[])),
            ErrorCode::InvalidInput
        );
        assert!(
            HttpPolicy::permissive_for_tests()
                .check("http://127.0.0.1:8080/x", &c, &[])
                .is_ok()
        );
    }

    #[test]
    fn provider_http_keeps_allowlist_and_private_ip_guards() {
        let strict = HttpPolicy::default();
        let c = caps(&["plain.example.com", "127.0.0.1"]);
        let granted = vec!["granted.example.com".to_string()];

        assert!(
            strict
                .check_provider("http://plain.example.com/v1/chat", &c, &[])
                .is_ok()
        );
        assert!(
            strict
                .check_provider("http://granted.example.com/v1/chat", &c, &granted)
                .is_ok()
        );
        assert!(
            strict
                .check("http://plain.example.com/v1/chat", &c, &[])
                .is_err(),
            "普通插件仍只允许 HTTPS"
        );
        assert!(
            strict
                .check_provider("http://evil.example.com/v1/chat", &c, &granted)
                .is_err(),
            "provider 仍受主机白名单约束"
        );
        assert!(
            strict
                .check_provider("http://127.0.0.1:11434/v1/chat", &c, &[])
                .is_err(),
            "未声明能力时不得绕过私有 IP 防护"
        );
        let mut private = c;
        private.allow_private_network = true;
        private.http_allow_hosts.extend(
            [
                "10.58.131.197",
                "172.16.1.10",
                "192.168.1.10",
                "fd12:3456::1",
                "169.254.169.254",
                "::1",
                "fe80::1",
            ]
            .map(str::to_string),
        );
        for url in [
            "http://10.58.131.197/v1/chat",
            "http://172.16.1.10/v1/chat",
            "http://192.168.1.10/v1/chat",
            "http://[fd12:3456::1]/v1/chat",
        ] {
            assert!(
                strict.check_provider(url, &private, &[]).is_ok(),
                "显式声明后允许白名单 RFC1918/ULA：{url}"
            );
        }
        for url in [
            "http://127.0.0.1:11434/v1/chat",
            "http://[::1]:11434/v1/chat",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]/v1/chat",
        ] {
            assert!(
                strict.check_provider(url, &private, &[]).is_err(),
                "回环和链路本地地址必须继续拒绝：{url}"
            );
        }
        assert!(
            strict
                .check("https://10.58.131.197/v1/chat", &private, &[])
                .is_err(),
            "非 provider 不得复用内网能力"
        );
    }

    #[test]
    fn storage_keys_are_constrained() {
        assert!(validate_storage_key("state.json").is_ok());
        for bad in ["", "../x", ".hidden", "a/b", "a\\b", &"x".repeat(129)] {
            assert!(validate_storage_key(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn key_outcome_parsing() {
        use serde_json::json;
        assert_eq!(
            KeyOutcome::from_wire(&json!({"outcome":"ok"})),
            KeyOutcome::Ok
        );
        assert_eq!(
            KeyOutcome::from_wire(&json!({"outcome":"rate-limited","retry-after-ms":1500})),
            KeyOutcome::RateLimited(Some(Duration::from_millis(1500)))
        );
        assert_eq!(
            KeyOutcome::from_wire(&json!({"outcome":"unauthorized"})),
            KeyOutcome::Unauthorized
        );
        assert_eq!(
            KeyOutcome::from_wire(&json!({})),
            KeyOutcome::TransientError
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_for_write_allows_new_files_but_blocks_escape() {
        let home = tempfile::tempdir().expect("home");
        let outside = tempfile::tempdir().expect("outside");
        let probe = FsLocalProbe::new(home.path());
        let c = Capabilities {
            agent_paths: vec![
                "$HOME/.codex/config.toml".to_string(),
                "$HOME/.codex/skills/**".to_string(),
            ],
            ..Capabilities::default()
        };
        // 目录都还不存在：仍可解析到白名单内的新文件
        let p = probe
            .resolve_for_write(&c, "~/.codex/skills/pdf/SKILL.md")
            .expect("new file");
        assert!(p.ends_with(".codex/skills/pdf/SKILL.md"), "{}", p.display());
        probe
            .resolve_for_write(&c, "~/.codex/config.toml")
            .expect("exact entry");
        for bad in ["~/.codex/other.toml", "~/.codex/skills", "~/.ssh/config"] {
            assert_eq!(
                probe.resolve_for_write(&c, bad).expect_err(bad).code,
                ErrorCode::CapabilityDenied,
                "{bad}"
            );
        }
        // 白名单根之下的符号链接指向外部：写入被拒
        // （白名单根自身是用户建的符号链接时照常跟随，与只读 `resolve` 一致，兼容 dotfiles 管理器）
        std::fs::create_dir_all(home.path().join(".codex/skills")).expect("mkdir");
        std::os::unix::fs::symlink(outside.path(), home.path().join(".codex/skills/pdf"))
            .expect("symlink");
        let err = probe
            .resolve_for_write(&c, "~/.codex/skills/pdf/SKILL.md")
            .expect_err("escape");
        assert_eq!(err.code, ErrorCode::CapabilityDenied);
    }

    #[cfg(unix)]
    #[test]
    fn local_probe_blocks_symlink_escape() {
        let home = tempfile::tempdir().expect("home");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "top secret").expect("write");
        let codex = home.path().join(".codex");
        std::fs::create_dir_all(&codex).expect("mkdir");
        std::fs::write(codex.join("config.toml"), "model = \"x\"").expect("write");
        std::os::unix::fs::symlink(outside.path(), codex.join("escape")).expect("symlink");

        let probe = FsLocalProbe::new(home.path());
        let c = Capabilities {
            agent_paths: vec!["$HOME/.codex/**".to_string()],
            ..Capabilities::default()
        };
        assert_eq!(
            probe
                .read_text_file(&c, "$HOME/.codex/config.toml", 1024)
                .expect("read"),
            Some("model = \"x\"".to_string())
        );
        assert_eq!(
            probe
                .read_text_file(&c, "$HOME/.codex/escape/secret.txt", 1024)
                .expect_err("escape")
                .code,
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            probe
                .path_exists(&c, "$HOME/.ssh/id_rsa")
                .expect_err("outside")
                .code,
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            probe
                .path_exists(&c, "$HOME/.codex/../.ssh")
                .expect_err("dotdot")
                .code,
            ErrorCode::InvalidInput
        );
        assert!(
            !probe
                .path_exists(&c, "$HOME/.codex/missing")
                .expect("missing")
        );
        assert_eq!(
            probe.list_dir(&c, "$HOME/.codex").expect("list"),
            vec!["config.toml", "escape"]
        );
    }
}

#[cfg(test)]
mod virtual_root_tests {
    use super::*;

    #[test]
    fn config_dir_and_workspace_roots() {
        let home = tempfile::tempdir().expect("home");
        let ws = tempfile::tempdir().expect("ws");
        std::fs::create_dir_all(home.path().join(".config/zed")).expect("mkdir");
        std::fs::write(home.path().join(".config/zed/settings.json"), "{}").expect("write");
        std::fs::write(ws.path().join("AGENTS.md"), "rules").expect("write");
        let caps = Capabilities {
            agent_paths: vec![
                "$CONFIG_DIR/zed/settings.json".into(),
                "$WORKSPACE/AGENTS.md".into(),
            ],
            ..Capabilities::default()
        };
        let probe = FsLocalProbe::new(home.path());
        assert_eq!(
            probe
                .read_text_file(&caps, "$CONFIG_DIR/zed/settings.json", 64)
                .expect("read"),
            Some("{}".into())
        );
        assert_eq!(
            probe
                .path_exists(&caps, "$WORKSPACE/AGENTS.md")
                .expect_err("无项目")
                .code,
            ErrorCode::CapabilityDenied
        );
        let probe = probe.with_workspace(Some(ws.path().to_path_buf()));
        assert_eq!(
            probe
                .read_text_file(&caps, "$WORKSPACE/AGENTS.md", 64)
                .expect("read"),
            Some("rules".into())
        );
        assert!(split_virtual("$WORKSPACEX/a").is_none(), "前缀必须完整匹配");
    }

    #[test]
    fn probe_binary_checks_standard_install_paths_and_ignores_orphan_configs() {
        let home = tempfile::tempdir().expect("home");
        // Orphan config files WITHOUT binaries MUST NOT trigger binary detection
        std::fs::create_dir_all(home.path().join(".config/opencode")).expect("mkdir oc");
        std::fs::write(home.path().join(".config/opencode/opencode.json"), "{}").expect("oc cfg");
        std::fs::create_dir_all(home.path().join(".claude")).expect("mkdir claude");
        std::fs::write(home.path().join(".claude/settings.json"), "{}").expect("claude cfg");
        std::fs::create_dir_all(home.path().join(".codex")).expect("mkdir codex");
        std::fs::write(home.path().join(".codex/config.toml"), "").expect("codex cfg");

        // Place real non-PATH binaries under standard self-managed install locations
        let pi_bin = if cfg!(windows) {
            home.path()
                .join(".pi")
                .join("agent")
                .join("bin")
                .join("pi.cmd")
        } else {
            home.path().join(".pi").join("agent").join("bin").join("pi")
        };
        std::fs::create_dir_all(pi_bin.parent().expect("pi dir")).expect("mkdir pi");
        std::fs::write(&pi_bin, "echo pi").expect("write pi");

        let zed_bin = if cfg!(windows) {
            home.path()
                .join("AppData")
                .join("Local")
                .join("Programs")
                .join("Zed")
                .join("bin")
                .join("Zed.exe")
        } else {
            home.path().join(".local").join("bin").join("zed")
        };
        std::fs::create_dir_all(zed_bin.parent().expect("zed dir")).expect("mkdir zed");
        std::fs::write(&zed_bin, "zed").expect("write zed");

        let caps = Capabilities {
            probe_binaries: vec![
                "pi".into(),
                "zed".into(),
                "claude".into(),
                "codex".into(),
                "opencode".into(),
            ],
            ..Capabilities::default()
        };
        let probe = FsLocalProbe::new(home.path()).with_path_env(None);

        let pi_found = probe
            .probe_binary(&caps, "pi")
            .expect("probe pi")
            .expect("pi found");
        assert_eq!(pi_found["name"], "pi");
        assert_eq!(pi_found["path"], pi_bin.display().to_string());

        let zed_found = probe
            .probe_binary(&caps, "zed")
            .expect("probe zed")
            .expect("zed found");
        assert_eq!(zed_found["name"], "zed");
        assert_eq!(zed_found["path"], zed_bin.display().to_string());

        // Orphan configs alone MUST return None
        assert!(
            probe
                .probe_binary(&caps, "claude")
                .expect("claude")
                .is_none()
        );
        assert!(probe.probe_binary(&caps, "codex").expect("codex").is_none());
        assert!(
            probe
                .probe_binary(&caps, "opencode")
                .expect("opencode")
                .is_none()
        );
        // Non-whitelisted binary still rejected
        assert_eq!(
            probe.probe_binary(&caps, "dsh").expect_err("unlisted").code,
            ErrorCode::CapabilityDenied
        );
    }

    #[test]
    fn host_keypools_remove_retain_and_reset_health() {
        let pools = HostKeyPools::default();
        let clock: Arc<dyn zenpie_core::Clock> = Arc::new(zenpie_core::SystemClock);
        pools.insert(
            "provider-minimax",
            "minimax-cn",
            zenpie_core::PoolConfig::default(),
            vec![(
                zenpie_core::KeySlot::new(zenpie_core::KeyId(1)),
                "sk-secret-a".into(),
            )],
            Arc::clone(&clock),
        );
        pools.insert(
            "mcp-hub",
            "context7",
            zenpie_core::PoolConfig::default(),
            vec![(
                zenpie_core::KeySlot::new(zenpie_core::KeyId(1)),
                "ctx7-secret-b".into(),
            )],
            clock,
        );

        pools.report(
            "provider-minimax",
            "minimax-cn",
            "1",
            KeyOutcome::Unauthorized,
        );
        assert_eq!(
            pools.snapshot("provider-minimax", "minimax-cn")[0].health(),
            zenpie_core::Health::Invalid
        );
        assert!(pools.reset_key_health("provider-minimax", "minimax-cn", 1));
        assert_eq!(
            pools.snapshot("provider-minimax", "minimax-cn")[0].health(),
            zenpie_core::Health::Healthy
        );

        pools.retain_pools(|plugin, pool| plugin == "provider-minimax" && pool == "minimax-cn");
        assert!(pools.snapshot("mcp-hub", "context7").is_empty());
        assert_eq!(pools.redact("leak ctx7-secret-b"), "leak ctx7-secret-b");
        assert_eq!(pools.redact("leak sk-secret-a"), "leak ••••");

        assert!(pools.remove("provider-minimax", "minimax-cn"));
        assert!(!pools.remove("provider-minimax", "minimax-cn"));
        assert!(pools.snapshot("provider-minimax", "minimax-cn").is_empty());
    }
}

#[cfg(test)]
mod volatile_storage_tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    fn cas_frame(expected_ver: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + payload.len());
        out.extend_from_slice(VOLATILE_CAS_MAGIC);
        out.extend_from_slice(&expected_ver.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn parse_cas_frame(raw: &[u8]) -> (u64, &[u8]) {
        assert!(raw.len() >= 16 && &raw[..8] == VOLATILE_CAS_MAGIC);
        let mut ver = [0u8; 8];
        ver.copy_from_slice(&raw[8..16]);
        (u64::from_le_bytes(ver), &raw[16..])
    }

    #[test]
    fn dir_storage_mem_prefix_never_touches_disk_and_isolates_plugins() {
        let root = tempfile::tempdir().expect("tempdir");
        let storage = DirStorage::new(root.path());
        let cloned = storage.clone();

        storage
            .write("plugin-a", "mem.aff.00", b"alpha")
            .expect("write a");
        storage
            .write("plugin-a", "mem.empty", b"")
            .expect("write empty");
        storage
            .write("plugin-b", "mem.aff.00", b"beta")
            .expect("write b");

        assert_eq!(
            cloned.read("plugin-a", "mem.aff.00").expect("read a"),
            Some(b"alpha".to_vec())
        );
        assert_eq!(
            cloned.read("plugin-a", "mem.empty").expect("read empty"),
            Some(Vec::new())
        );
        assert_eq!(
            cloned.read("plugin-b", "mem.aff.00").expect("read b"),
            Some(b"beta".to_vec())
        );
        assert!(
            !root.path().join("plugin-a/data").exists(),
            "mem.* 绝不创建磁盘 data 目录"
        );
        assert!(!root.path().join("plugin-b/data").exists());

        storage
            .write("plugin-a", "state.json", b"{}")
            .expect("disk write");
        assert!(root.path().join("plugin-a/data/state.json").is_file());

        storage.clear_volatile("plugin-a");
        assert_eq!(
            storage.read("plugin-a", "mem.aff.00").expect("cleared"),
            None
        );
        assert_eq!(
            storage.read("plugin-b", "mem.aff.00").expect("b intact"),
            Some(b"beta".to_vec())
        );
        assert_eq!(
            storage.read("plugin-a", "state.json").expect("disk intact"),
            Some(b"{}".to_vec())
        );

        storage.delete("plugin-b", "mem.aff.00").expect("delete b");
        assert_eq!(
            storage.read("plugin-b", "mem.aff.00").expect("deleted"),
            None
        );
    }

    #[test]
    fn dir_storage_mem_enforces_key_validation_and_quotas() {
        let root = tempfile::tempdir().expect("tempdir");
        let storage = DirStorage::new(root.path());

        assert_eq!(
            storage
                .write("p", "mem./bad", b"x")
                .expect_err("slash")
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            storage
                .write("p", "../mem.x", b"x")
                .expect_err("dotdot")
                .code,
            ErrorCode::InvalidInput
        );
        let too_long = format!("mem.{}", "a".repeat(125));
        assert_eq!(
            storage
                .write("p", &too_long, b"x")
                .expect_err("len > 128")
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            storage
                .write("p", "mem.cas", b"\x00ZPCAS01short")
                .expect_err("short cas frame")
                .code,
            ErrorCode::InvalidInput
        );

        // 单值超过 1 MiB 被拒绝
        let huge = vec![1u8; MAX_VOLATILE_VALUE_BYTES + 1];
        assert_eq!(
            storage
                .write("p", "mem.big", &huge)
                .expect_err("value > 1 MiB")
                .code,
            ErrorCode::QuotaExhausted
        );

        // 单插件总字节超过 16 MiB 被拒绝，覆盖写回收旧配额不虚增
        let one_mib = vec![7u8; MAX_VOLATILE_VALUE_BYTES];
        for i in 0..16 {
            storage
                .write("p", &format!("mem.k{i:02}"), &one_mib)
                .expect("within 16 MiB");
        }
        // 覆盖已有键：16 - 1 + 1 == 16 MiB，允许
        storage
            .write("p", "mem.k00", &one_mib)
            .expect("overwrite reclaims old len");
        // 再新增第 17 个键超出 16 MiB
        assert_eq!(
            storage
                .write("p", "mem.overflow", b"x")
                .expect_err("total > 16 MiB")
                .code,
            ErrorCode::QuotaExhausted
        );
        storage.delete("p", "mem.k00").expect("delete frees quota");
        storage
            .write("p", "mem.overflow", b"ok")
            .expect("quota reclaimed");
    }

    #[test]
    fn dir_storage_mem_cas_barrier_prevents_lost_updates() {
        let root = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(DirStorage::new(root.path()));
        let threads = 8usize;
        let start_barrier = Arc::new(Barrier::new(threads));

        // 第一阶段：8 线程同时以 expected_version = 0 写同一键，严格只有 1 个成功、7 个 StateMismatch
        let mut first_round = Vec::new();
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for tid in 0..threads {
                let st = Arc::clone(&storage);
                let bar = Arc::clone(&start_barrier);
                handles.push(s.spawn(move || {
                    bar.wait();
                    st.write(
                        "router-core",
                        "mem.aff.00",
                        &cas_frame(0, format!("[{tid}]").as_bytes()),
                    )
                }));
            }
            for h in handles {
                first_round.push(h.join().expect("join"));
            }
        });
        let ok_count = first_round.iter().filter(|r| r.is_ok()).count();
        let mismatch_count = first_round
            .iter()
            .filter(|r| matches!(r, Err(e) if e.code == ErrorCode::StateMismatch))
            .count();
        assert_eq!(ok_count, 1, "同版本并发 CAS 只能有 1 个胜出");
        assert_eq!(mismatch_count, threads - 1);

        // 第二阶段：8 线程并发通过 CAS 重试循环各自追加 50 个唯一 ID，最终总数严格 400 零丢失
        storage.delete("router-core", "mem.aff.00").expect("reset");
        let append_barrier = Arc::new(Barrier::new(threads));
        std::thread::scope(|s| {
            for tid in 0..threads {
                let st = Arc::clone(&storage);
                let bar = Arc::clone(&append_barrier);
                s.spawn(move || {
                    bar.wait();
                    for seq in 0..50usize {
                        let item = format!("t{tid}-s{seq}");
                        loop {
                            let (ver, mut list): (u64, Vec<String>) =
                                match st.read("router-core", "mem.aff.00").expect("read") {
                                    None => (0, Vec::new()),
                                    Some(raw) => {
                                        let (v, body) = parse_cas_frame(&raw);
                                        (v, serde_json::from_slice(body).expect("json"))
                                    }
                                };
                            list.push(item.clone());
                            let payload = serde_json::to_vec(&list).expect("ser");
                            match st.write("router-core", "mem.aff.00", &cas_frame(ver, &payload)) {
                                Ok(()) => break,
                                Err(e) if e.code == ErrorCode::StateMismatch => continue,
                                Err(e) => panic!("unexpected err: {e}"),
                            }
                        }
                    }
                });
            }
        });
        let raw = storage
            .read("router-core", "mem.aff.00")
            .expect("final read")
            .expect("present");
        let (final_ver, body) = parse_cas_frame(&raw);
        let list: Vec<String> = serde_json::from_slice(body).expect("final json");
        assert_eq!(list.len(), 400, "400 条并发写入必须零丢失");
        assert_eq!(final_ver, 400);
    }

    #[test]
    fn local_probe_zenpie_skills_is_read_only_and_sandboxed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let skills_root = tmp.path().join("custom-data/skills");
        std::fs::create_dir_all(skills_root.join("pdf/scripts")).expect("mkdir");
        std::fs::write(skills_root.join("pdf/SKILL.md"), "# PDF Skill").expect("write skill");
        std::fs::write(skills_root.join("pdf/scripts/run.sh"), "echo hi").expect("write asset");
        std::fs::write(tmp.path().join("custom-data/secret.txt"), "top-secret")
            .expect("write secret");

        let probe = FsLocalProbe::new(tmp.path()).with_skills_dir(&skills_root);
        let allowed_caps = Capabilities {
            agent_paths: vec!["$ZENPIE_SKILLS/**".into()],
            ..Capabilities::default()
        };
        let empty_caps = Capabilities::default();

        // 允许声明了 $ZENPIE_SKILLS/** 的插件只读探测与读取。
        assert!(
            probe
                .path_exists(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md")
                .expect("exists")
        );
        assert_eq!(
            probe
                .read_text_file(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md", 1024)
                .expect("read")
                .as_deref(),
            Some("# PDF Skill")
        );
        assert_eq!(
            probe
                .list_dir(&allowed_caps, "$ZENPIE_SKILLS/pdf")
                .expect("list_dir"),
            vec!["SKILL.md".to_string(), "scripts".to_string()]
        );

        // 未声明 $ZENPIE_SKILLS/** 时拒绝访问。
        assert_eq!(
            probe
                .read_text_file(&empty_caps, "$ZENPIE_SKILLS/pdf/SKILL.md", 1024)
                .expect_err("denied")
                .code,
            ErrorCode::CapabilityDenied
        );

        // 拒绝 `..` 路径穿越。
        assert_eq!(
            probe
                .read_text_file(&allowed_caps, "$ZENPIE_SKILLS/../secret.txt", 1024)
                .expect_err("traversal")
                .code,
            ErrorCode::InvalidInput
        );

        // 即使在白名单内，$ZENPIE_SKILLS/ 也绝对禁止写入。
        assert_eq!(
            probe
                .resolve_for_write(&allowed_caps, "$ZENPIE_SKILLS/pdf/SKILL.md")
                .expect_err("read-only")
                .code,
            ErrorCode::CapabilityDenied
        );
    }
}
