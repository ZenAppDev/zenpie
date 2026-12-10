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
use crate::router::RouterConfig;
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

/// Built-in MCP server auth header reference (secret lives encrypted in KeyPool, never plaintext).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpAuthHeaderRecord {
    /// Lowercase HTTP header name (e.g. `"authorization"`, `"x-api-key"`).
    pub name: String,
    /// KeyPool name under the MCP hub namespace (`"mcp-hub"`).
    pub pool: String,
    /// Whether to prepend `"Bearer "` to the secret value.
    #[serde(default)]
    pub bearer: bool,
}

/// Built-in remote MCP server definition (`GatewayConfig::mcp.servers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerRecord {
    /// Server slug ID (e.g. `"context7"`).
    pub id: String,
    /// Display name.
    #[serde(default)]
    pub label: String,
    /// Streamable HTTP endpoint URL.
    pub url: String,
    /// Legacy single Bearer KeyPool name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_pool: Option<String>,
    /// Multi-header auth definitions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_headers: Vec<McpAuthHeaderRecord>,
    /// Provenance metadata (`registry` / `manual`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
}

fn default_targets_global() -> Value {
    serde_json::json!({"mode": "global"})
}

fn default_load_mode_static() -> String {
    "static".to_string()
}

/// Built-in 3D assignment record for an MCP server, built-in search tool, or federated peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAssignmentRecord {
    /// Entry ID (`<server_id>`, `"web_search"`, `"fetch"`, or `"peer:<peer_id>"`).
    pub id: String,
    /// Display label.
    #[serde(default)]
    pub label: String,
    /// Whether enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Target agent filter (`{"mode": "global"}` or `{"mode": "specific", "agents": [...]}`).
    #[serde(default = "default_targets_global")]
    pub targets: Value,
    /// Loading mode (`"static"` or `"dynamic"`).
    #[serde(default = "default_load_mode_static")]
    pub load_mode: String,
}

impl Default for McpAssignmentRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            enabled: true,
            targets: default_targets_global(),
            load_mode: default_load_mode_static(),
        }
    }
}

/// Built-in MCP Hub configuration (`GatewayConfig::mcp`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct McpHubConfig {
    /// Whether the built-in MCP Hub is enabled (opt-in: defaults to `false` on fresh installs).
    /// When `false` and no external `Slot::Mcp` plugin is active, Desktop hides the MCP page & tray tab.
    #[serde(default)]
    pub enabled: bool,
    /// Registered remote Streamable HTTP MCP servers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<McpServerRecord>,
    /// Per-entry 3D assignments (`enabled` x `targets` x `load_mode`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assignments: Vec<McpAssignmentRecord>,
}

impl McpHubConfig {
    /// Whether no MCP servers or assignments are configured (legacy helper).
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty() && self.assignments.is_empty()
    }

    /// Whether this config matches the default (`enabled = false` and no servers/assignments).
    pub fn is_default(&self) -> bool {
        !self.enabled && self.servers.is_empty() && self.assignments.is_empty()
    }
}

/// Built-in Skills Hub configuration (`GatewayConfig::skills`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SkillsHubConfig {
    /// Whether the built-in Skills Hub is enabled (opt-in: defaults to `false` on fresh installs).
    /// When `false` and no external `Slot::Skills` plugin is active, Desktop hides the Skills page & tray tab.
    #[serde(default)]
    pub enabled: bool,
}

impl SkillsHubConfig {
    /// Whether this config matches the default (`enabled = false`).
    pub fn is_default(&self) -> bool {
        !self.enabled
    }
}

/// Built-in WebSearch/Fetch source definition (`GatewayConfig::search.sources`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchSourceRecord {
    /// Source ID (e.g. `"anysearch"`, `"tavily"`, `"exa"`, `"brave"`, `"searxng"`).
    pub id: String,
    /// Provider kind (`"anysearch"` | `"tavily"` | `"exa"` | `"brave"` | `"searxng"`).
    #[serde(default)]
    pub kind: String,
    /// Optional custom base URL (required for `"searxng"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Optional KeyPool name under `"mcp-hub"` (explicit `None` allows anonymous AnySearch/SearXNG).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Whether this source is enabled.
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Default for SearchSourceRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: String::new(),
            base_url: None,
            pool: None,
            enabled: true,
        }
    }
}

/// Built-in WebSearch/Fetch Hub configuration (`GatewayConfig::search`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchHubConfig {
    /// Ordered search sources (attempted in sequence with failover).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SearchSourceRecord>,
}

impl SearchHubConfig {
    /// Whether no search sources are configured.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

/// Per-provider model visibility selection mode (`GatewayConfig::model_visibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSelectionMode {
    /// All discovered models are enabled unless listed in `disabled` (default).
    #[default]
    All,
    /// Only models explicitly listed in `enabled` are active.
    Allowlist,
}

