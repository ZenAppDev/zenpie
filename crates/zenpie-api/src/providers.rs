use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{default_true, is_false, one};

/// 向 KeyPool 添加一把 Key（`Debug` 自动脱敏 `secret`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddPoolKeyRequest {
    /// 备注。
    pub label: String,
    /// 明文（经 TLS / 本机回环传输，落盘即加密）。
    pub secret: String,
    /// 权重。
    #[serde(default = "one")]
    pub weight: u32,
    /// 优先级。
    #[serde(default)]
    pub priority: u32,
}

impl fmt::Debug for AddPoolKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddPoolKeyRequest")
            .field("label", &self.label)
            .field("secret", &"<redacted>")
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

/// 原地更新 KeyPool 内一把 Key（支持仅改备注/权重/优先级，或轮换凭据明文；`Debug` 自动脱敏 `secret`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdatePoolKeyRequest {
    /// 新备注（省略保持不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 新明文（省略保持原密文；提供时重新加密并重置该 Key 健康态）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// 新权重（省略保持不变，最小为 1）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    /// 新优先级（省略保持不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u32>,
}

impl fmt::Debug for UpdatePoolKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdatePoolKeyRequest")
            .field("label", &self.label)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

/// 供应商声明的一个结构化登录/认证方式（由 `Slot::Provider` 插件 `list-providers` 产出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderAuthMethod {
    /// 方法标识（如 `"device_code"`、`"oauth"`、`"bigmodel"`）。
    pub id: String,
    /// 人类可读展示标签。
    #[serde(default)]
    pub label: String,
    /// 可选认证流类型提示（如 `"device_code"`、`"pkce"`、`"api_key"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
}

/// 活跃供应商插件声明的一个可用供应商（`GET /api/v1/providers`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderDescriptorInfo {
    /// 所属插件 id。
    pub plugin_id: String,
    /// 插件展示名称。
    #[serde(default)]
    pub plugin_name: String,
    /// 供应商 id（通常即默认 KeyPool 名称）。
    pub provider_id: String,
    /// 供应商展示名称。
    #[serde(default)]
    pub name: String,
    /// 支持的认证方式（如 `["api_key"]`、`["device_code"]`、`["api_key", "oauth"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth: Vec<String>,
    /// 是否支持配额查询。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_supported: Option<bool>,
    /// 独立配额管理 KeyPool 提示（省略时默认同 `provider_id`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    /// 供应商类别提示（如 `"official"`、`"aggregator"`、`"custom"`、`"local"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 品牌展示名（用于 UI 聚合展示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_label: Option<String>,
    /// 紧凑短展示名（用于托盘、画布节点等窄空间）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    /// 匹配搜索或展示用的别名列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// 区域标签（如 `"cn"` / `"global"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// 计费方案标识（如 `"payg"` / `"coding_plan"` / `"subscription"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// 计费方案展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    /// 预期 API Key 前缀提示（供 UI 校验与提示）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_prefixes: Vec<String>,
    /// 获取或管理凭据的控制台链接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    /// 结构化登录/认证方式列表（供 UI 直接渲染，无需硬编码登录选项）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<ProviderAuthMethod>,
    /// 额外声明的辅助 KeyPool（如独立管理 Key / 配额 Key）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_pools: Vec<KeyPoolSpec>,
    /// 是否支持用户自定义兼容端点。
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_endpoints: bool,
    /// HTTP 429 响应体中确认该供应商配额/余额耗尽的短语列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    /// 用户显式覆盖的上游协议（省略或 `"auto"` 表示按模型能力原生优先自动匹配）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
}

/// `PUT /api/v1/providers/protocol` 请求体：更新单个供应商的优先上游协议。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdateProviderProtocolRequest {
    /// 目标插件 ID（如 `"provider-std"`）。
    pub plugin_id: String,
    /// 目标供应商 ID（如 `"openai"`）。
    pub provider_id: String,
    /// 期望的上游协议（`None` 或 `"auto"` 表示恢复自动匹配；支持 `"openai"` / `"openai_responses"` / `"anthropic"` / `"gemini"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

