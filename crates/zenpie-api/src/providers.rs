use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{default_true, is_false, one};

/// 向 KeyPool 添加一把 Key。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

/// 原地更新 KeyPool 内一把 Key（支持仅改备注/权重/优先级，或轮换凭据明文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

/// 活跃供应商插件声明的一个可用供应商（`GET /api/v1/providers`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderDescriptorInfo {
    /// 所属插件 id（如 `"provider-minimax"`、`"provider-copilot"`）。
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

/// Extended provider descriptor with backward-compatible optional capability hints
/// returned by `GET /api/v1/providers`.
///
/// Deserializers expecting [`ProviderDescriptorInfo`] silently ignore the extra fields, while
/// callers using [`ProviderCapabilityInfo`] receive protocol & custom-instance metadata so Core
/// never needs to hardcode `"provider-std"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderCapabilityInfo {
    /// Owning plugin ID (e.g., `"provider-std"`, `"provider-minimax"`).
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
    /// Optional default upstream API base URL hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_url: Option<String>,
    /// Optional additional KeyPools declared by the provider (e.g. separate management/quota keys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_pools: Vec<KeyPoolSpec>,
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
        }
    }
}

/// Built-in router candidate DTO (`GET/PUT /api/v1/router`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouterCandidateDto {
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
    /// Optional cross-zone fallback override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_cross_zone_fallback: Option<bool>,
    /// Optional cross-protocol translation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_protocol_translation: Option<bool>,
}

/// Built-in route group DTO (`GET/PUT /api/v1/router`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterRouteDto {
    /// Logical model name.
    pub name: String,
    /// `"failover"` (default), `"round_robin"`, or `"random"`.
    #[serde(default = "default_router_strategy")]
    pub strategy: String,
    /// Allow fallback across security zones (default `false`).
    #[serde(default)]
    pub allow_cross_zone_fallback: bool,
    /// Allow cross-protocol translation when needed (default `true`).
    #[serde(default = "default_true")]
    pub allow_protocol_translation: bool,
    /// Whether this route group was auto-generated by provider model discovery.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_discovered: bool,
    /// Opaque per-route decision configuration (preserved verbatim across `GET/PUT /api/v1/router`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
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
            name: String::new(),
            strategy: default_router_strategy(),
            allow_cross_zone_fallback: false,
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: None,
            candidates: Vec::new(),
        }
    }
}

/// Built-in router configuration DTO (`GET/PUT /api/v1/router`).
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
}

#[expect(deprecated)]
mod legacy_hubs {
    use serde::{Deserialize, Serialize};
    use zenpie_decl::Assignment;

    use super::McpServerInfo;
    use crate::default_true;