impl ModelSelectionMode {
    /// Stable wire representation (`"all"` / `"allowlist"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Allowlist => "allowlist",
        }
    }

    /// Parse from wire string (`"all"` / `"allowlist"`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "allowlist" => Some(Self::Allowlist),
            _ => None,
        }
    }
}

/// Per-provider model enable/disable selection persisted in `gateway.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModelSelection {
    /// Selection strategy (`all` or `allowlist`).
    #[serde(default)]
    pub mode: ModelSelectionMode,
    /// Explicitly enabled model IDs (used in `allowlist` mode).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled: Vec<String>,
    /// Explicitly disabled model IDs (used in `all` mode).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
}

fn clean_unique_strings(items: &[String]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

impl ProviderModelSelection {
    /// Whether this selection matches the default (all models enabled, no overrides).
    pub fn is_default(&self) -> bool {
        self.mode == ModelSelectionMode::All && self.enabled.is_empty() && self.disabled.is_empty()
    }

    /// Return a trimmed, deduplicated copy.
    pub fn normalized(&self) -> Self {
        Self {
            mode: self.mode,
            enabled: clean_unique_strings(&self.enabled),
            disabled: clean_unique_strings(&self.disabled),
        }
    }

    /// Evaluate whether `model_id` is enabled under this selection.
    pub fn is_model_enabled(&self, model_id: &str) -> bool {
        let id = model_id.trim();
        if id.is_empty() {
            return false;
        }
        match self.mode {
            ModelSelectionMode::All => !self.disabled.iter().any(|m| m == id),
            ModelSelectionMode::Allowlist => {
                self.enabled.iter().any(|m| m == id) && !self.disabled.iter().any(|m| m == id)
            }
        }
    }
}

/// Canonical lookup key in [`GatewayConfig::model_visibility`] (`"{plugin_id}/{provider_id}"`).
pub fn model_visibility_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{}/{}", plugin_id.trim(), provider_id.trim())
}

/// Global and per-agent model policy overrides (context window cap & default reasoning effort).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelPolicyConfig {
    /// Global maximum context window in tokens (e.g., `524288` for 512k). `None` means no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    /// Per-agent maximum context window overrides (`agent_id -> tokens`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    /// Per-agent default reasoning effort overrides (`agent_id -> effort`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

impl ModelPolicyConfig {
    /// Whether no global or per-agent policy overrides are set.
    pub fn is_empty(&self) -> bool {
        self.global_max_context_tokens.is_none()
            && self.per_agent_max_context_tokens.is_empty()
            && self.per_agent_reasoning_effort.is_empty()
    }