/// Additional named KeyPool declared by a provider descriptor (e.g. a separate
/// management/quota key pool alongside the primary inference pool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeyPoolSpec {
    /// KeyPool identifier (matches `plugin.toml` `key_pools`).
    pub pool: String,
    /// Human-readable display label (e.g. `"Management Key"`).
    #[serde(default)]
    pub label: String,
    /// Optional helper description shown in UI forms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional purpose hint (e.g. `"quota"`, `"billing"`, `"admin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Whether configuring this extra pool is optional for normal inference.
    #[serde(default)]
    pub optional: bool,
    /// Optional expected key prefixes for UI hints (e.g. `["sk-mg-v1-"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
    /// Optional console URL where users obtain or manage this key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
}

/// Alias for [`KeyPoolSpec`] when referenced as provider extra-pool metadata.
pub type ProviderExtraPoolSpec = KeyPoolSpec;

/// Extended provider descriptor with capability & UI metadata returned by `GET /api/v1/providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderCapabilityInfo {
    /// Owning plugin ID.
    pub plugin_id: String,
    /// Plugin display name.
    #[serde(default)]
    pub plugin_name: String,
    /// Provider ID (also the default KeyPool name).
    pub provider_id: String,
    /// Provider display name.
    #[serde(default)]
    pub name: String,
    /// Supported auth methods (`["api_key"]`, `["device_code"]`, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth: Vec<String>,
    /// Whether quota query is supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_supported: Option<bool>,
    /// Optional separate quota KeyPool hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    /// Supported canonical inference protocols (e.g., `["openai_chat", "anthropic"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// Whether this provider plugin supports user-defined custom upstream instances.
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_instances: bool,
    /// Whether this provider plugin supports custom endpoints.
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_endpoints: bool,
    /// Optional default upstream API base URL hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_url: Option<String>,
    /// Optional provider category hint (`"official"`, `"aggregator"`, `"custom"`, `"local"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional brand display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_label: Option<String>,
    /// Optional compact short display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    /// Optional display/search aliases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Optional region tag (`"cn"` | `"global"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Optional billing plan identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Optional billing plan display label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    /// Optional expected API key prefixes for UI hints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_prefixes: Vec<String>,
    /// Optional console URL for obtaining or managing credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    /// Optional structured auth/login methods for UI rendering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<ProviderAuthMethod>,
    /// Optional additional KeyPools declared by the provider (e.g. separate management/quota keys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_pools: Vec<KeyPoolSpec>,
    /// Optional HTTP 429 quota-exhaustion body markers declared by the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    /// User-configured preferred upstream wire protocol (`None` = automatic native-first matching).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
}

impl From<ProviderCapabilityInfo> for ProviderDescriptorInfo {
    fn from(info: ProviderCapabilityInfo) -> Self {
        Self {
            plugin_id: info.plugin_id,
            plugin_name: info.plugin_name,
            provider_id: info.provider_id,
            name: info.name,
            auth: info.auth,
            quota_supported: info.quota_supported,
            quota_pool: info.quota_pool,
            kind: info.kind,
            brand_label: info.brand_label,
            short_label: info.short_label,
            aliases: info.aliases,
            region: info.region,
            plan: info.plan,
            plan_label: info.plan_label,
            key_prefixes: info.key_prefixes,
            console_url: info.console_url,
            auth_methods: info.auth_methods,
            extra_pools: info.extra_pools,
            supports_custom_endpoints: info.supports_custom_endpoints,
            quota_exhausted_markers: info.quota_exhausted_markers,
            preferred_protocol: info.preferred_protocol,
        }
    }
}

fn is_true(v: &bool) -> bool {
    *v
}

/// 路由配置中的候选节点 DTO（`GET/PUT /api/v1/router`，由独占 `Slot::Router` 插件消费）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterCandidateDto {
    /// Whether this candidate is active for routing (defaults to `true`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Optional stable candidate ID (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional candidate description (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional image-input capability flag (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
    /// `"provider"` (default) or `"peer"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Local provider plugin ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Provider ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// KeyPool name (defaults to `provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Federated peer alias ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// Upstream model ID.
    #[serde(default)]
    pub model: String,
    /// Single protocol hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Multi-protocol hint list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// Optional cross-protocol translation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_protocol_translation: Option<bool>,
}

impl Default for RouterCandidateDto {
    fn default() -> Self {
        Self {
            enabled: true,
            id: None,
            description: None,
            supports_images: None,
            target: None,
            plugin: None,
            provider: None,
            pool: None,
            peer_id: None,
            model: String::new(),
            protocol: None,
            protocols: Vec::new(),
            allow_protocol_translation: None,
        }
    }
}

