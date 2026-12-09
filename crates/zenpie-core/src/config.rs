//! 网关持久化配置（`<data>/gateway.json`）。
//!
//! - 管理 Key（`X-Zenpie-Admin-Key`）与 API Key 只存 SHA-256，明文只在创建时返回一次；
//! - KeyPool 凭据以 `enc:v1:` 落盘，加载时整体解密到内存，任一失败整份配置加载失败（fail-closed）；
//! - 插件设置是不透明 JSON，按 `plugin_id → module_id` 存放，宿主只负责持久化与下发，
//!   能力中心三维矩阵（加载什么 / 给谁 / 静动态）就保存在独占总控插件的设置里。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::crypto::{CryptoError, MasterKey};
use crate::strategy::Strategy;

/// 当前配置格式版本。
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// 配置读写失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// IO。
    #[error("读写 {path} 失败：{reason}")]
    Io {
        /// 路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 格式错误。
    #[error("{path} 格式错误：{reason}")]
    Parse {
        /// 路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 版本不支持。
    #[error("配置 schema_version {0} 不受支持")]
    Schema(u32),
    /// 凭据解密失败。
    #[error("凭据 {context} 无法解密：{source}")]
    Crypto {
        /// 字段上下文。
        context: String,
        /// 原因。
        #[source]
        source: CryptoError,
    },
}

/// 一把管理 Key（多设备组，可轮换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminKeyRecord {
    /// 稳定 id。
    pub id: String,
    /// 备注（设备名）。
    pub label: String,
    /// SHA-256。
    pub sha256: String,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// 一把推理面 API Key：可绑定到某个 Agent，按 Agent 收窄模型与 MCP 工具（含 `web_search` / `fetch`）可见范围（§6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    /// 稳定 id。
    pub id: String,
    /// 备注。
    pub label: String,
    /// SHA-256。
    pub sha256: String,
    /// 绑定的 Agent id（如 `claude`）；`None` 表示全局默认身份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 允许的模型（空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// 允许访问的安全域白名单（`"local"` / `"intranet"` / `"external"`，空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<String>,
    /// 允许访问的环境标签白名单（如 `["公司"]`，空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    /// 绑定的安全域 Profile id：生效范围为 Key 白名单 ∩ Profile；Profile 不存在时拒绝一切安全域（fail-closed）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// 安全域 Profile（08-multi-instance-federation.md §4.4）：可被多把 API Key 复用的安全域收窄规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneProfileRecord {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub label: String,
    /// 允许访问的安全域（`"local"` / `"intranet"` / `"external"`，空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<String>,
    /// 允许访问的环境标签（空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
}

/// KeyPool 里的一把 Key（落盘形态：明文已加密）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredKey {
    /// 池内稳定 id。
    pub id: u64,
    /// 备注。
    #[serde(default)]
    pub label: String,
    /// `enc:v1:` 密文。
    pub secret: String,
    /// 权重（round_robin / random）。
    #[serde(default = "one")]
    pub weight: u32,
    /// 优先级（failover，越小越优先）。
    #[serde(default)]
    pub priority: u32,
}

fn one() -> u32 {
    1
}

/// 一个 KeyPool 的配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolSpec {
    /// 调度策略。
    #[serde(default)]
    pub strategy: Strategy,
    /// Key 列表。
    #[serde(default)]
    pub keys: Vec<StoredKey>,
}

/// 出站网络设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetSettings {
    /// 显式代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 额外信任的根证书文件（PEM）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
}

/// 对等联邦节点记录（08-multi-instance-federation.md §8.3）。
///
/// 仅存储加密后的**对端推理 API Key**（`enc:v1:`），绝不保存任何对端管理 Key。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRecord {
    /// 本地别名 id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 安全域：`local` / `intranet` / `external`。
    pub zone: String,
    /// 可选环境标签（如 `公司` / `家里` / `远端云`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 对端推理面基础 URL。
    pub inference_url: String,
    /// 可选管理面 URL 提示（仅用于桌面端经用户确认直连）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 对端推理 API Key 密文（`enc:v1:`）。
    pub api_key: String,
    /// 独立代理：`None` 跟随全局、`"direct"` 强制直连、其他为显式代理 URL。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 额外信任的根证书文件（PEM）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
    /// 是否允许内网明文 HTTP（`external` 强制拒绝）。
    #[serde(default)]
    pub allow_insecure_http: bool,
    /// 是否启用。
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