    /// Return a normalized copy (dropping zero caps and empty keys/values).
    pub fn normalized(&self) -> Self {
        let global_max_context_tokens = self.global_max_context_tokens.filter(|&v| v > 0);
        let per_agent_max_context_tokens = self
            .per_agent_max_context_tokens
            .iter()
            .filter_map(|(k, &v)| {
                let key = k.trim();
                (!key.is_empty() && v > 0).then(|| (key.to_string(), v))
            })
            .collect();
        let per_agent_reasoning_effort = self
            .per_agent_reasoning_effort
            .iter()
            .filter_map(|(k, v)| {
                let key = k.trim();
                let val = v.trim().to_ascii_lowercase();
                (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val))
            })
            .collect();
        Self {
            global_max_context_tokens,
            per_agent_max_context_tokens,
            per_agent_reasoning_effort,
        }
    }

    /// Resolve effective context cap for an optional `agent`:
    /// per-agent override takes precedence over `global_max_context_tokens`.
    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(a) = agent.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&cap) = self.per_agent_max_context_tokens.get(a)
            && cap > 0
        {
            return Some(cap);
        }
        self.global_max_context_tokens.filter(|&v| v > 0)
    }

    /// Apply context cap to a model's native context limit: `min(native, cap)`.
    /// Never inflates smaller models or fabricates a limit when `native` is `None`.
    pub fn cap_context(&self, agent: Option<&str>, native: Option<u64>) -> Option<u64> {
        let native = native?;
        match self.effective_context_cap(agent) {
            Some(cap) => Some(native.min(cap)),
            None => Some(native),
        }
    }

    /// Configured default reasoning effort for an optional `agent`.
    pub fn reasoning_effort_for_agent(&self, agent: Option<&str>) -> Option<&str> {
        let a = agent.map(str::trim).filter(|s| !s.is_empty())?;
        self.per_agent_reasoning_effort
            .get(a)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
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
    /// Built-in model router configuration (auto-migrated from legacy `router-core`).
    #[serde(default, skip_serializing_if = "RouterConfig::is_empty")]
    pub router: RouterConfig,
    /// Built-in MCP Hub configuration (auto-migrated from legacy `mcp-hub`).
    #[serde(default, skip_serializing_if = "McpHubConfig::is_default")]
    pub mcp: McpHubConfig,
    /// Built-in WebSearch/Fetch configuration (auto-migrated from legacy `mcp-hub`).
    #[serde(default, skip_serializing_if = "SearchHubConfig::is_empty")]
    pub search: SearchHubConfig,
    /// Built-in Skills Hub configuration.
    #[serde(default, skip_serializing_if = "SkillsHubConfig::is_default")]
    pub skills: SkillsHubConfig,
    /// Per-provider model visibility (`"{plugin_id}/{provider_id}" -> selection`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_visibility: BTreeMap<String, ProviderModelSelection>,
    /// Global and per-agent model context cap & reasoning effort policy.
    #[serde(default, skip_serializing_if = "ModelPolicyConfig::is_empty")]
    pub model_policy: ModelPolicyConfig,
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
            router: RouterConfig::default(),
            mcp: McpHubConfig::default(),
            search: SearchHubConfig::default(),
            skills: SkillsHubConfig::default(),
            model_visibility: BTreeMap::new(),
            model_policy: ModelPolicyConfig::default(),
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

/// 更新一把池 Key 的参数（仅非 `None` 字段会生效）。
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdatePoolKey<'a> {
    /// 新备注（`None` 保持原样）。
    pub label: Option<&'a str>,
    /// 新明文（`None` 保持原密文；`Some` 重新加密并轮换）。
    pub secret: Option<&'a str>,
    /// 新权重（`None` 保持原样，自动钳制 `>= 1`）。
    pub weight: Option<u32>,
    /// 新优先级（`None` 保持原样）。
    pub priority: Option<u32>,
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
        let mut cfg: Self = serde_json::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        if cfg.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::Schema(cfg.schema_version));
        }
        cfg.decrypt_all(key)?;
        cfg.migrate_legacy_hubs();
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

    /// 原地更新池内一把 Key（支持仅改备注/权重/优先级，或同时轮换加密明文）。
    ///
    /// 返回 `Ok(Some(true))` 表示凭据明文已轮换，`Ok(Some(false))` 表示仅更新了元数据，
    /// `Ok(None)` 表示池或 Key 不存在。
    pub fn update_pool_key(
        &mut self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        update: UpdatePoolKey<'_>,
    ) -> Result<Option<bool>, ConfigError> {
        let Some(stored) = self
            .keypools
            .get_mut(plugin_id)
            .and_then(|pools| pools.get_mut(pool_id))
            .and_then(|pool| pool.keys.iter_mut().find(|k| k.id == key_id))
        else {
            return Ok(None);
        };
        let mut secret_rotated = false;
        if let Some(secret) = update.secret {
            let context = key_context(plugin_id, pool_id, key_id);
            let sealed = key
                .seal(&context, secret.as_bytes())
                .map_err(|source| ConfigError::Crypto { context, source })?;
            stored.secret = sealed;
            secret_rotated = true;
        }
        if let Some(label) = update.label {
            stored.label = label.to_string();
        }
        if let Some(weight) = update.weight {
            stored.weight = weight.max(1);
        }
        if let Some(priority) = update.priority {
            stored.priority = priority;
        }
        Ok(Some(secret_rotated))
    }

    /// 删除整个 KeyPool（并在该插件下无剩余池时一并清理空表），返回池是否存在。
    pub fn remove_pool(&mut self, plugin_id: &str, pool_id: &str) -> bool {
        let Some(pools) = self.keypools.get_mut(plugin_id) else {
            return false;
        };
        let removed = pools.remove(pool_id).is_some();
        if pools.is_empty() {
            self.keypools.remove(plugin_id);
        }
        removed
    }

    /// 判断指定插件的指定 KeyPool 是否至少配置了一把 Key。
    pub fn has_pool_keys(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.keypools
            .get(plugin_id)
            .and_then(|pools| pools.get(pool_id))
            .is_some_and(|spec| !spec.keys.is_empty())
    }

    /// 某个插件某个模块的设置（没有时为空对象）。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(module_id))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }

    /// Return the configured model selection for `(plugin_id, provider_id)` (defaults to `All`).
    pub fn model_selection(&self, plugin_id: &str, provider_id: &str) -> ProviderModelSelection {
        let key = model_visibility_key(plugin_id, provider_id);
        self.model_visibility.get(&key).cloned().unwrap_or_default()
    }

    /// Check whether `model_id` is enabled for `(plugin_id, provider_id)`.
    pub fn is_model_enabled(&self, plugin_id: &str, provider_id: &str, model_id: &str) -> bool {
        let key = model_visibility_key(plugin_id, provider_id);
        match self.model_visibility.get(&key) {
            Some(sel) => sel.is_model_enabled(model_id),
            None => !model_id.trim().is_empty(),
        }
    }

    /// Update per-provider model visibility selection (removes default entries to keep JSON minimal).
    pub fn set_model_selection(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        selection: ProviderModelSelection,
    ) {
        let key = model_visibility_key(plugin_id, provider_id);
        let norm = selection.normalized();
        if norm.is_default() {
            self.model_visibility.remove(&key);
        } else {
            self.model_visibility.insert(key, norm);
        }
    }

    /// One-time lossless migration from legacy `plugin_settings["router-core"]["default"]` and
    /// `plugin_settings["mcp-hub"]["default"]` into first-class `router` / `mcp` / `search` fields.
    ///
    /// Returns `true` if any field was populated from legacy plugin settings.
    pub fn migrate_legacy_hubs(&mut self) -> bool {
        let mut migrated = false;
        if self.router.is_empty() {
            let legacy = self.settings("router-core", "default");
            let parsed = RouterConfig::from_legacy_value(&legacy);
            if !parsed.is_empty() {
                self.router = parsed;
                migrated = true;
            }
        }
        let mcp_legacy = self.settings("mcp-hub", "default");
        if self.mcp.is_empty()
            && let Some(obj) = mcp_legacy.as_object()
        {
            let servers: Vec<McpServerRecord> = obj
                .get("servers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| serde_json::from_value::<McpServerRecord>(s.clone()).ok())
                        .filter(|s| !s.id.trim().is_empty() && !s.url.trim().is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let assignments: Vec<McpAssignmentRecord> = obj
                .get("assignments")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| {
                            serde_json::from_value::<McpAssignmentRecord>(a.clone()).ok()
                        })
                        .filter(|a| !a.id.trim().is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if !servers.is_empty() || !assignments.is_empty() {
                self.mcp = McpHubConfig {
                    enabled: true,
                    servers,
                    assignments,
                };
                migrated = true;
            }
        }
        if self.search.is_empty()
            && let Some(sources_arr) = mcp_legacy
                .pointer("/search/sources")
                .and_then(Value::as_array)
        {
            let sources: Vec<SearchSourceRecord> = sources_arr
                .iter()
                .filter_map(parse_search_source_value)
                .collect();
            if !sources.is_empty() {
                self.search = SearchHubConfig { sources };
                migrated = true;
            }
        }
        // 将已有的内置 `mcp` / `search` 配置反向镜像进 `plugin_settings["mcp-hub"]["default"]`，
        // 确保用户切换或升级到独立 `mcp-hub` 插件时已有服务器、分配与搜索源零丢失。
        if !self.mcp.is_empty() || !self.search.is_empty() {
            let needs_mirror = self
                .plugin_settings
                .get("mcp-hub")
                .and_then(|m| m.get("default"))
                .and_then(Value::as_object)
                .is_none_or(|obj| {
                    (!self.mcp.servers.is_empty()
                        && obj
                            .get("servers")
                            .and_then(Value::as_array)
                            .is_none_or(Vec::is_empty))
                        || (!self.mcp.assignments.is_empty()
                            && obj
                                .get("assignments")
                                .and_then(Value::as_array)
                                .is_none_or(Vec::is_empty))
                        || (!self.search.sources.is_empty()
                            && obj
                                .get("search")
                                .and_then(|s| s.get("sources"))
                                .and_then(Value::as_array)
                                .is_none_or(Vec::is_empty))
                });
            if needs_mirror {
                self.sync_mcp_legacy_mirror();
                migrated = true;
            }
        }
        migrated
    }

    /// Synthesize the legacy `mcp-hub` `default` settings JSON view from built-in `mcp` + `search`
    /// config (preserving any unrecognized custom fields in `plugin_settings["mcp-hub"]["default"]`).
    pub fn mcp_hub_settings_view(&self) -> Value {
        let mut out = match self.settings("mcp-hub", "default") {
            Value::Object(m) => Value::Object(m),
            _ => serde_json::json!({}),
        };
        if !self.mcp.is_empty() {
            out["servers"] =
                serde_json::to_value(&self.mcp.servers).unwrap_or(Value::Array(vec![]));
            out["assignments"] =
                serde_json::to_value(&self.mcp.assignments).unwrap_or(Value::Array(vec![]));
        }
        if !self.search.is_empty() {
            out["search"] = serde_json::json!({
                "sources": search_sources_to_legacy_json(&self.search.sources),
            });
        }
        out
    }

    /// Sync first-class `mcp` + `search` fields from a legacy `mcp-hub` `default` settings object.
    pub fn apply_mcp_hub_settings(&mut self, value: &Value) {
        if let Some(servers_arr) = value.get("servers").and_then(Value::as_array) {
            self.mcp.servers = servers_arr
                .iter()
                .filter_map(|s| serde_json::from_value::<McpServerRecord>(s.clone()).ok())
                .filter(|s| !s.id.trim().is_empty() && !s.url.trim().is_empty())
                .collect();
        }
        if let Some(assigns_arr) = value.get("assignments").and_then(Value::as_array) {
            self.mcp.assignments = assigns_arr
                .iter()
                .filter_map(|a| serde_json::from_value::<McpAssignmentRecord>(a.clone()).ok())
                .filter(|a| !a.id.trim().is_empty())
                .collect();
        }
        if let Some(sources_arr) = value.pointer("/search/sources").and_then(Value::as_array) {
            self.search.sources = sources_arr
                .iter()
                .filter_map(parse_search_source_value)
                .collect();
        }
    }

    /// Mirror first-class `router` config back into legacy `plugin_settings["router-core"]["default"]`
    /// so legacy callers remain consistent while migrating.
    pub fn sync_router_legacy_mirror(&mut self) {
        let mut base = match self.settings("router-core", "default") {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        if let Value::Object(router_obj) = self.router.to_legacy_value() {
            for (k, v) in router_obj {
                base.insert(k, v);
            }
            if self.router.default_route.is_none() {
                base.remove("default_route");
            }
        }
        self.plugin_settings
            .entry("router-core".to_string())
            .or_default()
            .insert("default".to_string(), Value::Object(base));
    }

    /// Mirror first-class `mcp` + `search` config back into legacy `plugin_settings["mcp-hub"]["default"]`.
    pub fn sync_mcp_legacy_mirror(&mut self) {
        let mut base = match self.settings("mcp-hub", "default") {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        base.insert(
            "servers".into(),
            serde_json::to_value(&self.mcp.servers).unwrap_or_else(|_| serde_json::json!([])),
        );
        base.insert(
            "assignments".into(),
            serde_json::to_value(&self.mcp.assignments).unwrap_or_else(|_| serde_json::json!([])),
        );
        if self.search.sources.is_empty() {
            if let Some(search_obj) = base.get_mut("search").and_then(Value::as_object_mut) {
                search_obj.insert("sources".into(), serde_json::json!([]));
            }
        } else {
            let mut search_obj = base
                .get("search")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            search_obj.insert(
                "sources".into(),
                Value::Array(search_sources_to_legacy_json(&self.search.sources)),
            );
            base.insert("search".into(), Value::Object(search_obj));
        }
        self.plugin_settings
            .entry("mcp-hub".to_string())
            .or_default()
            .insert("default".to_string(), Value::Object(base));
    }
}

/// Serialize `SearchSourceRecord` entries with explicit `"pool": null` when `pool` is `None`,
/// so `mcp_hub` respects explicit anonymous mode (e.g. AnySearch without a key pool) instead of
/// falling back to `Some(id)` on missing keys.
fn search_sources_to_legacy_json(sources: &[SearchSourceRecord]) -> Vec<Value> {
    sources
        .iter()
        .map(|src| {
            let mut obj = serde_json::Map::new();
            obj.insert("id".into(), Value::String(src.id.clone()));
            obj.insert("kind".into(), Value::String(src.kind.clone()));
            if let Some(base_url) = &src.base_url {
                obj.insert("base_url".into(), Value::String(base_url.clone()));
            }
            obj.insert(
                "pool".into(),
                src.pool
                    .as_ref()
                    .map(|p| Value::String(p.clone()))
                    .unwrap_or(Value::Null),
            );
            obj.insert("enabled".into(), Value::Bool(src.enabled));
            Value::Object(obj)
        })
        .collect()
}

fn parse_search_source_value(v: &Value) -> Option<SearchSourceRecord> {
    match v {
        Value::String(id) => {
            let id = id.trim();
            (!id.is_empty()).then(|| SearchSourceRecord {
                id: id.to_string(),
                kind: id.to_string(),
                base_url: None,
                pool: (id != "searxng").then(|| id.to_string()),
                enabled: true,
            })
        }
        Value::Object(obj) => {
            let id = obj.get("id")?.as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_string();
            let base_url = obj
                .get("base_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let pool = match obj.get("pool") {
                Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let s = s.trim();
                    (!s.is_empty()).then(|| s.to_string())
                }
                _ if kind == "searxng" => None,
                _ => Some(id.to_string()),
            };
            let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            Some(SearchSourceRecord {
                id: id.to_string(),
                kind,
                base_url,
                pool,
                enabled,
            })
        }
        _ => None,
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
    fn update_pool_key_rotates_secret_and_updates_metadata() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        assert!(!cfg.has_pool_keys("provider-minimax", "minimax-cn"));
        let id = cfg
            .add_pool_key(
                &key,
                "provider-minimax",
                "minimax-cn",
                NewPoolKey {
                    label: "cn-old",
                    secret: "sk-old-secret",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add");
        assert!(cfg.has_pool_keys("provider-minimax", "minimax-cn"));
        assert!(!cfg.has_pool_keys("provider-minimax", "minimax-global"));

        // Metadata-only update keeps secret untouched.
        let rotated = cfg
            .update_pool_key(
                &key,
                "provider-minimax",
                "minimax-cn",
                id,
                UpdatePoolKey {
                    label: Some("cn-renamed"),
                    secret: None,
                    weight: Some(0), // clamped to 1
                    priority: Some(3),
                },
            )
            .expect("meta update");
        assert_eq!(rotated, Some(false));
        let keys = cfg
            .pool_keys(&key, "provider-minimax", "minimax-cn")
            .expect("keys");
        assert_eq!(keys[0].label, "cn-renamed");
        assert_eq!(keys[0].secret, "sk-old-secret");
        assert_eq!(keys[0].weight, 1);
        assert_eq!(keys[0].priority, 3);

        // Secret rotation re-seals under the same key_id and never leaks plaintext on disk.
        let rotated = cfg
            .update_pool_key(
                &key,
                "provider-minimax",
                "minimax-cn",
                id,
                UpdatePoolKey {
                    label: None,
                    secret: Some("sk-new-secret"),
                    weight: Some(4),
                    priority: None,
                },
            )
            .expect("secret rotate");
        assert_eq!(rotated, Some(true));
        cfg.save(&path).expect("save");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("sk-old-secret") && !raw.contains("sk-new-secret"));
        let loaded = GatewayConfig::load(&path, &key).expect("load");
        let keys = loaded
            .pool_keys(&key, "provider-minimax", "minimax-cn")
            .expect("keys");
        assert_eq!(keys[0].id, id);
        assert_eq!(keys[0].label, "cn-renamed");
        assert_eq!(keys[0].secret, "sk-new-secret");
        assert_eq!(keys[0].weight, 4);
        assert_eq!(keys[0].priority, 3);

        // Missing pool / key returns Ok(None).
        assert_eq!(
            cfg.update_pool_key(
                &key,
                "provider-minimax",
                "minimax-cn",
                999,
                UpdatePoolKey::default()
            )
            .expect("missing key"),
            None
        );

        // Removing the last pool cleans up the empty plugin entry too.
        assert!(cfg.remove_pool("provider-minimax", "minimax-cn"));
        assert!(!cfg.remove_pool("provider-minimax", "minimax-cn"));
        assert!(!cfg.has_pool_keys("provider-minimax", "minimax-cn"));
        assert!(!cfg.keypools.contains_key("provider-minimax"));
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

    #[test]
    fn migrates_legacy_router_core_and_mcp_hub_settings_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let legacy = serde_json::json!({
            "schema_version": CONFIG_SCHEMA_VERSION,
            "plugin_settings": {
                "router-core": {
                    "default": {
                        "routes": [{
                            "name": "gpt-4o",
                            "strategy": "failover",
                            "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-4o", "protocol": "openai"}]
                        }],
                        "aliases": {"fast": "gpt-4o"},
                        "default_route": "gpt-4o"
                    }
                },
                "mcp-hub": {
                    "default": {
                        "servers": [{
                            "id": "context7",
                            "label": "Context7",
                            "url": "https://mcp.context7.com/mcp",
                            "auth_headers": [{"name": "context7_api_key", "pool": "mcp-context7-0", "bearer": false}]
                        }],
                        "search": {
                            "sources": [
                                "anysearch",
                                {"id": "tavily", "kind": "tavily", "pool": "tavily", "enabled": true}
                            ]
                        },
                        "assignments": [
                            {"id": "context7", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}
                        ]
                    }
                }
            }
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).expect("json")).expect("write");

        let loaded = GatewayConfig::load(&path, &key).expect("load with migration");
        assert_eq!(loaded.router.routes.len(), 1);
        assert_eq!(loaded.router.routes[0].name, "gpt-4o");
        assert_eq!(loaded.router.default_route.as_deref(), Some("gpt-4o"));
        assert_eq!(
            loaded.router.aliases.get("fast").map(String::as_str),
            Some("gpt-4o")
        );

        assert_eq!(loaded.mcp.servers.len(), 1);
        assert_eq!(loaded.mcp.servers[0].id, "context7");
        assert_eq!(loaded.mcp.assignments.len(), 1);
        assert_eq!(loaded.mcp.assignments[0].load_mode, "dynamic");

        assert_eq!(loaded.search.sources.len(), 2);
        assert_eq!(loaded.search.sources[0].id, "anysearch");
        assert_eq!(loaded.search.sources[1].pool.as_deref(), Some("tavily"));

        assert!(loaded.mcp.enabled);
        assert!(!loaded.skills.enabled);
        assert_eq!(loaded.protocol.lossy_mode, "best_effort");
    }

    #[test]
    fn sync_router_legacy_mirror_preserves_decision_and_candidate_metadata() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let decision_cfg = serde_json::json!({
            "enabled": true,
            "kind": "openai_chat",
            "base_url": "https://decision.example.com/v1",
            "model": "router-judge",
            "pool": "judge-pool",
            "min_confidence": 0.72
        });
        let initial = serde_json::json!({
            "schema_version": CONFIG_SCHEMA_VERSION,
            "plugin_settings": {
                "router-core": {
                    "default": {
                        "routes": [
                            {
                                "name": "smart-coding",
                                "strategy": "failover",
                                "decision": decision_cfg,
                                "candidates": [
                                    {
                                        "id": "fast-tier",
                                        "description": "Simple lookups",
                                        "supports_images": false,
                                        "plugin": "provider-std",
                                        "provider": "openai",
                                        "model": "gpt-4o-mini",
                                        "protocol": "openai"
                                    }
                                ]
                            },
                            {
                                "name": "plain-model",
                                "strategy": "failover",
                                "auto_discovered": true,
                                "candidates": [
                                    {
                                        "plugin": "provider-std",
                                        "provider": "openai",
                                        "model": "gpt-4o",
                                        "protocol": "openai"
                                    }
                                ]
                            }
                        ]
                    }
                }
            }
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&initial).expect("json")).expect("write");

        let mut cfg = GatewayConfig::load(&path, &key).expect("load");
        cfg.sync_router_legacy_mirror();

        let mirrored = cfg.settings("router-core", "default");
        assert_eq!(mirrored["routes"][0]["decision"], decision_cfg);
        assert_eq!(mirrored["routes"][0]["candidates"][0]["id"], "fast-tier");
        assert_eq!(
            mirrored["routes"][0]["candidates"][0]["description"],
            "Simple lookups"
        );
        assert_eq!(
            mirrored["routes"][0]["candidates"][0]["supports_images"],
            false
        );
        assert!(mirrored["routes"][1].get("decision").is_none());
        assert!(mirrored["routes"][1]["candidates"][0].get("id").is_none());
        assert!(
            mirrored["routes"][1]["candidates"][0]
                .get("description")
                .is_none()
        );
    }

    #[test]
    fn fresh_install_hubs_default_opt_in_and_explicit_toggle_persists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");

        let fresh = GatewayConfig::default();
        assert!(!fresh.mcp.enabled);
        assert!(fresh.mcp.is_default());
        assert!(!fresh.skills.enabled);
        assert!(fresh.skills.is_default());

        fresh.save(&path).expect("save fresh");
        let reloaded_fresh = GatewayConfig::load(&path, &key).expect("reload fresh");
        assert!(!reloaded_fresh.mcp.enabled);
        assert!(!reloaded_fresh.skills.enabled);

        // Explicit opt-in persists across save/load even with zero servers.
        let mut enabled_cfg = GatewayConfig::default();
        enabled_cfg.mcp.enabled = true;
        enabled_cfg.skills.enabled = true;
        assert!(!enabled_cfg.mcp.is_default());
        assert!(!enabled_cfg.skills.is_default());
        enabled_cfg.save(&path).expect("save enabled");
        let reloaded_enabled = GatewayConfig::load(&path, &key).expect("reload enabled");
        assert!(reloaded_enabled.mcp.enabled);
        assert!(reloaded_enabled.skills.enabled);

        // Explicitly disabled MCP with existing servers + legacy mirror must stay disabled on load.
        let mut disabled_with_servers = reloaded_enabled;
        disabled_with_servers.mcp.enabled = false;
        disabled_with_servers.mcp.servers.push(McpServerRecord {
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            ..Default::default()
        });
        disabled_with_servers.sync_mcp_legacy_mirror();
        disabled_with_servers.save(&path).expect("save disabled");
        let reloaded_disabled = GatewayConfig::load(&path, &key).expect("reload disabled");
        assert!(!reloaded_disabled.mcp.enabled);
        assert_eq!(reloaded_disabled.mcp.servers.len(), 1);

        // Explicit anonymous `pool: None` serializes as JSON `null` in `mcp_hub_settings_view`
        // so built-in `mcp_hub` never falls back to `Some(id)` on missing keys.
        let mut anon_cfg = GatewayConfig::default();
        anon_cfg.search.sources.push(SearchSourceRecord {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: None,
            pool: None,
            enabled: true,
        });
        let view = anon_cfg.mcp_hub_settings_view();
        let src0 = &view["search"]["sources"][0];
        assert!(src0.get("pool").is_some_and(Value::is_null));
    }

    #[test]
    fn model_visibility_all_and_allowlist_modes_roundtrip() {
        let mut cfg = GatewayConfig::default();
        assert!(cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "anthropic/claude-4"));
        assert!(!cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "  "));

        // All mode: everything enabled except disabled list.
        cfg.set_model_selection(
            "provider-std",
            "openai",
            ProviderModelSelection {
                mode: ModelSelectionMode::All,
                enabled: vec![],
                disabled: vec!["gpt-4o-mini".into(), " gpt-4o-mini ".into()],
            },
        );
        assert!(cfg.is_model_enabled("provider-std", "openai", "gpt-5"));
        assert!(!cfg.is_model_enabled("provider-std", "openai", "gpt-4o-mini"));

        // Allowlist mode: only explicitly enabled models are active.
        cfg.set_model_selection(
            "provider-zenmux",
            "zenmux-builder",
            ProviderModelSelection {
                mode: ModelSelectionMode::Allowlist,
                enabled: vec!["anthropic/claude-sonnet-4-6".into()],
                disabled: vec![],
            },
        );
        assert!(cfg.is_model_enabled(
            "provider-zenmux",
            "zenmux-builder",
            "anthropic/claude-sonnet-4-6"
        ));
        assert!(!cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "openai/gpt-5"));

        // Resetting back to default removes map key.
        cfg.set_model_selection("provider-std", "openai", ProviderModelSelection::default());
        assert!(!cfg.model_visibility.contains_key("provider-std/openai"));

        // JSON roundtrip preserves visibility.
        let wire = serde_json::to_string(&cfg).expect("ser");
        let back: GatewayConfig = serde_json::from_str(&wire).expect("de");
        assert_eq!(back.model_visibility, cfg.model_visibility);
    }

    #[test]
    fn model_policy_caps_context_without_inflating_and_resolves_per_agent_overrides() {
        let policy = ModelPolicyConfig {
            global_max_context_tokens: Some(524_288),
            per_agent_max_context_tokens: BTreeMap::from([
                ("claude".into(), 200_000),
                ("codex".into(), 1_000_000),
            ]),
            per_agent_reasoning_effort: BTreeMap::from([
                ("claude".into(), "high".into()),
                ("zed".into(), "medium".into()),
            ]),
        }
        .normalized();

        assert_eq!(policy.effective_context_cap(None), Some(524_288));
        assert_eq!(
            policy.effective_context_cap(Some("opencode")),
            Some(524_288)
        );
        assert_eq!(policy.effective_context_cap(Some("claude")), Some(200_000));
        assert_eq!(policy.effective_context_cap(Some("codex")), Some(1_000_000));

        // Capping 1M model to 512k globally and 200k for claude.
        assert_eq!(policy.cap_context(None, Some(1_048_576)), Some(524_288));
        assert_eq!(
            policy.cap_context(Some("claude"), Some(1_048_576)),
            Some(200_000)
        );
        // Never inflates smaller models!
        assert_eq!(policy.cap_context(None, Some(128_000)), Some(128_000));
        assert_eq!(
            policy.cap_context(Some("codex"), Some(128_000)),
            Some(128_000)
        );
        // Never fabricates a limit for unknown native context.
        assert_eq!(policy.cap_context(None, None), None);
        assert_eq!(policy.cap_context(Some("claude"), None), None);

        assert_eq!(
            policy.reasoning_effort_for_agent(Some("claude")),
            Some("high")
        );
        assert_eq!(
            policy.reasoning_effort_for_agent(Some("zed")),
            Some("medium")
        );
        assert_eq!(policy.reasoning_effort_for_agent(Some("pi")), None);
        assert_eq!(policy.reasoning_effort_for_agent(None), None);
    }

    #[test]
    fn load_auto_migrates_builtin_mcp_and_search_into_plugin_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gateway.json");
        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        cfg.mcp.enabled = true;
        cfg.mcp.servers.push(McpServerRecord {
            id: "ctx7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            auth_pool: None,
            auth_headers: vec![],
            source: None,
        });
        cfg.search.sources.push(SearchSourceRecord {
            id: "anysearch".into(),
            kind: "anysearch".into(),
            base_url: None,
            pool: None,
            enabled: true,
        });
        // 模拟 ADR-0014 期间仅落盘了顶层 mcp/search 而无 plugin_settings["mcp-hub"] 的旧配置
        cfg.plugin_settings.clear();
        cfg.save(&path).expect("save");

        let loaded = GatewayConfig::load(&path, &key).expect("load");
        let mirrored = loaded.settings("mcp-hub", "default");
        assert_eq!(mirrored["servers"][0]["id"], "ctx7");
        assert_eq!(mirrored["search"]["sources"][0]["id"], "anysearch");
    }
}
