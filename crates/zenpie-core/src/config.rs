//! 网关持久化配置（`<data>/gateway.json`）。
//!
//! - 管理 Key（`X-Zenpie-Admin-Key`）与 API Key 只存 SHA-256，明文只在创建时返回一次；
//! - KeyPool 凭据以 `enc:v1:` 落盘，加载时整体解密到内存，任一失败整份配置加载失败（fail-closed）；
//! - 插件设置是不透明 JSON，按 `plugin_id → module_id` 存放，宿主只负责持久化与下发，
//!   能力中心三维矩阵（加载什么 / 给谁 / 静动态）就保存在独占总控插件的设置里。

mod ops;
mod pipeline;
mod policy;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::crypto::CryptoError;
use crate::router::RouterConfig;
use crate::strategy::Strategy;

pub use pipeline::{
    DEFAULT_MIDDLEWARE_TIMEOUT_MS, DEFAULT_OBSERVER_EVENTS, DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS,
    DEFAULT_OBSERVER_QUEUE_CAPACITY, DEFAULT_OBSERVER_TIMEOUT_MS, DEFAULT_PROTOCOL_MAX_INSTANCES,
    MAX_OBSERVER_QUEUE_CAPACITY, MAX_PROTOCOL_MAX_INSTANCES, MiddlewareConfigRecord,
    ObserverConfigRecord, PipelineConfigRecord, ProtocolConfigRecord,
};
pub use policy::{
    ModelPolicyConfig, ModelSelectionMode, ProviderModelSelection, WebSearchMode,
    model_visibility_key,
};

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

/// 一把推理面 API Key：可绑定到某个 Agent，按 Agent 收窄模型与 MCP 工具（含 `web_search` / `fetch`）可见范围（01-architecture.md 的「安全边界」一节）。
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

/// 安全域 Profile（06-multi-instance-federation.md 的「网络范围」一节）：可被多把 API Key 复用的安全域收窄规则。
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

/// 对等联邦节点记录（06-multi-instance-federation.md 的「网络范围」一节）。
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
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub(super) fn default_true() -> bool {
    true
}

fn default_local_zone() -> String {
    "local".into()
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
    /// 关联的对等联邦节点（06-multi-instance-federation.md 的「网络范围」一节）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<PeerRecord>,
    /// 安全域 Profile（06-multi-instance-federation.md 的「网络范围」一节）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zone_profiles: Vec<ZoneProfileRecord>,
    /// 中间件与观察者执行管线编排（10-middleware-and-observer.md 的「请求处理链」一节）。
    #[serde(default, skip_serializing_if = "PipelineConfigRecord::is_empty")]
    pub pipeline: PipelineConfigRecord,
    /// 独占 `protocol` 协议转换配置（12-protocol-translation.md）。
    #[serde(default, skip_serializing_if = "ProtocolConfigRecord::is_default")]
    pub protocol: ProtocolConfigRecord,
    /// Built-in model router configuration (auto-migrated from legacy `router-core`).
    #[serde(default, skip_serializing_if = "RouterConfig::is_empty")]
    pub router: RouterConfig,
    /// Global inference WebSearch mode (`auto` | `native_only` | `emulate` | `off`).
    #[serde(default, skip_serializing_if = "WebSearchMode::is_default")]
    pub web_search_mode: WebSearchMode,
    /// Optional per-provider WebSearch mode overrides (`"{plugin_id}/{provider_id}"` or `"{provider_id}"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_web_search_modes: BTreeMap<String, WebSearchMode>,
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
            web_search_mode: WebSearchMode::default(),
            provider_web_search_modes: BTreeMap::new(),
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

/// 校验 Peer URL 传输安全（06-multi-instance-federation.md 的「网络范围」一节）：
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