fn default_local_zone() -> String {
    "local".into()
}

/// 默认中间件回调超时（毫秒，12 规范 §3.4）。
pub const DEFAULT_MIDDLEWARE_TIMEOUT_MS: u64 = 2000;
/// 默认观察者回调超时（毫秒，12 规范 §4.2）。
pub const DEFAULT_OBSERVER_TIMEOUT_MS: u64 = 3000;
/// 默认观察者独立有界队列容量（12 规范 §4.2）。
pub const DEFAULT_OBSERVER_QUEUE_CAPACITY: usize = 1024;
/// 观察者独立有界队列硬上限（12 规范 §4.2）。
pub const MAX_OBSERVER_QUEUE_CAPACITY: usize = 8192;
/// 默认观察者定时刷盘周期（秒，12 规范 §4.4）。
pub const DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS: u64 = 30;

/// 默认观察者订阅的标准事件集合（12 规范 §4.3）。
pub const DEFAULT_OBSERVER_EVENTS: &[&str] = &[
    "request.started",
    "request.completed",
    "request.failed",
    "keypool.outcome",
    "mcp.tool_called",
    "plugin.lifecycle",
];

fn default_surfaces() -> Vec<String> {
    vec!["inference".into(), "mcp".into()]
}

fn default_on_error() -> String {
    "fail_open".into()
}

fn default_mw_timeout_ms() -> u64 {
    DEFAULT_MIDDLEWARE_TIMEOUT_MS
}

fn default_obs_events() -> Vec<String> {
    DEFAULT_OBSERVER_EVENTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_obs_queue_capacity() -> usize {
    DEFAULT_OBSERVER_QUEUE_CAPACITY
}

fn default_obs_flush_secs() -> u64 {
    DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS
}

fn default_obs_timeout_ms() -> u64 {
    DEFAULT_OBSERVER_TIMEOUT_MS
}

/// `gateway.json` 中单个中间件的编排记录（12 规范 §5.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareConfigRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 是否启用。
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 订阅的入口面（`"inference"` / `"mcp"`）。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<String>,
    /// 出错策略（`"fail_open"` / `"fail_closed"`）。
    #[serde(default = "default_on_error")]
    pub on_error: String,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_mw_timeout_ms")]
    pub timeout_ms: u64,
}

impl MiddlewareConfigRecord {
    /// 以规范默认值创建一条中间件编排记录。
    pub fn with_defaults(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            enabled: true,
            surfaces: default_surfaces(),
            on_error: default_on_error(),
            timeout_ms: default_mw_timeout_ms(),
        }
    }
}

/// `gateway.json` 中单个观察者的订阅记录（12 规范 §5.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverConfigRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 是否启用。
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 订阅的事件类型白名单。
    #[serde(default = "default_obs_events")]
    pub events: Vec<String>,
    /// 独立有界队列容量（`1..=8192`）。
    #[serde(default = "default_obs_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时 `flush()` 周期（秒）。
    #[serde(default = "default_obs_flush_secs")]
    pub flush_interval_secs: u64,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_obs_timeout_ms")]
    pub timeout_ms: u64,
}

impl ObserverConfigRecord {
    /// 以规范默认值创建一条观察者订阅记录。
    pub fn with_defaults(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            enabled: true,
            events: default_obs_events(),
            queue_capacity: default_obs_queue_capacity(),
            flush_interval_secs: default_obs_flush_secs(),
            timeout_ms: default_obs_timeout_ms(),
        }
    }
}

/// `gateway.json` 中的 `pipeline` 节点（12 规范 §5.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfigRecord {
    /// 有序中间件编排列表（外层在前，内层在后）。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareConfigRecord>,
    /// 观察者订阅列表。
    #[serde(default)]
    pub observers: Vec<ObserverConfigRecord>,
}

impl PipelineConfigRecord {
    /// 是否为空（用于精简 `gateway.json` 序列化输出）。
    pub fn is_empty(&self) -> bool {
        self.middlewares.is_empty() && self.observers.is_empty()
    }