    /// Built-in WebSearch/Fetch source DTO (retired; use standalone `Slot::Mcp` plugin settings).
    #[deprecated(
        note = "Built-in MCP search config was retired; use standalone Slot::Mcp plugin settings."
    )]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SearchSourceDto {
        /// Source ID (e.g., `"anysearch"`, `"tavily"`, `"exa"`, `"brave"`, `"searxng"`).
        pub id: String,
        /// Provider kind (`"anysearch"` | `"tavily"` | `"exa"` | `"brave"` | `"searxng"`).
        #[serde(default)]
        pub kind: String,
        /// Optional custom base URL.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub base_url: Option<String>,
        /// Optional KeyPool name under `"mcp-hub"`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub pool: Option<String>,
        /// Whether this source is enabled.
        #[serde(default = "default_true")]
        pub enabled: bool,
    }

    impl Default for SearchSourceDto {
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

    /// Built-in WebSearch/Fetch configuration DTO (retired; use standalone `Slot::Mcp` plugin settings).
    #[deprecated(
        note = "Built-in MCP search config was retired; use standalone Slot::Mcp plugin settings."
    )]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
    pub struct SearchConfigDto {
        /// Ordered search sources with automatic failover.
        #[serde(default)]
        pub sources: Vec<SearchSourceDto>,
    }

    /// Built-in MCP Hub overview DTO (retired; use standalone `Slot::Mcp` plugin settings).
    #[deprecated(note = "Built-in MCP Hub was retired; use standalone Slot::Mcp plugin settings.")]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct McpConfigDto {
        /// Whether the built-in MCP Hub is enabled (default `true`).
        #[serde(default = "default_true")]
        pub enabled: bool,
        /// Registered remote MCP servers (redacted auth headers).
        #[serde(default)]
        pub servers: Vec<McpServerInfo>,
        /// Per-entry 3D assignments (`enabled` x `targets` x `load_mode`).
        #[serde(default)]
        pub assignments: Vec<Assignment>,
        /// Built-in WebSearch/Fetch source configuration.
        #[serde(default)]
        pub search: SearchConfigDto,
    }

    impl Default for McpConfigDto {
        fn default() -> Self {
            Self {
                enabled: true,
                servers: Vec::new(),
                assignments: Vec::new(),
                search: SearchConfigDto::default(),
            }
        }
    }

    /// Partial update request for built-in MCP Hub config (retired).
    #[deprecated(note = "Built-in MCP Hub was retired; use standalone Slot::Mcp plugin settings.")]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
    pub struct UpdateMcpConfigRequest {
        /// Enable or disable the built-in MCP Hub when `Some`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub enabled: Option<bool>,
        /// Replace 3D assignments when `Some`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub assignments: Option<Vec<Assignment>>,
        /// Replace WebSearch/Fetch sources when `Some`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub search: Option<SearchConfigDto>,
    }

    /// Built-in Skills Hub configuration DTO (retired).
    #[deprecated(note = "Built-in Skills Hub was retired; use standalone Slot::Skills plugin.")]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SkillsConfigDto {
        /// Whether the built-in Skills Hub is enabled (default `true`).
        #[serde(default = "default_true")]
        pub enabled: bool,
    }

    impl Default for SkillsConfigDto {
        fn default() -> Self {
            Self { enabled: true }
        }
    }
}

pub use legacy_hubs::*;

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
    /// Streamable HTTP 端点 URL。
    pub url: String,
    /// 兼容旧配置的单一 Bearer `auth_pool` 名称（若有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_pool: Option<String>,
    /// 归一化后的全部鉴权请求头（同时兼容旧 `auth_pool` 与新版 `auth_headers`）。
    #[serde(default)]
    pub auth_headers: Vec<McpServerAuthHeaderInfo>,
    /// 来源元数据（如 `{"kind": "registry", ...}` 或 `{"kind": "manual"}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
}

/// 新增或更新远程 MCP 服务时的单条鉴权请求头输入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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
    /// Streamable HTTP 端点 URL。
    pub url: String,
    /// 鉴权请求头列表（明文经 `enc:v1:` 加密存入 KeyPool）。
    #[serde(default)]
    pub auth_headers: Vec<McpAuthHeaderInput>,
    /// 初始可见 Agent 列表（为空时默认全部 Agent 可见）。
    #[serde(default)]
    pub agents: Vec<String>,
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
    /// 新端点 URL（省略保持不变；变更时自动同步主机白名单）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 新鉴权请求头完整列表（`None` 保持不变；`Some` 替换并同步 KeyPool）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_headers: Option<Vec<McpAuthHeaderInput>>,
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
    /// 所属 `Slot::Tools` 插件 id（如 `"tools-web-search"`、`"tools-media-gen"`）。
    pub plugin_id: String,
    /// 所属插件展示名称。
    #[serde(default)]
    pub plugin_name: String,
    /// 规范化目录与三维矩阵分配 id（`"tool:<plugin_id>::<name>"`）。
    pub tool_id: String,
    /// 工具原生名称（如 `"web_search"`、`"generate_image"`）。
    pub name: String,
    /// 可选展示标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 工具说明。
    #[serde(default)]
    pub description: String,
    /// 可选分类标签（如 `"search"` / `"media"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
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

/// KeyPool 里一把 Key 的实时状态（02-layout.md §4.1 `KeyPoolEditor`）。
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