/// 路由组 DTO（`GET/PUT /api/v1/router`，由独占 `Slot::Router` 插件消费）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterRouteDto {
    /// Whether this route group is enabled for runtime routing and catalog exposure (default `true`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Logical model name.
    pub name: String,
    /// Optional human-facing display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Optional explicit context window capacity in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    /// `"failover"` (default), `"round_robin"`, or `"random"`.
    #[serde(default = "default_router_strategy")]
    pub strategy: String,
    /// Allow cross-protocol translation when needed (default `true`).
    #[serde(default = "default_true")]
    pub allow_protocol_translation: bool,
    /// Whether this route group was auto-generated by provider model discovery.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_discovered: bool,
    /// Opaque per-route decision configuration (preserved verbatim across `GET/PUT /api/v1/router`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    /// Explicit allowed canonical reasoning effort levels for this route (empty = auto-derive from candidates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// Ordered candidates.
    #[serde(default)]
    pub candidates: Vec<RouterCandidateDto>,
}

fn default_router_strategy() -> String {
    "failover".to_string()
}

impl Default for RouterRouteDto {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            display_name: None,
            max_context_tokens: None,
            strategy: default_router_strategy(),
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

/// 路由器配置 DTO（`GET/PUT /api/v1/router`，由独占 `Slot::Router` 插件消费）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouterConfigDto {
    /// Logical model route groups.
    #[serde(default)]
    pub routes: Vec<RouterRouteDto>,
    /// Logical aliases (`alias -> route_name` or `<peer_id>/<model>`).
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    /// Optional fallback default route group name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,
    /// Disabled direct model IDs (`{provider_id}/{model_id}` or `{peer_id}/{remote_model_id}`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_direct_models: BTreeSet<String>,
}

impl RouterConfigDto {
    /// Whether a direct model ID (`{provider_id}/{model_id}` or `{peer_id}/{remote_model_id}`)
    /// is disabled.
    pub fn is_direct_model_disabled(&self, id: &str) -> bool {
        let trimmed = id.trim();
        !trimmed.is_empty() && self.disabled_direct_models.contains(trimmed)
    }
}

/// 订阅/OAuth 供应商登录第一步请求（`POST /api/v1/providers/{plugin}/{provider}/authorize`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderAuthorizeRequest {
    /// 认证方式（如 `"device_code"`、`"oauth"`、`"bigmodel"`；空字符串表示默认方式）。
    #[serde(default)]
    pub method: String,
}

/// 订阅/OAuth 供应商登录第二步请求（`POST /api/v1/providers/{plugin}/{provider}/finish`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderFinishRequest {
    /// `authorize` 返回的会话标识。
    pub auth_id: String,
    /// 可选用户回填码或回调参数。
    #[serde(default)]
    pub input: String,
    /// 写入 KeyPool 时的备注标签（空时网关默认 `"subscription"`）。
    #[serde(default)]
    pub label: String,
}

/// MCP 远程服务的单个鉴权请求头视图（不含明文，仅含关联 KeyPool 与掩码状态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerAuthHeaderInfo {
    /// 请求头名称（小写，如 `"authorization"`、`"context7_api_key"`、`"x-api-key"`）。
    pub name: String,
    /// 关联的 KeyPool 名称（位于当前 MCP 总控插件命名空间下）。
    pub pool: String,
    /// 是否自动附加 `Bearer ` 前缀。
    #[serde(default)]
    pub bearer: bool,
    /// 该池当前配置的 Key 状态（仅含掩码与健康态，不含明文）。
    #[serde(default)]
    pub keys: Vec<PoolKeyStatus>,
}

/// stdio MCP 环境变量的掩码视图（值存放在 KeyPool）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerEnvInfo {
    /// 环境变量名。
    pub name: String,
    /// 关联的 KeyPool 名称。
    pub pool: String,
    /// 该池当前配置的 Key 状态（不含明文）。
    #[serde(default)]
    pub keys: Vec<PoolKeyStatus>,
}