    /// 新激活的 `middleware.*` 插件未在编排中时，按默认配置追加至末尾（12 规范 §5.1）。
    pub fn ensure_middleware(&mut self, plugin_id: &str) -> bool {
        if self.middlewares.iter().any(|m| m.plugin_id == plugin_id) {
            return false;
        }
        self.middlewares
            .push(MiddlewareConfigRecord::with_defaults(plugin_id));
        true
    }

    /// 新激活的 `observer.*` 插件未在编排中时，按默认配置追加至末尾（12 规范 §5.1）。
    pub fn ensure_observer(&mut self, plugin_id: &str) -> bool {
        if self.observers.iter().any(|o| o.plugin_id == plugin_id) {
            return false;
        }
        self.observers
            .push(ObserverConfigRecord::with_defaults(plugin_id));
        true
    }

    /// 校验编排配置合法性。
    pub fn validate(&self) -> Result<(), String> {
        let mut mw_ids = std::collections::BTreeSet::new();
        for m in &self.middlewares {
            let id = m.plugin_id.trim();
            if id.is_empty() {
                return Err("中间件 plugin_id 不能为空".into());
            }
            if !mw_ids.insert(id) {
                return Err(format!("中间件 {id} 在编排列表中重复出现"));
            }
            if m.timeout_ms == 0 {
                return Err(format!("中间件 {id} 的 timeout_ms 必须大于 0"));
            }
            if !matches!(m.on_error.as_str(), "fail_open" | "fail_closed") {
                return Err(format!(
                    "中间件 {id} 的 on_error 仅支持 fail_open / fail_closed，收到 `{}`",
                    m.on_error
                ));
            }
            for s in &m.surfaces {
                if !matches!(s.as_str(), "inference" | "mcp") {
                    return Err(format!(
                        "中间件 {id} 的 surface `{s}` 不受支持（仅支持 inference / mcp）"
                    ));
                }
            }
        }
        let mut obs_ids = std::collections::BTreeSet::new();
        for o in &self.observers {
            let id = o.plugin_id.trim();
            if id.is_empty() {
                return Err("观察者 plugin_id 不能为空".into());
            }
            if !obs_ids.insert(id) {
                return Err(format!("观察者 {id} 在编排列表中重复出现"));
            }
            if o.timeout_ms == 0 {
                return Err(format!("观察者 {id} 的 timeout_ms 必须大于 0"));
            }
            if o.queue_capacity == 0 || o.queue_capacity > MAX_OBSERVER_QUEUE_CAPACITY {
                return Err(format!(
                    "观察者 {id} 的 queue_capacity 须在 1..={MAX_OBSERVER_QUEUE_CAPACITY} 之间"
                ));
            }
        }
        Ok(())
    }
}

/// `protocol` 独占槽位默认并发实例数（14 规范 §4.4 / §7.1）。
pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
/// `protocol` 独占槽位最大并发实例数硬上限。
pub const MAX_PROTOCOL_MAX_INSTANCES: usize = 128;

fn default_lossy_mode() -> String {
    "best_effort".into()
}

fn default_true() -> bool {
    true
}

fn default_protocol_max_instances() -> usize {
    DEFAULT_PROTOCOL_MAX_INSTANCES
}

/// `gateway.json` 中的协议转换配置段（14 规范 §7.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfigRecord {
    /// 不对称特性降级策略：`best_effort` / `strict`。
    #[serde(default = "default_lossy_mode")]
    pub lossy_mode: String,
    /// `best_effort` 出现告警时是否附加 `X-Zenpie-Translation-Warnings` 响应头。
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    /// `protocol` 槽位并发实例池上限（1..=128，默认 32）。
    #[serde(default = "default_protocol_max_instances")]
    pub max_instances: usize,
}

impl Default for ProtocolConfigRecord {
    fn default() -> Self {
        Self {
            lossy_mode: default_lossy_mode(),
            expose_warning_header: true,
            max_instances: default_protocol_max_instances(),
        }
    }
}

impl ProtocolConfigRecord {
    /// 是否与默认值完全一致（默认时不冗余写入 `gateway.json`）。
    pub fn is_default(&self) -> bool {
        self.lossy_mode == "best_effort"
            && self.expose_warning_header
            && self.max_instances == DEFAULT_PROTOCOL_MAX_INSTANCES
    }