/// Non-secret OAuth 2.1 authorization status & configuration view for a remote HTTP MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerOAuthInfo {
    /// Whether OAuth 2.1 authentication is enabled for this server.
    #[serde(default)]
    pub enabled: bool,
    /// Whether an encrypted OAuth token credential is currently present in KeyPool.
    #[serde(default)]
    pub signed_in: bool,
    /// Associated encrypted token KeyPool name (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Optional user-configured static OAuth App `client_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Whether a static OAuth App `client_secret` is currently stored encrypted in KeyPool.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_client_secret: bool,
    /// Optional fixed loopback callback port for strict-redirect static OAuth Apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// Optional user-configured custom OAuth scopes (space-separated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_scopes: Option<String>,
    /// Discovered OAuth Authorization Server issuer URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// Granted scope string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Unix timestamp (seconds) when the token was obtained or last refreshed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in_at: Option<u64>,
    /// Access token expiry Unix timestamp (seconds), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// Whether a `refresh_token` is available for automatic renewal.
    #[serde(default)]
    pub has_refresh_token: bool,
    /// Backoff retry-after Unix timestamp (seconds) during transient refresh cooldown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
    /// Whether refresh was permanently rejected and requires interactive re-authentication.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dead: bool,
    /// Health snapshot of the encrypted OAuth token KeyPool (masked, never plaintext).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<PoolKeyStatus>,
}

/// 已接入的一个远程 MCP 服务视图（`GET /api/v1/mcp/servers`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerInfo {
    /// 所属 MCP 总控插件 id（通常为 `"mcp-hub"`）。
    pub plugin_id: String,
    /// 服务 id（如 `"context7"`、`"mcp-github"`）。
    pub id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// Streamable HTTP 端点 URL；stdio 服务为空。
    #[serde(default)]
    pub url: String,
    /// stdio 启动命令；HTTP 服务为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// stdio 启动参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio 环境变量（仅 KeyPool 引用与掩码状态）。
    #[serde(default)]
    pub env: Vec<McpServerEnvInfo>,
    /// 兼容旧配置的单一 Bearer `auth_pool` 名称（若有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_pool: Option<String>,
    /// 归一化后的全部鉴权请求头（同时兼容旧 `auth_pool` 与新版 `auth_headers`）。
    #[serde(default)]
    pub auth_headers: Vec<McpServerAuthHeaderInfo>,
    /// 来源元数据（如 `{"kind": "registry", ...}` 或 `{"kind": "manual"}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    /// 由 `Slot::Mcp` 插件计算产出的规范核心标识（供黄页与已接入列表去重匹配）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_slug: Option<String>,
    /// Non-secret OAuth 2.1 status & configuration view (HTTP servers only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpServerOAuthInfo>,
}

impl McpServerInfo {
    /// 用户可读的连接端点：HTTP URL 或完整 stdio 命令行。
    pub fn endpoint(&self) -> String {
        self.command.as_ref().map_or_else(
            || self.url.clone(),
            |command| {
                std::iter::once(command.clone())
                    .chain(self.args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ")
            },
        )
    }
}

/// 新增或更新 stdio MCP 服务时的单条环境变量输入。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpEnvInput {
    /// 环境变量名。
    pub name: String,
    /// 可选复用的已有池名（更新且不换值时保持原池）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// 新值；更新时省略或留空表示保留原值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// 写入 KeyPool 时的备注标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl fmt::Debug for McpEnvInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpEnvInput")
            .field("name", &self.name)
            .field("pool", &self.pool)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("label", &self.label)
            .finish()
    }
}

/// 新增或更新远程 MCP 服务时的单条鉴权请求头输入。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpAuthHeaderInput {
    /// 请求头名称（如 `"authorization"`、`"context7_api_key"`、`"x-api-key"`）。
    pub name: String,
    /// 是否自动附加 `Bearer ` 前缀。
    #[serde(default)]
    pub bearer: bool,
    /// 可选指定复用的已有池名（更新已有请求头且不换 secret 时保持原池）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// 新凭据明文；更新时省略或留空表示保留原 KeyPool 凭据不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// 写入 KeyPool 时的备注标签（省略时默认使用请求头名称）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl fmt::Debug for McpAuthHeaderInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpAuthHeaderInput")
            .field("name", &self.name)
            .field("bearer", &self.bearer)
            .field("pool", &self.pool)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("label", &self.label)
            .finish()
    }
}