    /// 校验配置合法性。
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.lossy_mode.as_str(), "best_effort" | "strict") {
            return Err(format!(
                "无效的 protocol.lossy_mode `{}`，仅支持 best_effort 或 strict",
                self.lossy_mode
            ));
        }
        if self.max_instances == 0 || self.max_instances > MAX_PROTOCOL_MAX_INSTANCES {
            return Err(format!(
                "protocol.max_instances 必须在 1..={MAX_PROTOCOL_MAX_INSTANCES} 之间，当前为 {}",
                self.max_instances
            ));
        }
        Ok(())
    }
}

/// `gateway.json` 的全部内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayConfig {
    /// 格式版本。
    pub schema_version: u32,
    /// 不可变节点身份（`inst_<id>`，首次初始化写入）。
    #[serde(default)]
    pub instance_id: String,
    /// 本节点声明的安全域（`local` / `intranet` / `external`）。
    #[serde(default = "default_local_zone")]
    pub zone: String,
    /// 本节点可选环境标签（如 `公司` / `家里` / `远端云`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 管理 Key。
    #[serde(default)]
    pub admin_keys: Vec<AdminKeyRecord>,
    /// 推理面 API Key。
    #[serde(default)]
    pub api_keys: Vec<ApiKeyRecord>,
    /// 启用的插件 id。
    #[serde(default)]
    pub active_plugins: Vec<String>,
    /// 插件设置：`plugin_id → module_id → JSON`。
    #[serde(default)]
    pub plugin_settings: BTreeMap<String, BTreeMap<String, Value>>,
    /// KeyPool：`plugin_id → pool_id → 配置`。
    #[serde(default)]
    pub keypools: BTreeMap<String, BTreeMap<String, PoolSpec>>,
    /// 用户运行期为插件授权的额外主机：`plugin_id → [host]`（如自建 MCP 服务、OpenAI 兼容端点）。
    #[serde(default)]
    pub granted_hosts: BTreeMap<String, Vec<String>>,
    /// 关联的对等联邦节点（08 规范 §8.3）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<PeerRecord>,
    /// 安全域 Profile（08 规范 §4.4）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zone_profiles: Vec<ZoneProfileRecord>,
    /// 中间件与观察者执行管线编排（12 规范 §5.1）。
    #[serde(default, skip_serializing_if = "PipelineConfigRecord::is_empty")]
    pub pipeline: PipelineConfigRecord,
    /// 独占 `protocol` 协议转换配置（14 规范 §7.1）。
    #[serde(default, skip_serializing_if = "ProtocolConfigRecord::is_default")]
    pub protocol: ProtocolConfigRecord,
    /// 出站网络。
    #[serde(default)]
    pub net: NetSettings,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            instance_id: String::new(),
            zone: default_local_zone(),
            env: None,
            admin_keys: Vec::new(),
            api_keys: Vec::new(),
            active_plugins: Vec::new(),
            plugin_settings: BTreeMap::new(),
            keypools: BTreeMap::new(),
            granted_hosts: BTreeMap::new(),
            peers: Vec::new(),
            zone_profiles: Vec::new(),
            pipeline: PipelineConfigRecord::default(),
            protocol: ProtocolConfigRecord::default(),
            net: NetSettings::default(),
        }
    }
}

/// Peer 推理 API Key 的加密上下文。
pub fn peer_key_context(peer_id: &str) -> String {
    format!("peers/{peer_id}/api_key")
}

/// 校验 Peer URL 传输安全（08 规范 §7.2）：
/// 非回环地址默认强制 HTTPS；`external` 公网严禁明文 HTTP；仅 `intranet` 在 `allow_insecure_http = true` 时放行 HTTP。
pub fn validate_peer_url(url: &str, zone: &str, allow_insecure_http: bool) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = if host.starts_with('[') {
            host.trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or_default()
        } else {
            host.split(':').next().unwrap_or_default()
        }
        .to_ascii_lowercase();
        let is_loopback = host == "localhost" || host == "127.0.0.1" || host == "::1";
        if is_loopback {
            return Ok(());
        }
        if zone == "external" {
            return Err("公网节点（external）禁止明文 HTTP，必须使用 https://".into());
        }
        if allow_insecure_http {
            return Ok(());
        }
        return Err(
            "非回环节点默认强制 HTTPS；若确为受信内网节点，请显式开启 allow_insecure_http".into(),
        );
    }
    Err(format!("节点地址 `{url}` 必须以 https:// 或 http:// 开头"))
}