/// Static OAuth App / OAuth 2.1 configuration input when adding or updating a remote HTTP MCP server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthAppInput {
    /// Enable (`true`) or disable (`false`) OAuth 2.1 browser authentication.
    #[serde(default)]
    pub enabled: bool,
    /// Optional static OAuth App `client_id` (omit to use RFC 7591 dynamic client registration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Optional static OAuth App `client_secret` plaintext (redacted in `Debug`, encrypted into KeyPool by host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Explicitly remove a previously saved static `client_secret` on update.
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_client_secret: bool,
    /// Optional fixed loopback callback port for static OAuth Apps requiring an exact redirect URI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// Optional custom space-separated OAuth scopes override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
}

impl fmt::Debug for McpOAuthAppInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOAuthAppInput")
            .field("enabled", &self.enabled)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("clear_client_secret", &self.clear_client_secret)
            .field("callback_port", &self.callback_port)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// 手动添加远程 MCP 服务请求（`POST /api/v1/mcp/servers`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddMcpServerRequest {
    /// 目标 MCP 总控插件 id（省略时自动使用当前激活的 `mcp` 槽位插件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 可选自定义服务 id（省略时按名称自动生成）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// 展示名称。
    pub label: String,
    /// Streamable HTTP 端点 URL；添加 stdio 服务时留空并填写 `command`。
    #[serde(default)]
    pub url: String,
    /// stdio 启动命令；与 `url` 互斥。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// stdio 启动参数。
    #[serde(default)]
    pub args: Vec<String>,
    /// stdio 环境变量（值经 `enc:v1:` 加密存入 KeyPool）。
    #[serde(default)]
    pub env: Vec<McpEnvInput>,
    /// 鉴权请求头列表（明文经 `enc:v1:` 加密存入 KeyPool）。
    #[serde(default)]
    pub auth_headers: Vec<McpAuthHeaderInput>,
    /// 初始可见 Agent 列表（为空时默认全部 Agent 可见）。
    #[serde(default)]
    pub agents: Vec<String>,
    /// Optional OAuth 2.1 configuration (HTTP servers only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthAppInput>,
}

/// 修改远程 MCP 服务请求（`PUT /api/v1/mcp/servers/{id}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdateMcpServerRequest {
    /// 目标 MCP 总控插件 id（省略时自动使用当前激活的 `mcp` 槽位插件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 新展示名称（省略保持不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 新端点 URL（省略保持不变；仅 HTTP 服务可修改并自动同步主机白名单）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 新 stdio 启动命令（省略保持不变；仅 stdio 服务可修改）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// 新 stdio 参数完整列表（`None` 保持不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// 新 stdio 环境变量完整列表（`None` 保持不变；`Some` 替换并同步 KeyPool）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<McpEnvInput>>,
    /// 新鉴权请求头完整列表（`None` 保持不变；`Some` 替换并同步 KeyPool）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_headers: Option<Vec<McpAuthHeaderInput>>,
    /// Optional OAuth 2.1 configuration update (`None` keeps existing OAuth configuration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthAppInput>,
}

/// Step 1 request for MCP OAuth 2.1 authorization (`POST /api/v1/mcp/servers/{id}/oauth/authorize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthAuthorizeRequest {
    /// Loopback callback URL bound by the caller prior to DCR (e.g. `http://127.0.0.1:54321/callback`).
    pub redirect_uri: String,
    /// Optional one-shot static OAuth App `client_id` override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Optional one-shot space-separated OAuth scopes override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
}

/// Step 1 response for MCP OAuth 2.1 authorization (`POST /api/v1/mcp/servers/{id}/oauth/authorize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthAuthorizeResponse {
    /// `"ready"`, `"needs_host_grant"`, or `"error"`.
    pub status: String,
    /// Active `Slot::Mcp` plugin ID (needed by UI for host-grant approval).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_id: String,
    /// Host-generated CSPRNG flow identifier (also used as OAuth `state`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_id: Option<String>,
    /// Browser authorization URL (host-validated `http://`/`https://` with S256 PKCE & `state`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri: Option<String>,
    /// Exact redirect URI registered or used for this flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    /// Loopback callback paths accepted on the local listener.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callback_paths: Vec<String>,
    /// External OAuth hosts requiring explicit user approval when `status == "needs_host_grant"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// Discovery/registration stage where host approval was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Structured error classification when `status == "error"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// Optional human-readable instructions or actionable error detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Discovered OAuth Authorization Server issuer URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
}

/// Step 2 request for MCP OAuth 2.1 token exchange (`POST /api/v1/mcp/servers/{id}/oauth/finish`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthFinishRequest {
    /// Flow identifier returned by `oauth/authorize`.
    pub auth_id: String,
    /// Full loopback callback URL captured from the browser redirect.
    pub callback_url: String,
}

impl fmt::Debug for McpOAuthFinishRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOAuthFinishRequest")
            .field("auth_id", &self.auth_id)
            .field("callback_url", &"<redacted>")
            .finish()
    }
}

/// Step 2 response for MCP OAuth 2.1 token exchange (`POST /api/v1/mcp/servers/{id}/oauth/finish`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthFinishResponse {
    /// `"ok"` or `"needs_host_grant"`.
    #[serde(default)]
    pub status: String,
    /// Active `Slot::Mcp` plugin ID.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_id: String,
    /// External token-endpoint hosts requiring user approval when `status == "needs_host_grant"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// Stage hint when `status == "needs_host_grant"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Updated MCP server info view when `status == "ok"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerInfo>,
    /// Optional human-readable status message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Logout response for MCP OAuth 2.1 (`POST /api/v1/mcp/servers/{id}/oauth/logout`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthLogoutResponse {
    /// Whether logout succeeded.
    pub ok: bool,
    /// Server ID.
    pub id: String,
    /// Updated MCP server info view (static OAuth App settings preserved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerInfo>,
}

/// 单个 MCP 服务暴露的工具/接口摘要（随连通性探测结果返回）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerToolInfo {
    /// 工具原生名称（如 `"search_cloudflare_documentation"`）。
    pub name: String,
    /// 可选展示标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 工具说明。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// 测试远程 MCP 服务连通性响应（`POST /api/v1/mcp/servers/{id}/test`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerTestResult {
    /// 服务 id。
    pub id: String,
    /// 是否连通成功。
    pub ok: bool,
    /// 探测到的工具数量（成功且插件支持时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<usize>,
    /// 探测到的工具/接口明细列表（可选；兼容旧版仅返回 `tool_count` 的插件）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpServerToolInfo>,
    /// 本次探测耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
    /// 提示或已脱敏错误信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// 活跃 `Slot::Tools` 插件反射为标准 MCP 工具的描述条目（`GET /api/v1/mcp/tools`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReflectedToolInfo {
    /// 所属 `Slot::Tools` 插件 id。
    pub plugin_id: String,
    /// 所属插件展示名称。
    #[serde(default)]
    pub plugin_name: String,
    /// 所属插件简介（来自 `plugin.toml` `description`）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_description: String,
    /// 规范化目录与三维矩阵分配 id（`"tool:<plugin_id>::<name>"`）。
    pub tool_id: String,
    /// 工具原生名称。
    pub name: String,
    /// 可选展示标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 工具说明。
    #[serde(default)]
    pub description: String,
    /// 可选分类标识（如 `"search"` / `"media"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// 可选分类展示标签（由插件声明，如 `"联网搜索"` / `"媒体生成"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_label: Option<String>,
    /// 可选搜索与渐进式发现关键词列表（由插件声明）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// 可选 MCP 工具注解（如 `readOnlyHint`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    /// 可选 JSON Schema。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

/// `GET /api/v1/mcp/tools` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReflectedToolsResponse {
    /// 当前所有活跃 `Slot::Tools` 插件反射出的工具列表。
    #[serde(default)]
    pub tools: Vec<ReflectedToolInfo>,
}

/// KeyPool 里一把 Key 的实时状态（02-layout.md）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolKeyStatus {
    /// id。
    pub id: u64,
    /// 备注。
    pub label: String,
    /// 掩码（`sk-••••9f2a`）。
    pub masked: String,
    /// `healthy` / `cooldown` / `half_open` / `invalid`。
    pub health: String,
    /// 冷却剩余秒数。
    pub cooldown_secs: Option<u64>,
    /// 权重。
    pub weight: u32,
    /// 优先级。
    pub priority: u32,
}

/// 一个 KeyPool 的概览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolStatus {
    /// 插件。
    pub plugin: String,
    /// 池 id。
    pub pool: String,
    /// 策略。
    pub strategy: String,
    /// Key 状态。
    pub keys: Vec<PoolKeyStatus>,
}