/// KeyPool 凭据的加密上下文。
pub fn key_context(plugin_id: &str, pool_id: &str, key_id: u64) -> String {
    format!("keypools/{plugin_id}/{pool_id}/{key_id}")
}

/// 新增一把池 Key 的参数。
#[derive(Debug, Clone, Copy)]
pub struct NewPoolKey<'a> {
    /// 备注。
    pub label: &'a str,
    /// 明文。
    pub secret: &'a str,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

/// 解密后的一把 Key。
#[derive(Clone, PartialEq, Eq)]
pub struct PlainKey {
    /// 池内 id。
    pub id: u64,
    /// 备注。
    pub label: String,
    /// 明文。
    pub secret: String,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

impl std::fmt::Debug for PlainKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlainKey")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("secret", &"••••")
            .finish()
    }
}

impl GatewayConfig {
    /// 读取；文件不存在时返回默认配置。所有 KeyPool 凭据会被试解密一遍（fail-closed）。
    pub fn load(path: &Path, key: &MasterKey) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(ConfigError::Io {
                    path: path.display().to_string(),
                    reason: e.to_string(),
                });
            }
        };
        let cfg: Self = serde_json::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        if cfg.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::Schema(cfg.schema_version));
        }
        cfg.decrypt_all(key)?;
        Ok(cfg)
    }

    /// 原子写回（`0600`）。
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |e: std::io::Error| ConfigError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        };
        let text = serde_json::to_vec_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write_restricted(path, &text).map_err(io)
    }

    /// 解密某个池的全部 Key。
    pub fn pool_keys(
        &self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
    ) -> Result<Vec<PlainKey>, ConfigError> {
        let Some(pool) = self.keypools.get(plugin_id).and_then(|p| p.get(pool_id)) else {
            return Ok(Vec::new());
        };
        pool.keys
            .iter()
            .map(|k| {
                let context = key_context(plugin_id, pool_id, k.id);
                let secret =
                    key.open(&context, &k.secret)
                        .map_err(|source| ConfigError::Crypto {
                            context: context.clone(),
                            source,
                        })?;
                Ok(PlainKey {
                    id: k.id,
                    label: k.label.clone(),
                    secret: String::from_utf8_lossy(&secret).into_owned(),
                    weight: k.weight,
                    priority: k.priority,
                })
            })
            .collect()
    }

    fn decrypt_all(&self, key: &MasterKey) -> Result<(), ConfigError> {
        for (plugin, pools) in &self.keypools {
            for pool in pools.keys() {
                self.pool_keys(key, plugin, pool)?;
            }
        }
        for peer in &self.peers {
            self.peer_api_key(key, &peer.id)?;
        }
        Ok(())
    }

    /// 加密并写入或更新一条 Peer 的推理 API Key（明文不落盘）。
    pub fn seal_peer_api_key(
        key: &MasterKey,
        peer_id: &str,
        secret: &str,
    ) -> Result<String, ConfigError> {
        let context = peer_key_context(peer_id);
        key.seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })
    }

    /// 解密某个 Peer 的推理 API Key 明文。
    pub fn peer_api_key(&self, key: &MasterKey, peer_id: &str) -> Result<String, ConfigError> {
        let Some(peer) = self.peers.iter().find(|p| p.id == peer_id) else {
            return Err(ConfigError::Parse {
                path: "peers".into(),
                reason: format!("对等节点 {peer_id} 不存在"),
            });
        };
        let context = peer_key_context(peer_id);
        let plain = key
            .open(&context, &peer.api_key)
            .map_err(|source| ConfigError::Crypto { context, source })?;
        Ok(String::from_utf8_lossy(&plain).into_owned())
    }

    /// 往池里加一把 Key（明文在这里加密），返回分配的 id。
    pub fn add_pool_key(
        &mut self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
        new: NewPoolKey<'_>,
    ) -> Result<u64, ConfigError> {
        let NewPoolKey {
            label,
            secret,
            weight,
            priority,
        } = new;
        let pool = self
            .keypools
            .entry(plugin_id.to_string())
            .or_default()
            .entry(pool_id.to_string())
            .or_default();
        let id = pool.keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        let context = key_context(plugin_id, pool_id, id);
        let sealed = key
            .seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })?;
        pool.keys.push(StoredKey {
            id,
            label: label.to_string(),
            secret: sealed,
            weight: weight.max(1),
            priority,
        });
        Ok(id)
    }

    /// 某个插件某个模块的设置（没有时为空对象）。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(module_id))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_fail_closed_on_wrong_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        let id = cfg
            .add_pool_key(
                &key,
                "provider-std",
                "openai",
                NewPoolKey {
                    label: "main",
                    secret: "sk-live-1",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add");
        cfg.save(&path).expect("save");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(
            !raw.contains("sk-live-1") && raw.contains("enc:v1:"),
            "明文不得落盘"
        );

        let loaded = GatewayConfig::load(&path, &key).expect("load");
        let keys = loaded
            .pool_keys(&key, "provider-std", "openai")
            .expect("keys");
        assert_eq!(keys[0].id, id);
        assert_eq!(keys[0].secret, "sk-live-1");
        assert!(!format!("{keys:?}").contains("sk-live-1"), "Debug 必须打码");

        let wrong = MasterKey::generate().expect("key");
        assert!(matches!(
            GatewayConfig::load(&path, &wrong),
            Err(ConfigError::Crypto { .. })
        ));
        std::fs::write(&path, "{not json").expect("write");
        assert!(matches!(
            GatewayConfig::load(&path, &key),
            Err(ConfigError::Parse { .. })
        ));
        assert_eq!(
            GatewayConfig::load(&dir.path().join("missing.json"), &key).expect("default"),
            GatewayConfig::default()
        );
    }

    #[test]
    fn peer_api_key_is_encrypted_and_url_policy_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let sealed = GatewayConfig::seal_peer_api_key(&key, "cloud-hk", "zpk_live_peer_secret")
            .expect("seal");
        assert!(sealed.starts_with("enc:v1:"));
        let mut cfg = GatewayConfig {
            instance_id: "inst_test1".into(),
            ..GatewayConfig::default()
        };
        cfg.peers.push(PeerRecord {
            id: "cloud-hk".into(),
            name: "香港云".into(),
            zone: "external".into(),
            env: Some("远端云".into()),
            inference_url: "https://zp.example.com".into(),
            admin_url: Some("https://admin.zp.example.com".into()),
            api_key: sealed,
            proxy: Some("direct".into()),
            extra_roots: Vec::new(),
            allow_insecure_http: false,
            enabled: true,
        });
        cfg.save(&path).expect("save");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("zpk_live_peer_secret"));

        let loaded = GatewayConfig::load(&path, &key).expect("load");
        assert_eq!(
            loaded.peer_api_key(&key, "cloud-hk").expect("decrypt"),
            "zpk_live_peer_secret"
        );

        let wrong = MasterKey::generate().expect("wrong");
        assert!(matches!(
            GatewayConfig::load(&path, &wrong),
            Err(ConfigError::Crypto { .. })
        ));

        assert!(validate_peer_url("https://zp.example.com", "external", false).is_ok());
        assert!(validate_peer_url("http://zp.example.com", "external", true).is_err());
        assert!(validate_peer_url("http://10.0.0.5:3625", "intranet", false).is_err());
        assert!(validate_peer_url("http://10.0.0.5:3625", "intranet", true).is_ok());
        assert!(validate_peer_url("http://127.0.0.1:3625", "local", false).is_ok());
    }

    #[test]
    fn pipeline_config_defaults_and_validation() {
        let mut p = PipelineConfigRecord::default();
        assert!(p.is_empty());
        assert!(p.ensure_middleware("mw-a"));
        assert!(!p.ensure_middleware("mw-a"));
        assert!(p.ensure_observer("obs-a"));
        assert!(!p.ensure_observer("obs-a"));
        assert!(p.validate().is_ok());

        p.middlewares
            .push(MiddlewareConfigRecord::with_defaults("mw-a"));
        assert!(p.validate().is_err(), "重复中间件应被拒绝");
        p.middlewares.pop();

        p.observers[0].queue_capacity = MAX_OBSERVER_QUEUE_CAPACITY + 1;
        assert!(p.validate().is_err(), "超出队列硬上限应被拒绝");
        p.observers[0].queue_capacity = 128;
        assert!(p.validate().is_ok());
    }
}
