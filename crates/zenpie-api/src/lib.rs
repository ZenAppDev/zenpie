//! 管理面 API 契约（`127.0.0.1:3626` 的 `/api/v1/*` 与 SSE，01-architecture.md §6、05 规范 §6.2）。
//!
//! `zenpied` 的 axum 路由与 `zenpie-client` 的请求方法共用这里的路径与类型；桌面端只认这层契约，
//! 不依赖网关实现（tests/deps 分层红线）。所有结构体对未知字段宽容，便于双端独立演进。
//!
//! `1.0` 起按 SemVer 演进（03-plugin-abi.md §8.1）：`1.x` 只追加路径常量、带 `#[serde(default)]` 的字段
//! 与 `#[non_exhaustive]` 枚举的新变体。所有结构体都实现了 `Default`，下游构造时请写
//! `..Default::default()`，追加字段就不会让你的代码编译失败。

#![forbid(unsafe_code)]

pub mod mcp_registry;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use zenpie_decl::{
    ActionSpec, ActionStyle, Assignment, ConfigSchema, FieldKind, FieldSpec, LoadMode,
    PluginUiDescribe, SelectOption, StatusItem, StatusTone, StatusView, Targets, VisibleWhen,
};

/// 管理面鉴权头（§6）。
pub const ADMIN_HEADER: &str = "x-zenpie-admin-key";

/// 多实例对等联邦协议版本（08-multi-instance-federation.md §8.1）。
pub const FEDERATION_PROTOCOL_VERSION: u32 = 1;

/// 联邦标准 HTTP 头常量（08-multi-instance-federation.md §3.2）。
pub mod federation_headers {
    /// 发起转发节点的不可变 `instance_id`（纵深防环）。
    pub const VIA: &str = "x-zenpie-via";
    /// 剩余允许跳数（默认固定为 `0`，单跳非传递止步）。
    pub const HOPS_REMAINING: &str = "x-zenpie-hops-remaining";
    /// 跨节点共享追踪请求 ID。
    pub const REQUEST_ID: &str = "x-zenpie-request-id";
    /// 入口剩余超时预算（毫秒）。
    pub const DEADLINE_MS: &str = "x-zenpie-deadline-ms";
    /// 逻辑 Agent 标识提示（仅收窄，不放大权限）。
    pub const AGENT: &str = "x-zenpie-agent";
    /// 上游节点内部 KeyPool 与同源回退均已耗尽标记（`true`），防止重试风暴。
    pub const EXHAUSTED: &str = "x-zenpie-exhausted";
    /// 网关内部联网搜索模拟防重入标记（`1`），防止联邦转发或二次模拟触发递归死循环。
    pub const SEARCHING: &str = "x-zenpie-searching";
}

/// 默认推理面端口。
pub const DEFAULT_INFERENCE_PORT: u16 = 3625;
/// 默认管理面端口。
pub const DEFAULT_ADMIN_PORT: u16 = 3626;

/// 路径常量。
pub mod paths {
    /// 两个平面共用的健康检查。
    pub const HEALTHZ: &str = "/healthz";
    /// 状态。
    pub const STATUS: &str = "/api/v1/status";
    /// 事件流（SSE）。
    pub const EVENTS: &str = "/api/v1/events";
    /// 插件列表。
    pub const PLUGINS: &str = "/api/v1/plugins";
    /// 管理 Key。
    pub const ADMIN_KEYS: &str = "/api/v1/admin-keys";
    /// 推理面 API Key。
    pub const API_KEYS: &str = "/api/v1/api-keys";
    /// KeyPool 概览。
    pub const KEYPOOLS: &str = "/api/v1/keypools";
    /// 全部活跃模型供应商插件声明的供应商列表（不触发上游配额查询）。
    pub const PROVIDERS: &str = "/api/v1/providers";
    /// 全部活跃模型供应商的配额与余额聚合快照（按需查询，03-plugin-abi.md §3.3）。
    pub const PROVIDERS_QUOTA: &str = "/api/v1/providers/quota";
    /// 供应商模型目录缓存快照（纯本地零阻塞读取，含各供应商拉取状态与 stale 标记）。
    pub const PROVIDERS_MODELS: &str = "/api/v1/providers/models";
    /// 手动强制刷新供应商模型目录（绕过 Fresh TTL，可选增量同步路由）。
    pub const PROVIDERS_MODELS_REFRESH: &str = "/api/v1/providers/models/refresh";
    /// 更新单个供应商的模型启用/停用选择（`All` / `Allowlist`）。
    pub const PROVIDERS_MODELS_SELECTION: &str = "/api/v1/providers/models/selection";
    /// 全局与按 Agent 的模型策略（上下文窗口上限、默认思考强度）。
    pub const MODELS_POLICY: &str = "/api/v1/models/policy";
    /// 本机网络与代理配置读写（`~/.zenpie/config/network.toml`，支持热重载）。
    pub const NETWORK: &str = "/api/v1/network";
    /// 本机代理连通性测试。
    pub const NETWORK_TEST: &str = "/api/v1/network/test";
    /// 已接入的远程 MCP 服务列表与手动新增入口。
    pub const MCP_SERVERS: &str = "/api/v1/mcp/servers";
    /// Built-in MCP Hub configuration (retired; use standalone `Slot::Mcp` plugin settings).
    #[deprecated(note = "Built-in MCP Hub was retired; use standalone Slot::Mcp plugin settings.")]
    pub const MCP_CONFIG: &str = "/api/v1/mcp/config";
    /// Built-in WebSearch/Fetch source configuration (retired; use standalone `Slot::Mcp` plugin settings).
    #[deprecated(
        note = "Built-in MCP search config was retired; use standalone Slot::Mcp plugin settings."
    )]
    pub const MCP_SEARCH: &str = "/api/v1/mcp/search";
    /// Built-in Skills Hub configuration (retired; use standalone `Slot::Skills` plugin).
    #[deprecated(note = "Built-in Skills Hub was retired; use standalone Slot::Skills plugin.")]
    pub const SKILLS_CONFIG: &str = "/api/v1/skills/config";
    /// 全局及按供应商的推理期联网搜索策略（`auto` | `native_only` | `emulate` | `off`）。
    pub const WEB_SEARCH_POLICY: &str = "/api/v1/web-search/policy";
    /// Built-in Router configuration (`routes`, `aliases`, `default_route`).
    pub const ROUTER: &str = "/api/v1/router";
    /// 订阅源。
    pub const SOURCES: &str = "/api/v1/plugins/sources";
    /// 纯本地只读索引目录（仅读本地缓存与已读基线，严禁外网请求，11 规范 §4.3）。
    pub const PLUGIN_CATALOG: &str = "/api/v1/plugins/catalog";
    /// 纯本地只读更新比对（基于本地缓存索引与已装版本比对，严禁外网请求，11 规范 §4.3）。
    pub const PLUGIN_UPDATES: &str = "/api/v1/plugins/updates";
    /// 显式异步索引同步（Fresh TTL + Single-Flight + ETag，11 规范 §4.3）。
    pub const PLUGIN_SYNC: &str = "/api/v1/plugins/sync";
    /// 多源 MCP 黄页来源列表（委托给活跃 `Slot::Mcp` 插件）。
    pub const MCP_REGISTRY_SOURCES: &str = "/api/v1/mcp/registries/sources";
    /// 多源 MCP 黄页搜索（含纯本地缓存模式，委托给活跃 `Slot::Mcp` 插件）。
    pub const MCP_REGISTRY_SEARCH: &str = "/api/v1/mcp/registries/search";
    /// 固定版本的原生审阅数据。
    pub const MCP_REGISTRY_PREVIEW: &str = "/api/v1/mcp/registries/preview";
    /// 确认后原子添加服务与授权。
    pub const MCP_REGISTRY_CONFIRM: &str = "/api/v1/mcp/registries/confirm";
    /// 自发现。
    pub const DISCOVER: &str = "/api/v1/plugins/discover";
    /// 更新检查。
    pub const CHECK_UPDATES: &str = "/api/v1/plugins/check-updates";
    /// 安装（从索引或包 URL）。
    pub const INSTALL: &str = "/api/v1/plugins/install";
    /// 存储空间占用统计（11 规范 §5.3）。
    pub const STORAGE: &str = "/api/v1/storage";
    /// 清理可重建缓存（仅清空 `cache/`，严禁触碰 `config/`、`data/`、`state/`，11 规范 §5.3）。
    pub const STORAGE_CLEAR_CACHE: &str = "/api/v1/storage/clear-cache";
    /// 网关停机（排空后退出，供 daemonctl / OTA 使用）。
    pub const SHUTDOWN: &str = "/api/v1/shutdown";
    /// 最近插件与网关日志（已打码）。
    pub const LOGS: &str = "/api/v1/logs";
    /// 磁盘诊断与审计日志文件清单（`~/.zenpie/logs/`）。
    pub const LOGS_FILES: &str = "/api/v1/logs/files";
    /// 读取单个日志文件的尾部内容（严格目录禁闭校验）。
    pub const LOGS_TAIL: &str = "/api/v1/logs/tail";
    /// 管理面对等节点列表与注册（08 规范 §8.2）。
    pub const PEERS: &str = "/api/v1/peers";
    /// 推理面只读联邦自有能力目录（08 规范 §8.1）。
    pub const FEDERATION_CATALOG: &str = "/v1/federation/catalog";
    /// 安全域 Profile（08 规范 §4.4：API Key 绑定后按 Key ∩ Profile 收窄可用安全域）。
    pub const ZONE_PROFILES: &str = "/api/v1/zone-profiles";
    /// 跨节点请求追踪记录（08 规范 §6.2「用量与日志」联邦视图，按 `X-Zenpie-Request-Id` 关联）。
    pub const REQUESTS: &str = "/api/v1/requests";
    /// 中间件与观察者执行管线配置与运行态（12 规范 §5.2）。
    pub const PIPELINE: &str = "/api/v1/pipeline";
    /// 独占 `protocol` 协议转换槽位配置与运行态（14 规范 §7.2）。
    pub const PROTOCOL: &str = "/api/v1/protocol";
    /// 跨设备同步状态（13 规范 §8.2）。
    pub const SYNC_STATUS: &str = "/api/v1/sync/status";
    /// 跨设备同步配置读写（13 规范 §8.2）。
    pub const SYNC_CONFIG: &str = "/api/v1/sync/config";
    /// 网关规范快照导出（单写者边界，13 规范 §2 / §8.2）。
    pub const SYNC_EXPORT: &str = "/api/v1/sync/export";
    /// 网关规范快照导入（单写者边界，13 规范 §2 / §8.2）。
    pub const SYNC_IMPORT: &str = "/api/v1/sync/import";
    /// 仅只读 `git fetch` 并计算三方差异（13 规范 §8.2）。
    pub const SYNC_FETCH: &str = "/api/v1/sync/fetch";
    /// 预览或应用无冲突远端变更（13 规范 §8.2）。
    pub const SYNC_PULL: &str = "/api/v1/sync/pull";
    /// 规范导出并提交推送本地变更（13 规范 §8.2）。
    pub const SYNC_PUSH: &str = "/api/v1/sync/push";
    /// 逐项解决三方并发冲突（13 规范 §8.2）。
    pub const SYNC_RESOLVE: &str = "/api/v1/sync/resolve";
    /// 独占路由插件的实时决策指标、熔断状态与会话亲和统计（只读）。
    pub const ROUTER_STATUS: &str = "/api/v1/router/status";

    /// `/api/v1/observers/{id}/flush`（12 规范 §5.2）。
    pub fn observer_flush(id: &str) -> String {
        format!("/api/v1/observers/{id}/flush")
    }

    /// `/api/v1/zone-profiles/{id}`。
    pub fn zone_profile(id: &str) -> String {
        format!("/api/v1/zone-profiles/{id}")
    }

    /// `/api/v1/peers/{id}`。
    pub fn peer(id: &str) -> String {
        format!("/api/v1/peers/{id}")
    }

    /// `/api/v1/peers/{id}/probe`。
    pub fn peer_probe(id: &str) -> String {
        format!("/api/v1/peers/{id}/probe")
    }

    /// `/api/v1/plugins/{id}/{action}`。
    pub fn plugin(id: &str, action: &str) -> String {
        format!("/api/v1/plugins/{id}/{action}")
    }

    /// `/api/v1/plugins/{id}`。
    pub fn plugin_root(id: &str) -> String {
        format!("/api/v1/plugins/{id}")
    }

    /// `/api/v1/plugins/{id}/settings/{module}`。
    pub fn settings(id: &str, module: &str) -> String {
        format!("/api/v1/plugins/{id}/settings/{module}")
    }

    /// `/api/v1/plugins/{id}/ui/{method}` (`describe` / `render-view` / `invoke-action`).
    pub fn plugin_ui(id: &str, method: &str) -> String {
        format!("/api/v1/plugins/{id}/ui/{method}")
    }

    /// `/api/v1/keypools/{plugin}/{pool}/keys`。
    pub fn pool_keys(plugin: &str, pool: &str) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/keys")
    }

    /// `/api/v1/keypools/{plugin}/{pool}/keys/{key_id}`。
    pub fn pool_key(plugin: &str, pool: &str, key_id: u64) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/keys/{key_id}")
    }

    /// `/api/v1/keypools/{plugin}/{pool}/strategy`。
    pub fn pool_strategy(plugin: &str, pool: &str) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/strategy")
    }

    /// `/api/v1/providers/{plugin}/{provider}/authorize`。
    pub fn provider_authorize(plugin: &str, provider: &str) -> String {
        format!("/api/v1/providers/{plugin}/{provider}/authorize")
    }

    /// `/api/v1/providers/{plugin}/{provider}/finish`。
    pub fn provider_finish(plugin: &str, provider: &str) -> String {
        format!("/api/v1/providers/{plugin}/{provider}/finish")
    }

    /// `/api/v1/mcp/servers/{id}`。
    pub fn mcp_server(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}")
    }

    /// `/api/v1/mcp/servers/{id}/test`。
    pub fn mcp_server_test(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/test")
    }
}

/// 错误响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApiError {
    /// 稳定错误码（`unauthorized`、`not_found`、`invalid_input` …）。
    pub code: String,
    /// 说明。
    pub message: String,
}

/// 节点所属安全域（08-multi-instance-federation.md §4.3）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NetworkZone {
    /// 当前本机回环（`127.0.0.1` / `::1` / `localhost`）。
    #[default]
    Local,
    /// 公司内网 / 家庭局域网 / 私有组网。
    Intranet,
    /// 公网自托管远端节点。
    External,
}

impl NetworkZone {
    /// 稳定线上传输名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Intranet => "intranet",
            Self::External => "external",
        }
    }

    /// 中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "本机",
            Self::Intranet => "内网",
            Self::External => "远端",
        }
    }

    /// 从字符串宽容解析（未知值降级为 `External`，保守防外泄）。
    pub fn parse_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" => Self::Local,
            "intranet" => Self::Intranet,
            _ => Self::External,
        }
    }

    /// 从节点 URL 推断默认安全域（08 规范 §4.3 推断规则）。
    pub fn infer_from_url(url: &str) -> Self {
        let host = url
            .split_once("://")
            .map_or(url, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host = if host.starts_with('[') {
            host.trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or_default()
        } else {
            host.split(':').next().unwrap_or_default()
        }
        .to_ascii_lowercase();
        if host == "localhost" || host == "127.0.0.1" || host == "::1" {
            return Self::Local;
        }
        if host.ends_with(".local") || host.ends_with(".internal") || host.ends_with(".lan") {
            return Self::Intranet;
        }
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => {
                    let o = v4.octets();
                    if v4.is_loopback() {
                        Self::Local
                    } else if v4.is_private()
                        || v4.is_link_local()
                        || (o[0] == 100 && (64..=127).contains(&o[1]))
                    {
                        Self::Intranet
                    } else {
                        Self::External
                    }
                }
                std::net::IpAddr::V6(v6) => {
                    if v6.is_loopback() {
                        Self::Local
                    } else if (v6.segments()[0] & 0xfe00) == 0xfc00
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                    {
                        Self::Intranet
                    } else {
                        Self::External
                    }
                }
            };
        }
        Self::External
    }
}

/// 网关推理期联网搜索处理模式（原生透传/跨协议转换 vs 经 `Slot::Mcp` 插件模拟）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WebSearchMode {
    /// 优先走上游原厂/模型原生搜索，不支持时自动由活跃 `Slot::Mcp` 插件模拟（默认）。
    #[default]
    Auto,
    /// 仅在目标原生支持时透传或转换搜索工具，绝不触发插件模拟。
    NativeOnly,
    /// 强制拦截原生搜索工具并统一由活跃 `Slot::Mcp` 插件模拟执行。
    Emulate,
    /// 关闭网关联网搜索处理（跳过原生搜索注入与插件模拟）。
    Off,
}

impl WebSearchMode {
    /// 稳定线上传输名（`auto` | `native_only` | `emulate` | `off`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NativeOnly => "native_only",
            Self::Emulate => "emulate",
            Self::Off => "off",
        }
    }

    /// 宽容解析线上传输名。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "native_only" | "native" => Some(Self::NativeOnly),
            "emulate" => Some(Self::Emulate),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// 是否为默认值（`Auto`）。
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// 网关联网搜索策略 DTO（`GET/PUT /api/v1/web-search/policy`）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebSearchPolicyDto {
    /// 全局默认模式。
    #[serde(default)]
    pub mode: WebSearchMode,
    /// 按供应商覆盖（键为 `"{plugin_id}/{provider_id}"` 或 `"{provider_id}"`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_provider: BTreeMap<String, WebSearchMode>,
}

/// 单个模型声明的原生联网搜索能力与厂商协议差异。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWebSearchCapability {
    /// 支持原生搜索的规范协议列表（如 `["anthropic", "openai_responses", "openai_chat", "gemini"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// 原生搜索能否与普通函数工具（`functionDeclarations` / `tools`）共存（Gemini 为 `false`）。
    #[serde(default = "default_true")]
    pub with_function_tools: bool,
    /// 厂商特异标记（如 `"omit_include_sources"`、`"ark_minimal_tool"`、`"openrouter_web_plugin"`、`"deepseek_native_web_tools"`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quirks: Vec<String>,
}

impl Default for ModelWebSearchCapability {
    fn default() -> Self {
        Self {
            protocols: Vec::new(),
            with_function_tools: true,
            quirks: Vec::new(),
        }
    }
}

/// `GET /api/v1/status`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Status {
    /// 版本。
    pub version: String,
    /// 不可变节点身份（`inst_<id>`，08 规范 §3.2）。
    #[serde(default)]
    pub instance_id: String,
    /// 节点安全域。
    #[serde(default)]
    pub zone: NetworkZone,
    /// 联邦协议版本。
    #[serde(default)]
    pub federation_protocol_version: u32,
    /// 推理面地址。
    pub inference_addr: String,
    /// 管理面地址。
    pub admin_addr: String,
    /// 已启动秒数。
    pub uptime_secs: u64,
    /// 是否处于安全模式。
    pub safe_mode: bool,
    /// 配置修订号：任何管理写操作都会递增，桌面端据此无感刷新。
    pub revision: u64,
    /// Whether an external `Slot::Mcp` plugin is currently active on the gateway.
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,
    /// Deprecated: `skills` runs strictly in `zenpie-agent` via external `Slot::Skills` plugin.
    #[serde(default)]
    pub skills_enabled: bool,
    /// 当前全局推理期联网搜索模式。
    #[serde(default)]
    pub web_search_mode: WebSearchMode,
}

/// 插件在网关里的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginState {
    /// 已上线（`lazy` 插件可能尚未实例化）。
    Active {
        /// 是否已实例化。
        instantiated: bool,
    },
    /// 通过守门但未启用。
    #[default]
    Inactive,
    /// 等待用户确认（首次安装、哈希或权限变化）。
    PendingConfirmation {
        /// 原因（人类可读）。
        reasons: Vec<String>,
    },
    /// 被拒绝（清单非法、版本不兼容、独占冲突 …）。
    Rejected {
        /// 原因。
        reason: String,
    },
    /// 初始化崩溃被隔离。
    Quarantined,
    /// 加载失败。
    Failed {
        /// 原因。
        reason: String,
    },
}

/// 插件声明的界面入口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUi {
    /// `capability` 或 `none`。
    pub nav_slot: String,
    /// 页面模板。
    pub layout: Option<String>,
    /// 标签。
    pub label: Option<String>,
}

/// 一个插件槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlotInfo {
    /// 槽位。
    pub slot: String,
    /// 基数。
    pub cardinality: String,
}

/// `GET /api/v1/plugins` 的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginInfo {
    /// id。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 一句话说明。
    #[serde(default)]
    pub description: String,
    /// 版本。
    pub version: String,
    /// 形态。
    pub kind: String,
    /// 槽位。
    pub slots: Vec<SlotInfo>,
    /// 联合 SHA-256。
    pub sha256: Option<String>,
    /// 来源。
    pub source: String,
    /// 是否被用户启用。
    pub enabled: bool,
    /// 状态。
    #[serde(flatten)]
    pub state: PluginState,
    /// 界面入口。
    pub ui: Option<PluginUi>,
    /// 申请的能力（权限审批展示用）。
    pub capabilities: Value,
}

/// `POST /api/v1/plugins/{id}/confirm`：确认当前摘要（防止确认的不是用户看到的那一版）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConfirmRequest {
    /// 用户在对话框里看到的联合 SHA-256。
    pub expected_sha256: String,
}

/// 新建凭据请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyRequest {
    /// 备注。
    pub label: String,
    /// 绑定 Agent（仅 API Key）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 允许的模型（仅 API Key）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// 允许访问的安全域白名单（空为不限，用于 Project Profile 防外泄收窄，08 规范 §4.4）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<NetworkZone>,
    /// 允许访问的环境标签白名单（如 `["公司"]`，空为不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    /// 绑定的安全域 Profile id（仅 API Key）：生效范围为 Key 自身白名单与 Profile 的交集；
    /// Profile 被删除或不存在时该 Key 一律拒绝访问任何安全域（fail-closed）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// 新建凭据响应：明文只在这里出现一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyResponse {
    /// id。
    pub id: String,
    /// 明文。
    pub secret: String,
}

/// 凭据概览（不含明文与哈希）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeySummary {
    /// id。
    pub id: String,
    /// 备注。
    pub label: String,
    /// 绑定 Agent。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Key 自身的安全域白名单（空为不限，仅 API Key）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<NetworkZone>,
    /// Key 自身的环境标签白名单（空为不限，仅 API Key）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    /// 绑定的安全域 Profile id（仅 API Key）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// 创建时间。
    pub created_at: u64,
}

/// 安全域 Profile（08 规范 §4.4）：一组可复用的安全域 / 环境标签收窄规则。
///
/// 多把 API Key（例如公司仓库里各个 Agent 用的 Key）绑定同一个 Profile 后，改一处即可同时收窄；
/// 空白名单表示该维度不限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ZoneProfile {
    /// 稳定 id（小写字母、数字与 `-` / `_`）。
    pub id: String,
    /// 展示名（如「公司仓库 · 仅内网」）。
    #[serde(default)]
    pub label: String,
    /// 允许访问的安全域（空为不限）。
    #[serde(default)]
    pub allowed_zones: Vec<NetworkZone>,
    /// 允许访问的环境标签（空为不限）。
    #[serde(default)]
    pub allowed_envs: Vec<String>,
}

/// 一次请求在本节点上尝试过的一跳（本机 provider、单跳对等节点或 MCP 工具）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TraceHop {
    /// `provider`（本机 provider 插件）/ `peer`（单跳对等节点）/ `mcp`（本机 MCP 总控）。
    pub target: String,
    /// 本机插件 id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// provider 实例。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 对等节点别名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// 上游模型或工具名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 上游 HTTP 状态（未发出请求时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// 本跳耗时（毫秒；流式响应为收到响应头的时间）。
    #[serde(default)]
    pub latency_ms: u64,
    /// `ok` / `failed` / `skipped`（离线或已耗尽，未发请求）/ `blocked`（安全域策略拦截）。
    pub outcome: String,
    /// 补充说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 实际发往上游的目标协议（14 规范 §7.2；未发生转换时可为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_protocol: Option<String>,
    /// 本跳是否触发了跨协议转换。
    #[serde(default, skip_serializing_if = "is_false")]
    pub translated: bool,
    /// 本跳跨协议转换产生的有损降级警告摘要（`best_effort` 模式）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translation_warnings: Vec<String>,
}

/// 单次推理请求的动态路由决策与会话亲和追踪摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RouteDecisionTrace {
    /// 本次结果：`"selected"` | `"affinity_hit"` | `"single_candidate"` | `"fallback"`。
    #[serde(default)]
    pub status: String,
    /// 亲和状态变化：`"hit"` | `"created"` | `"broken"`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity: Option<String>,
    /// 亲和被打破的原因：`"target_unhealthy"` | `"capability_mismatch"` | `"context_compacted"`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affinity_break_reason: Option<String>,
    /// 选中的候选 `id`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_candidate: Option<String>,
    /// 决策置信度（`0.0..=1.0`，仅实际调用决策返回合法分值时填入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// 本次外部决策调用生效的动态超时阈值（毫秒；未发起外部决策调用时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_timeout_ms: Option<u64>,
    /// 决策阶段耗时（毫秒；亲和命中、单候选或熔断跳过时为 `0`）。
    #[serde(default)]
    pub latency_ms: u64,
    /// 退回默认顺序的原因码（仅 `status == "fallback"` 时有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// `GET /api/v1/router/status` 响应体。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RouterStatus {
    /// 当前激活的独占路由插件 ID（未激活任何路由插件时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 开启了动态决策的各路由组延迟窗口与熔断器状态。
    #[serde(default)]
    pub groups: Vec<RouterGroupStatus>,
    /// 全局会话亲和表统计。
    #[serde(default)]
    pub affinity: AffinityStats,
}

/// 单个决策路由组的滑动延迟窗口与统一熔断状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouterGroupStatus {
    /// 路由组名称。
    #[serde(default)]
    pub name: String,
    /// 当前窗口内样本数（`0..=50`）。
    #[serde(default)]
    pub sample_count: usize,
    /// 窗口内耗时 `p50`（毫秒；无样本时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ms: Option<u64>,
    /// 窗口内耗时 `p90`（毫秒；无样本时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_ms: Option<u64>,
    /// 当前生效的决策请求超时（毫秒；样本 `< 10` 或半开探测时为配置上限 `timeout_ms`）。
    #[serde(default)]
    pub effective_timeout_ms: u64,
    /// 熔断器状态：`"closed"` | `"open"` | `"half_open"`。
    #[serde(default)]
    pub breaker_state: String,
    /// 距离当前冷却结束的剩余毫秒数（非冷却期为 `0`）。
    #[serde(default)]
    pub cooldown_remaining_ms: u64,
}

/// 全局会话亲和表汇总指标。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AffinityStats {
    /// 当前未过期的活跃亲和条目数。
    #[serde(default)]
    pub entries: usize,
    /// 配置的亲和表总容量上限（默认 `10000`）。
    #[serde(default)]
    pub capacity: usize,
    /// 累计亲和命中次数。
    #[serde(default)]
    pub hits: u64,
    /// 累计新建亲和次数。
    #[serde(default)]
    pub created: u64,
    /// 累计因故障、能力不匹配或上下文压缩打破亲和重选次数。
    #[serde(default)]
    pub broken: u64,
    /// 亲和命中率：`hits / (hits + created + broken)`；分母为 `0` 时为 `0.0`。
    #[serde(default)]
    pub hit_rate: f64,
}

/// 一次推理或 MCP 工具调用在本节点上的追踪记录（`GET /api/v1/requests`）。
///
/// 跨节点时两端用同一个 `request_id`；对端记录的 `via` 含入口节点的 `instance_id`，
/// 桌面端据此把多台节点的记录串成完整调用链（08 规范 §6.2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RequestTrace {
    /// 跨节点共享追踪 ID（`X-Zenpie-Request-Id`）。
    pub request_id: String,
    /// 记录这条追踪的节点 `instance_id`。
    pub instance_id: String,
    /// 开始时间（Unix 毫秒）。
    pub started_at_ms: u64,
    /// `inference` / `mcp`。
    pub kind: String,
    /// 调用方 Agent（API Key 绑定或 `X-Zenpie-Agent` 提示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 调用方 API Key id。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// 请求的模型或工具名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 协议（`openai` / `anthropic` / `gemini`；MCP 为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// 上游转发节点的 `instance_id`（`X-Zenpie-Via`，入口节点为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
    /// 返回给调用方的 HTTP 状态。
    pub status: u16,
    /// 本节点总耗时（毫秒；流式响应会在流结束时回填完整耗时）。
    pub total_ms: u64,
    /// 首字耗时 TTFT（毫秒：从请求进入网关到收到上游首个内容块/Token 的耗时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    /// 输入 Token 总数（统一含缓存读取与缓存写入，便于跨协议计算缓存命中率）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// 输出 Token 总数（Gemini 含 thinking Token）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Prompt Cache 命中读取 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Prompt Cache 写入创建 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// 本次是否触发了用户显式放行的跨安全域回退（08 规范 §4.3）。
    #[serde(default)]
    pub cross_zone_fallback: bool,
    /// 实际发往上游的路由模型 ID（来自最终承接跳）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_model: Option<String>,
    /// 上游响应载荷回传的实际服务模型 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_model: Option<String>,
    /// 生效的思考强度（入站请求解析或网关按 Agent 策略注入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// 上游返回的思考/推理 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// 响应流中是否观测到思考/推理内容块（如 Anthropic 未单独回报 token 时的 `thinking` 增量）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning_observed: bool,
    /// 上游结束原因（如 `stop`、`end_turn`、`STOP`、`max_tokens`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// 请求失败或降级时的已脱敏错误摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    /// 依次尝试的各跳。
    #[serde(default)]
    pub hops: Vec<TraceHop>,
    /// 动态路由决策与亲和详情（未开启决策的静态路由组或 MCP 请求为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<RouteDecisionTrace>,
    /// 本次请求执行的联网搜索次数（原生上游汇报或插件模拟轮次）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_requests: Option<u32>,
    /// 本次请求实际生效的联网搜索方式（`"native"` | `"emulated"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_mode: Option<String>,
}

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

#[allow(deprecated)]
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
#[allow(deprecated)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchConfigDto {
    /// Ordered search sources with automatic failover.
    #[serde(default)]
    pub sources: Vec<SearchSourceDto>,
}

/// Built-in MCP Hub overview DTO (retired; use standalone `Slot::Mcp` plugin settings).
#[deprecated(note = "Built-in MCP Hub was retired; use standalone Slot::Mcp plugin settings.")]
#[allow(deprecated)]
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

#[allow(deprecated)]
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
#[allow(deprecated)]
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

#[allow(deprecated)]
impl Default for SkillsConfigDto {
    fn default() -> Self {
        Self { enabled: true }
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

fn one() -> u32 {
    1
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

// ------------------------------------------------------------------ 供应商配额与余额契约（03-plugin-abi.md §3.3）

/// 单个供应商配额查询状态（`GET /api/v1/providers/quota`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderQuotaStatus {
    /// 已成功拉取配额或余额快照。
    Ok,
    /// 尚未配置查询所需的 API Key、管理 Key 或 OAuth 凭据。
    Unconfigured,
    /// 该供应商不支持配额查询。
    #[default]
    Unsupported,
    /// 上游查询失败、凭据无效或超时（单供应商隔离，不影响其它条目）。
    Error,
}

/// 订阅 / 滚动配额周期窗口（如 5 小时、7 天、本月）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaWindow {
    /// 窗口名称。
    #[serde(default)]
    pub name: String,
    /// 已用量（未知时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    /// 总额度上限（未知时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// 使用率百分比（`0.0..=100.0`，超限时可高于 100）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_percent: Option<f64>,
    /// 下次重置时间（ISO-8601）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// 周期内剩余可重置次数（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_resets: Option<u64>,
    /// 单窗口专属单位（可选；缺省时继承外层 `ProviderQuotaSnapshot.unit`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 是否为附属次要窗口（如视频/图像独立配额，可选）。
    #[serde(default)]
    pub aside: bool,
}

/// 归一化后的供应商配额与余额快照（03-plugin-abi.md §3.3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaSnapshot {
    /// 计费方案或 provider 标识（兼容 `plan` 与 `provider_id`）。
    #[serde(
        default,
        alias = "provider_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan: Option<String>,
    /// 展示名（如 `"ZenMux Builder Plan"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 订阅等级 / 套餐名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// 额度单位（如 `"Flows"`、`"Prompts"`、`"Tokens"`、`"Credits"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// 上游账户状态原值（如 `"healthy"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_status: Option<String>,
    /// 账户是否健康（省略时由界面按健康展示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    /// 账户或额度告警提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// 订阅到期时间（ISO-8601）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// 货币代码（如 `"usd"`、`"CNY"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// 数值余额（允许负值表示透支）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<f64>,
    /// 格式化余额展示文本（如 `"$12.3456"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// 充值余额（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_up: Option<f64>,
    /// 赠送余额（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonus: Option<f64>,
    /// 订阅 / 滚动配额窗口列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<ProviderQuotaWindow>,
    /// 供应商返回的原始 JSON（无损保留额外扩展字段）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

/// 单个供应商的配额查询条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaEntry {
    /// 插件 id（如 `"provider-zenmux"`）。
    pub plugin_id: String,
    /// provider id（如 `"zenmux-builder"`）。
    pub provider_id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// 关联的 KeyPool 提示（使用独立管理池时用于界面引导；省略时默认同 `provider_id`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    /// 查询状态。
    #[serde(default)]
    pub status: ProviderQuotaStatus,
    /// `status == Ok` 时的归一化快照。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<ProviderQuotaSnapshot>,
    /// `Unconfigured` / `Unsupported` / `Error` 时的已脱敏提示或错误说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 本次查询耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
}

/// `GET /api/v1/providers/quota` 聚合响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaResponse {
    /// 快照生成时间（Unix 秒）。
    #[serde(default)]
    pub fetched_at: u64,
    /// 各活跃 provider 的配额条目（按 `(plugin_id, provider_id)` 排序）。
    #[serde(default)]
    pub entries: Vec<ProviderQuotaEntry>,
}

/// 单个供应商模型目录拉取状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderModelFetchStatus {
    /// 最近一次拉取成功。
    #[default]
    Ok,
    /// 尚未配置任何凭据（自动刷新跳过）。
    Unconfigured,
    /// 插件不支持 `provider.models`。
    Unsupported,
    /// 最近一次拉取失败（保留旧缓存并标为 stale）。
    Error,
}

/// 归一化模型上下文与输出上限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderModelLimit {
    /// 上下文窗口上限（token）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// 单次最大输出（token）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

fn default_selection_mode_all() -> String {
    "all".to_string()
}

/// 归一化后的单条供应商模型元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelItem {
    /// 模型 ID（推理请求与路由主键）。
    pub id: String,
    /// 展示名（缺省回退为 `id`）。
    #[serde(default)]
    pub name: String,
    /// 归属方 / 厂商标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    /// 该模型支持的对外协议（`openai` / `anthropic` / `gemini`）。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 上下文与输出上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
    /// 能力描述（如推理、工具调用、多模态输入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Value>,
    /// 推荐推理接口标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_api: Option<String>,
    /// 支持的推理接口列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_apis: Vec<String>,
    /// 该模型是否在当前供应商可见性规则下启用（默认 `true`）。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 有序的思考强度档位列表（按插件真源或推理模型协议兜底解析；非推理模型恒为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 插件或模型声明的默认思考强度（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    /// 模型原生联网搜索能力及厂商差异（由供应商插件或目录补全提供）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<ModelWebSearchCapability>,
}

impl Default for ProviderModelItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            owned_by: None,
            protocols: Vec::new(),
            limit: None,
            capabilities: None,
            preferred_api: None,
            supported_apis: Vec::new(),
            enabled: true,
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            web_search: None,
        }
    }
}

/// 单个 `(plugin_id, provider_id)` 的模型目录缓存条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsEntry {
    /// 插件 id（如 `"provider-std"`、`"provider-minimax"`）。
    pub plugin_id: String,
    /// 供应商 id（如 `"openai"`、`"minimax-cn"`）。
    pub provider_id: String,
    /// 展示名称。
    #[serde(default)]
    pub label: String,
    /// 凭据所在的 KeyPool 名称。
    #[serde(default)]
    pub pool: String,
    /// 供应商默认协议集合。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 最近一次拉取状态。
    #[serde(default)]
    pub status: ProviderModelFetchStatus,
    /// 已发现的模型列表（上游失败时保留最近一次成功结果）。
    #[serde(default)]
    pub models: Vec<ProviderModelItem>,
    /// 最近一次成功拉取的 Unix 秒时间戳（`0` 表示从未成功）。
    #[serde(default)]
    pub fetched_at: u64,
    /// 缓存是否已过 Fresh TTL 或处于失败降级态。
    #[serde(default)]
    pub stale: bool,
    /// 最近一次脱敏后的错误提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 最近一次拉取耗时（毫秒）。
    #[serde(default)]
    pub latency_ms: u64,
    /// 本次刷新较上次新增的模型 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// 本次刷新较上次下线的模型 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// 当前模型选择模式（`"all"` | `"allowlist"`）。
    #[serde(default = "default_selection_mode_all")]
    pub selection_mode: String,
    /// 当前已启用的模型数量。
    #[serde(default)]
    pub enabled_count: usize,
}

impl Default for ProviderModelsEntry {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            label: String::new(),
            pool: String::new(),
            protocols: Vec::new(),
            status: ProviderModelFetchStatus::default(),
            models: Vec::new(),
            fetched_at: 0,
            stale: false,
            error: None,
            latency_ms: 0,
            added: Vec::new(),
            removed: Vec::new(),
            selection_mode: default_selection_mode_all(),
            enabled_count: 0,
        }
    }
}

/// `PUT /api/v1/providers/models/selection` 请求体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProviderModelsSelectionRequest {
    /// 目标插件 ID（如 `"provider-zenmux"`）。
    pub plugin_id: String,
    /// 目标供应商 ID（如 `"zenmux-builder"`）。
    pub provider_id: String,
    /// 选择模式：`"all"`（默认全开，仅排除 `disabled`）或 `"allowlist"`（仅启用 `enabled`）。
    #[serde(default = "default_selection_mode_all")]
    pub mode: String,
    /// 显式启用的模型 ID（`allowlist` 模式下生效）。
    #[serde(default)]
    pub enabled: Vec<String>,
    /// 显式停用的模型 ID（`all` 模式下生效）。
    #[serde(default)]
    pub disabled: Vec<String>,
}

impl Default for UpdateProviderModelsSelectionRequest {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            mode: default_selection_mode_all(),
            enabled: Vec::new(),
            disabled: Vec::new(),
        }
    }
}

/// 模型归属供应商元信息（附加于 `/v1/models` 条目 `providers[]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelProviderOrigin {
    /// 所属插件 ID（如 `"provider-std"`）。
    pub plugin: String,
    /// 供应商 ID（如 `"anthropic"`）。
    pub provider: String,
    /// 人类可读展示名（如 `"Anthropic"`）。
    #[serde(default)]
    pub label: String,
}

/// `/v1/models` 响应单条模型的富结构视图（兼容标准 OpenAI 字段与 ZenPie 增量扩展字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InferenceModelItem {
    /// 路由模型 ID。
    pub id: String,
    /// OpenAI 兼容归属标识。
    #[serde(default)]
    pub owned_by: String,
    /// 所属安全域。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// 所属环境标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 该模型支持的规范协议列表（如 `["openai_chat", "anthropic"]` 或 `["embeddings"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// 是否经跨协议转换可达。
    #[serde(default)]
    pub translated: bool,
    /// 背后承接的供应商来源列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ModelProviderOrigin>,
    /// 支持的思考强度档位列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 默认思考强度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    /// 已应用全局/按 Agent 上下文上限裁剪后的模型窗口与输出上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
}

/// 全局与按 Agent 模型策略 DTO（`GET/PUT /api/v1/models/policy`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelPolicyDto {
    /// 全局最大上下文窗口上限（token，如 `524288`）；`None` 表示不限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    /// 按 Agent 覆盖的最大上下文窗口上限（`agent_id -> tokens`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    /// 按 Agent 配置的默认思考强度（`agent_id -> effort`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

impl ModelPolicyDto {
    /// 解析针对指定 Agent 的有效上下文窗口上限（Agent 级覆盖优先于全局上限）。
    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(a) = agent.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&cap) = self.per_agent_max_context_tokens.get(a)
            && cap > 0
        {
            return Some(cap);
        }
        self.global_max_context_tokens.filter(|&v| v > 0)
    }

    /// 将上下文上限应用到模型原生上下文窗口：`min(native, cap)`（绝不放大更小的模型，也不凭空伪造上限）。
    pub fn cap_context(&self, agent: Option<&str>, native: Option<u64>) -> Option<u64> {
        let native = native?;
        match self.effective_context_cap(agent) {
            Some(cap) => Some(native.min(cap)),
            None => Some(native),
        }
    }

    /// 查询指定 Agent 配置的默认思考强度。
    pub fn reasoning_effort_for_agent(&self, agent: Option<&str>) -> Option<&str> {
        let a = agent.map(str::trim).filter(|s| !s.is_empty())?;
        self.per_agent_reasoning_effort
            .get(a)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

fn default_network_mode() -> String {
    "system".to_string()
}

/// 本机网络与代理配置 DTO（`GET/PUT /api/v1/network`，对应 `~/.zenpie/config/network.toml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfigDto {
    /// 代理模式：`"system"`（默认）/ `"custom"` / `"direct"`。
    #[serde(default = "default_network_mode")]
    pub mode: String,
    /// 自定义 HTTP 代理 URL。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_proxy: Option<String>,
    /// 自定义 HTTPS 代理 URL。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_proxy: Option<String>,
    /// 自定义全局代理 URL（支持 `http://` / `https://` / `socks5://` / `socks5h://`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_proxy: Option<String>,
    /// 代理绕过规则（逗号或分号分隔）。
    #[serde(default)]
    pub no_proxy: String,
    /// 只读生效来源（`"direct"` / `"custom"` / `"env"` / `"windows-wininet"` / `"macos-scutil"` / `"none"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_source: Option<String>,
    /// 只读生效代理摘要（密码已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_proxy: Option<String>,
}

impl Default for NetworkConfigDto {
    fn default() -> Self {
        Self {
            mode: default_network_mode(),
            http_proxy: None,
            https_proxy: None,
            all_proxy: None,
            no_proxy: String::new(),
            effective_source: None,
            effective_proxy: None,
        }
    }
}

/// `POST /api/v1/network/test` 请求体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetworkTestRequest {
    /// 可选待测网络配置（省略时使用当前已保存的 `network.toml`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<NetworkConfigDto>,
    /// 探测目标 URL（省略时默认 `"https://api.github.com"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_url: Option<String>,
}

/// `POST /api/v1/network/test` 响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetworkTestResultDto {
    /// 探测目标 URL。
    pub test_url: String,
    /// HTTP 响应状态码。
    pub status: u16,
    /// 往返耗时（毫秒）。
    pub latency_ms: u64,
    /// 生效模式。
    pub mode: String,
    /// 生效代理来源。
    pub source: String,
    /// 脱敏后的生效代理摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_proxy: Option<String>,
}

/// 单个持久化日志文件信息（`GET /api/v1/logs/files`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogFileInfo {
    /// 文件名（仅文件名，不含目录路径）。
    pub name: String,
    /// 文件完整路径。
    pub path: String,
    /// 文件大小（字节）。
    pub size_bytes: u64,
    /// 最近修改时间（Unix 秒）。
    pub modified_at: u64,
}

/// 单个日志文件尾部读取结果（`GET /api/v1/logs/tail`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogTailResponse {
    /// 文件名。
    pub name: String,
    /// 实际返回行数。
    pub lines: usize,
    /// 尾部文本内容。
    pub content: String,
}

/// `GET /api/v1/providers/models` 与 `POST /api/v1/providers/models/refresh` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderModelsResponse {
    /// 自动刷新 Fresh TTL（秒）。
    #[serde(default)]
    pub ttl_secs: u64,
    /// 最近一次成功刷新时间（Unix 秒）。
    #[serde(default)]
    pub updated_at: u64,
    /// 各供应商模型目录条目。
    #[serde(default)]
    pub providers: Vec<ProviderModelsEntry>,
    /// 本次刷新增量写入 `router-core` 的新路由 ID。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes_added: Vec<String>,
}

/// `POST /api/v1/providers/models/refresh` 请求体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshProviderModelsRequest {
    /// 仅刷新指定插件；为空时覆盖全部活跃 `provider` 插件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 仅刷新指定 provider；为空时覆盖匹配插件下的全部已配置 provider。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// 是否将新发现模型仅增量追加到 `router-core` 路由（默认 `true`，绝不改动已有路由）。
    #[serde(default = "default_true")]
    pub sync_routes: bool,
}

impl Default for RefreshProviderModelsRequest {
    fn default() -> Self {
        Self {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
        }
    }
}

/// `GET /api/v1/logs` 的一条已打码日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogEntry {
    /// 记录时间（Unix 秒，11 规范 §3.3 持久日志）。
    #[serde(default)]
    pub ts: u64,
    /// 插件 id。
    pub plugin: String,
    /// 日志级别（`info` / `warn` / `error` / `debug`）。
    pub level: String,
    /// 日志目标模块。
    #[serde(default)]
    pub target: String,
    /// 日志内容（已由宿主做敏感信息打码）。
    pub message: String,
}

/// 管理面事件（`/api/v1/events` SSE 的 `event:` 名与 JSON 载荷）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Event {
    /// 事件名：`config.changed`、`plugin.state_changed`、`plugin.index_refreshed`、`plugin.updates_checked`、
    /// `plugin.updated`、`plugin.rolled_back`、`keypool.changed`。
    pub event: String,
    /// 配置修订号。
    pub revision: u64,
    /// 载荷。
    #[serde(default)]
    pub data: Value,
}

/// 掩码展示一把 Key：保留前 4 后 4。
pub fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

// ------------------------------------------------------------------ 插件自发现与更新契约（05 规范 §6.2）

/// 一个索引订阅源（`GET /api/v1/plugins/sources`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceInfo {
    /// 源 id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 来源仓库地址。
    pub repository: String,
    /// `registry.json` 地址。
    pub index_url: String,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// 订阅源清单响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourcesList {
    /// 格式版本。
    pub schema_version: u32,
    /// 源列表。
    #[serde(default)]
    pub sources: Vec<SourceInfo>,
}

/// 索引条目的槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistrySlot {
    /// 槽位名。
    pub slot: String,
    /// 基数（`exclusive` / `multi`）。
    pub cardinality: String,
}

/// `registry.json` 条目视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RegistryEntryInfo {
    /// 插件 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 简介。
    #[serde(default)]
    pub description: String,
    /// 许可证。
    #[serde(default)]
    pub license: Option<String>,
    /// 仓内路径。
    pub path: String,
    /// 最新稳定版本。
    pub version: String,
    /// Release Tag。
    pub tag: String,
    /// 兼容 ABI 版本。
    pub abi_version: String,
    /// 声明式 UI 版本。
    #[serde(default)]
    pub decl_version: Option<String>,
    /// 最低宿主版本。
    #[serde(default)]
    pub min_host_version: Option<String>,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 目标平台三元组。
    #[serde(default)]
    pub targets: Vec<String>,
    /// 槽位声明。
    #[serde(default)]
    pub slots: Vec<RegistrySlot>,
    /// 下载地址。
    pub download_url: String,
    /// 归档 SHA-256。
    pub sha256: String,
    /// 发布时间。
    #[serde(default)]
    pub published_at: String,
    /// 变更摘要。
    #[serde(default)]
    pub summary: Option<String>,
    /// 变更链接。
    #[serde(default)]
    pub changelog_url: Option<String>,
    /// 弃用标记。
    #[serde(default)]
    pub deprecated: Option<Value>,
}

/// 自发现目录中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoveredPlugin {
    /// 订阅源 id。
    pub source_id: String,
    /// 条目元数据。
    pub entry: RegistryEntryInfo,
    /// 本机是否已安装。
    pub installed: bool,
    /// 是否为本次新发现的未读上架插件（`NewInRegistry`）。
    pub new_in_registry: bool,
    /// 不兼容原因（为空表示兼容）。
    #[serde(default)]
    pub incompatible: Option<String>,
}

/// `POST /api/v1/plugins/discover` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DiscoverResponse {
    /// 发现列表。
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    /// 新上架数量。
    #[serde(default)]
    pub new: usize,
    /// 各订阅源同步摘要。
    #[serde(default)]
    pub sources: Vec<Value>,
}

/// 索引读取/刷新缓存模式（11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CacheMode {
    /// 仅读本地缓存，绝不发外网请求。
    CacheOnly,
    /// Fresh TTL（30 分钟）内零网络；过期走 Single-Flight + ETag 刷新。
    #[default]
    Swr,
    /// 绕过 Fresh TTL，仍走 Single-Flight + ETag 条件刷新。
    ForceRefresh,
}

/// 单个订阅源的同步/缓存状态摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SourceSyncInfo {
    /// 订阅源 id。
    pub source: String,
    /// 来源结果（`cached` / `fetched` / `not_modified` / `offline` / `empty` / `error`）。
    #[serde(default)]
    pub outcome: String,
    /// 上次成功拉取时间（Unix 秒）。
    #[serde(default)]
    pub fetched_at: Option<u64>,
    /// 索引修订号。
    #[serde(default)]
    pub revision: Option<u64>,
    /// 缓存是否已过 Fresh TTL。
    #[serde(default)]
    pub stale: bool,
    /// 限流冷却截止时间（Unix 秒）。
    #[serde(default)]
    pub rate_limit_until: Option<u64>,
    /// 错误信息（有缓存时仍不阻断离线展示）。
    #[serde(default)]
    pub error: Option<String>,
}

/// `GET /api/v1/plugins/catalog` 纯本地只读响应（11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginCatalogResponse {
    /// 发现列表（来自本地共享索引缓存）。
    #[serde(default)]
    pub plugins: Vec<DiscoveredPlugin>,
    /// 未读新上架插件数（基于 `state/discovery-seen.json`）。
    #[serde(default)]
    pub new: usize,
    /// 所有源中最近一次成功同步时间（Unix 秒）。
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    /// 是否至少有一个启用源缺少缓存或已过 Fresh TTL。
    #[serde(default)]
    pub stale: bool,
    /// 各订阅源缓存摘要。
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

/// `POST /api/v1/plugins/sync` 请求载荷（11-persistence-and-caching.md §4.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncRequest {
    /// 指定单个订阅源 id；为空时同步全部启用源。
    #[serde(default)]
    pub source: Option<String>,
    /// 为 `true` 时绕过 Fresh TTL 强制条件刷新（仍走 Single-Flight + ETag）。
    #[serde(default)]
    pub force: bool,
    /// 同步后将目录中插件记为已读。
    #[serde(default)]
    pub mark_seen: bool,
}

/// `POST /api/v1/plugins/sync` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginSyncResponse {
    /// 实际发起网络同步的源数。
    #[serde(default)]
    pub synced: usize,
    /// Fresh TTL 内直接跳过的源数。
    #[serde(default)]
    pub skipped_fresh: usize,
    /// 当前未读新上架数。
    #[serde(default)]
    pub new: usize,
    /// 最近一次同步时间（Unix 秒）。
    #[serde(default)]
    pub last_synced_at: Option<u64>,
    /// 各订阅源同步摘要。
    #[serde(default)]
    pub sources: Vec<SourceSyncInfo>,
}

/// `GET /api/v1/storage` 存储占用统计（11-persistence-and-caching.md §5.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StorageStats {
    /// 实例根目录路径（`~/.zenpie` 或 `ZENPIE_HOME`）。
    #[serde(default)]
    pub home_dir: String,
    /// 用户真源占用字节（`config/` + `data/`）。
    #[serde(default)]
    pub source_bytes: u64,
    /// 可重建缓存占用字节（`cache/`）。
    #[serde(default)]
    pub cache_bytes: u64,
    /// 可轮转日志占用字节（`logs/`）。
    #[serde(default)]
    pub logs_bytes: u64,
    /// 运行态占用字节（`state/`）。
    #[serde(default)]
    pub state_bytes: u64,
}

/// `POST /api/v1/storage/clear-cache` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClearCacheResult {
    /// 释放的缓存字节数。
    #[serde(default)]
    pub freed_bytes: u64,
}

/// 已安装插件的版本更新检查状态（05 规范 §4.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginUpdateStatus {
    /// 已是最新。
    UpToDate {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
    },
    /// 有可用更新。
    UpdateAvailable {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 变更摘要。
        #[serde(default)]
        summary: Option<String>,
        /// 变更链接。
        #[serde(default)]
        changelog_url: Option<String>,
    },
    /// 新版存在但需升级宿主。
    UpdateIncompatible {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 不兼容原因。
        reason: String,
    },
    /// 已锁定版本。
    Pinned {
        /// 插件 id。
        id: String,
        /// 当前版本。
        installed: String,
    },
    /// 本地安装或开发目录。
    LocalOnly {
        /// 插件 id。
        id: String,
    },
    /// 来源不可用。
    SourceUnavailable {
        /// 插件 id。
        id: String,
        /// 原因。
        reason: String,
    },
    /// 槽位变化被拒绝。
    Rejected {
        /// 插件 id。
        id: String,
        /// 原因。
        reason: String,
    },
}

impl PluginUpdateStatus {
    /// 插件 id。
    pub fn id(&self) -> &str {
        match self {
            Self::UpToDate { id, .. }
            | Self::UpdateAvailable { id, .. }
            | Self::UpdateIncompatible { id, .. }
            | Self::Pinned { id, .. }
            | Self::LocalOnly { id }
            | Self::SourceUnavailable { id, .. }
            | Self::Rejected { id, .. } => id,
        }
    }
}

/// 权限增量（05 规范 §5.1）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDiff {
    /// 新增允许访问的 HTTP(S) 域名；普通插件仅 HTTPS，provider 可访问 HTTP。
    #[serde(default)]
    pub http_allow_hosts: Vec<String>,
    /// 新允许 provider 访问 RFC1918 私网与 IPv6 ULA（含 DNS 解析结果）。
    #[serde(default)]
    pub allow_private_network: bool,
    /// 新增总线调用槽位。
    #[serde(default)]
    pub use_slots: Vec<String>,
    /// 新开启持久化存储。
    #[serde(default)]
    pub storage: bool,
    /// 新增本地只读探测路径。
    #[serde(default)]
    pub agent_paths: Vec<String>,
    /// 新增本地探测二进制名。
    #[serde(default)]
    pub probe_binaries: Vec<String>,
}

impl CapabilityDiff {
    /// 是否没有任何新增权限。
    pub fn is_empty(&self) -> bool {
        self.http_allow_hosts.is_empty()
            && !self.allow_private_network
            && self.use_slots.is_empty()
            && !self.storage
            && self.agent_paths.is_empty()
            && self.probe_binaries.is_empty()
    }
}

/// Stage 0 版本与权限 Diff（原生更新确认对话框真源，05 规范 §5.1 / §6.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUpdateDiff {
    /// 插件 id。
    pub id: String,
    /// 来源仓库。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    #[serde(default)]
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧联合摘要。
    #[serde(default)]
    pub old_combined_sha256: Option<String>,
    /// 新联合摘要（确认时必须回传）。
    pub new_combined_sha256: String,
    /// 归档包摘要。
    pub package_sha256: String,
    /// 新增权限。
    #[serde(default)]
    pub added: CapabilityDiff,
    /// 新版完整权限声明。
    #[serde(default)]
    pub capabilities: Value,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 是否升格为 `rust-dylib`。
    #[serde(default)]
    pub kind_escalated: bool,
    /// 是否必须逐个独立确认（禁止纳入一键批量更新）。
    #[serde(default)]
    pub requires_individual_confirmation: bool,
}

/// 应用暂存更新的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApplyUpdateResult {
    /// 是否成功落盘激活（失败自动回滚时为 `false`）。
    pub applied: bool,
    /// 插件 id。
    #[serde(default)]
    pub id: Option<String>,
    /// 新版本号。
    #[serde(default)]
    pub version: Option<String>,
    /// 自动回滚到的旧版本。
    #[serde(default)]
    pub rolled_back: Option<String>,
    /// 失败并自动回滚的原因。
    #[serde(default)]
    pub reason: Option<String>,
}

/// 回滚结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RollbackResult {
    /// 已还原到的旧版本号。
    pub version: String,
}

// ------------------------------------------------------------------ 多实例对等联邦契约（08 规范 §8）

/// 对等节点可达性健康态（08 规范 §4.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PeerHealth {
    /// 探活与业务调用正常。
    Online,
    /// 间歇超时或上游 5xx / 429。
    Degraded,
    /// 不可达 / 离线（例如移动办公切换网络），触发 0 ms 快速失败。
    #[default]
    Unreachable,
}

/// 联邦自有模型条目（`GET /v1/federation/catalog`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationModel {
    /// 模型 ID（本节点自有，不带节点前缀）。
    pub id: String,
    /// 支持协议（`openai` / `anthropic` / `gemini`）。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 健康状态（`healthy` / `degraded` / `unavailable`）。
    #[serde(default)]
    pub health: String,
    /// 上游摘要（已脱敏，如 `provider-std · 3/4 Key 正常`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_summary: Option<String>,
}

/// 联邦自有 MCP 工具条目（`GET /v1/federation/catalog`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationMcpTool {
    /// 工具 ID。
    pub id: String,
    /// 暴露工具名。
    pub name: String,
    /// 说明。
    #[serde(default)]
    pub description: String,
    /// 建议加载模式（`static` / `dynamic`）。
    #[serde(default)]
    pub suggested_load_mode: LoadMode,
    /// 输入 JSON Schema（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

/// `GET /v1/federation/catalog`：只导出本节点**自有能力**（`origin = local`），绝不转售其他 Peer。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationCatalog {
    /// 联邦协议版本。
    pub protocol_version: u32,
    /// 不可变节点身份。
    pub instance_id: String,
    /// 节点名称。
    pub name: String,
    /// 安全域。
    pub zone: NetworkZone,
    /// 可选环境标签（如 `公司`、`家里`、`远端云`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 配置修订号。
    pub revision: u64,
    /// 能力列表（如 `["inference", "mcp", "catalog"]`）。
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// 本节点自有模型列表。
    #[serde(default)]
    pub models: Vec<FederationModel>,
    /// 本节点自有 MCP 工具列表（含反射的 `web_search` / `fetch`）。
    #[serde(default)]
    pub mcp_tools: Vec<FederationMcpTool>,
}

/// `GET /api/v1/peers` 的一项对等节点视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PeerInfo {
    /// 本地别名 ID（用于 `<id>/<model>` 坐标）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 握手确认的对端不可变 `instance_id`（尚未握手时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// 安全域。
    pub zone: NetworkZone,
    /// 可选环境标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 推理面 URL。
    pub inference_url: String,
    /// 可选管理面 URL 提示（仅作桌面端经用户确认直连用；网关不持有对端 Admin Key）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 是否启用。
    pub enabled: bool,
    /// 实时健康态。
    pub health: PeerHealth,
    /// 最近探测延迟（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// 最近错误说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// 已镜像对方自有模型数。
    #[serde(default)]
    pub model_count: usize,
    /// 已镜像对方自有 MCP 工具数。
    #[serde(default)]
    pub mcp_tool_count: usize,
    /// 对端最近目录修订号。
    #[serde(default)]
    pub revision: u64,
    /// 独立代理设置（`None` 跟随全局 / `"direct"` 直连 / 代理 URL）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 是否显式允许内网明文 HTTP。
    #[serde(default)]
    pub allow_insecure_http: bool,
}

/// `POST /api/v1/peers` 注册对等节点请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddPeerRequest {
    /// 本地别名 ID（仅限小写字母、数字与 `-` / `_`）。
    pub id: String,
    /// 展示名（缺省同 `id`）。
    #[serde(default)]
    pub name: String,
    /// 安全域（缺省按 `inference_url` 自动推断）。
    #[serde(default)]
    pub zone: Option<NetworkZone>,
    /// 可选环境标签（如 `公司`、`家里`、`远端云`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 对端推理面基础地址（如 `https://zp.example.com`）。
    pub inference_url: String,
    /// 可选管理面地址提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 对端推理 API Key 明文（服务端立即以 `enc:v1:` 加密落盘，绝不回传）。
    pub api_key: String,
    /// 独立代理（`None` 继承全局 / `"direct"` 强制直连 / 显式代理 URL）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 额外企业 CA 根证书路径。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<String>,
    /// 允许内网明文 HTTP（仅 `intranet` 或回环有效，`external` 强制拒绝）。
    #[serde(default)]
    pub allow_insecure_http: bool,
    /// 是否立即启用（默认 true）。
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// `PUT /api/v1/peers/{id}` 更新对等节点请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdatePeerRequest {
    /// 展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 安全域。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<NetworkZone>,
    /// 环境标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// 推理面地址。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_url: Option<String>,
    /// 管理面地址提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    /// 更换推理 API Key 明文（为空时保持不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// 代理设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// 是否启用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// 允许内网明文 HTTP。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_insecure_http: Option<bool>,
}

// ------------------------------------------------------------------ 中间件与观察者管线契约（12 规范 §5）

/// 默认观察者订阅的标准事件集合（12 规范 §4.3）。
pub const DEFAULT_OBSERVER_EVENTS: &[&str] = &[
    "request.started",
    "request.completed",
    "request.failed",
    "keypool.outcome",
    "mcp.tool_called",
    "plugin.lifecycle",
];

/// 中间件出错时的故障策略（12 规范 §3.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MiddlewareErrorPolicy {
    /// 放行降级：记录错误并跳过当前中间件，继续执行后续管线（默认）。
    #[default]
    FailOpen,
    /// 阻断终止：立即中止请求，向调用方返回 `503 Service Unavailable`（`middleware_failed`）。
    FailClosed,
}

impl MiddlewareErrorPolicy {
    /// 线上传输名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FailOpen => "fail_open",
            Self::FailClosed => "fail_closed",
        }
    }
}

/// 中间件订阅的入口面（12 规范 §2.1 / §5.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PipelineSurface {
    /// 推理面（`/v1/chat/completions`、`/v1/messages`）。
    #[default]
    Inference,
    /// MCP 总控面（`/mcp`）。
    Mcp,
}

impl PipelineSurface {
    /// 线上传输名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Mcp => "mcp",
        }
    }
}

fn default_surfaces() -> Vec<PipelineSurface> {
    vec![PipelineSurface::Inference, PipelineSurface::Mcp]
}

fn default_middleware_timeout_ms() -> u64 {
    2000
}

fn default_observer_events() -> Vec<String> {
    DEFAULT_OBSERVER_EVENTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_observer_queue_capacity() -> usize {
    1024
}

fn default_observer_flush_interval_secs() -> u64 {
    30
}

fn default_observer_timeout_ms() -> u64 {
    3000
}

/// 单个中间件的编排绑定（`PUT /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareBinding {
    /// 中间件插件 id。
    pub plugin_id: String,
    /// 是否参与执行。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅入口面（默认同时覆盖 `inference` 与 `mcp`）。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    /// 出错时的故障隔离策略（默认 `fail_open`）。
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    /// 单次回调超时预算（毫秒，默认 `2000`）。
    #[serde(default = "default_middleware_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for MiddlewareBinding {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            enabled: true,
            surfaces: default_surfaces(),
            on_error: MiddlewareErrorPolicy::FailOpen,
            timeout_ms: default_middleware_timeout_ms(),
        }
    }
}

/// 单个观察者的编排绑定（`PUT /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverBinding {
    /// 观察者插件 id。
    pub plugin_id: String,
    /// 是否接收事件。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的事件类型白名单（空集合表示不接收任何事件；默认全部 6 类标准事件）。
    #[serde(default = "default_observer_events")]
    pub events: Vec<String>,
    /// 独立有界队列容量（默认 `1024`，硬上限 `8192`）。
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时 `flush()` 周期（秒，默认 `30`）。
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    /// 单次 `on-event` / `flush` 超时预算（毫秒，默认 `3000`）。
    #[serde(default = "default_observer_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for ObserverBinding {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            enabled: true,
            events: default_observer_events(),
            queue_capacity: default_observer_queue_capacity(),
            flush_interval_secs: default_observer_flush_interval_secs(),
            timeout_ms: default_observer_timeout_ms(),
        }
    }
}

/// `PUT /api/v1/pipeline` 请求载荷（列表顺序即为中间件洋葱执行顺序）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfig {
    /// 有序中间件编排列表（外层在前，内层在后）。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareBinding>,
    /// 观察者订阅配置列表。
    #[serde(default)]
    pub observers: Vec<ObserverBinding>,
}

/// 单个中间件的配置与实时运行状态（`GET /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MiddlewareRuntimeStatus {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件当前是否处于已激活状态。
    #[serde(default)]
    pub active: bool,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅入口面。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    /// 故障策略。
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    /// 超时预算（毫秒）。
    #[serde(default = "default_middleware_timeout_ms")]
    pub timeout_ms: u64,
    /// 累计处理请求数。
    #[serde(default)]
    pub requests_processed: u64,
    /// 累计短路次数。
    #[serde(default)]
    pub short_circuited: u64,
    /// 累计失败/超时/Trap 次数。
    #[serde(default)]
    pub error_count: u64,
    /// 最近一次错误说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// 观察者熔断器状态（12 规范 §4.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ObserverCircuitState {
    /// 正常闭合。
    #[default]
    Closed,
    /// 连续失败达阈值已熔断，丢弃新事件直至冷却结束。
    Open,
    /// 冷却结束后允许单条探测事件试探恢复。
    HalfOpen,
}

/// 单个观察者的配置与实时健康度（`GET /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverRuntimeStatus {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件当前是否处于已激活状态。
    #[serde(default)]
    pub active: bool,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的事件类型列表。
    #[serde(default)]
    pub events: Vec<String>,
    /// 独立有界队列容量。
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时刷盘周期（秒）。
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_observer_timeout_ms")]
    pub timeout_ms: u64,
    /// 当前队列积压条数。
    #[serde(default)]
    pub queued: usize,
    /// 累计成功送达事件数。
    #[serde(default)]
    pub delivered_events: u64,
    /// 累计队列满丢弃事件数（`drop_newest`）。
    #[serde(default)]
    pub dropped_events: u64,
    /// 累计投递或刷盘错误数。
    #[serde(default)]
    pub error_count: u64,
    /// 熔断器状态。
    #[serde(default)]
    pub circuit_state: ObserverCircuitState,
    /// 熔断期间丢弃的事件数。
    #[serde(default)]
    pub circuit_open_drops: u64,
    /// 最近一次错误说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// 最近一次成功 `flush()` 的 Unix 毫秒时间戳。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_flushed_ms: Option<u64>,
}

/// `GET /api/v1/pipeline` 响应：返回当前有序中间件链与观察者健康度。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineStatus {
    /// 有序中间件状态列表。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareRuntimeStatus>,
    /// 观察者状态列表。
    #[serde(default)]
    pub observers: Vec<ObserverRuntimeStatus>,
    /// 网关当前尚未回收的活跃 `BodyHandle` 数量（流结束后应归零，用于诊断泄漏）。
    #[serde(default)]
    pub live_body_handles: usize,
}

/// `POST /api/v1/observers/{id}/flush` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverFlushResult {
    /// 观察者插件 id。
    pub plugin_id: String,
    /// 本次刷盘是否成功。
    #[serde(default)]
    pub flushed: bool,
    /// 截至刷盘完成的累计送达事件数。
    #[serde(default)]
    pub delivered_events: u64,
    /// 截至刷盘完成的累计丢弃事件数。
    #[serde(default)]
    pub dropped_events: u64,
    /// 失败原因（成功时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

// ------------------------------------------------------------------ 协议转换契约（14 规范 §7.2）

/// 协议转换诊断响应头常量。
pub mod protocol_headers {
    /// `best_effort` 模式下向客户端暴露的有损降级警告摘要头（逗号分隔短码，上限 1 KiB）。
    pub const TRANSLATION_WARNINGS: &str = "x-zenpie-translation-warnings";
}

/// 跨协议不对称特性的降级模式（14 规范 §6.2 / D4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolLossyMode {
    /// 尽力映射核心语义，无法表达的高级字段安全丢弃并记录警告（默认）。
    #[default]
    BestEffort,
    /// 遇到不可无损表达的关键特性时返回 `400 (unsupported_feature)` 明确拒绝。
    Strict,
}

impl ProtocolLossyMode {
    /// 规范字符串标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BestEffort => "best_effort",
            Self::Strict => "strict",
        }
    }

    /// 解析字符串（大小写不敏感）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "best_effort" => Some(Self::BestEffort),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

fn default_protocol_max_instances() -> usize {
    32
}

/// 协议转换配置（`PUT /api/v1/protocol`，对应 `gateway.json` `protocol` 段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfig {
    /// 不对称特性的降级策略（默认 `best_effort`）。
    #[serde(default)]
    pub lossy_mode: ProtocolLossyMode,
    /// 是否在 `best_effort` 产生告警时附加 `X-Zenpie-Translation-Warnings` 响应头（默认 `true`）。
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    /// `protocol` 槽位并发实例池上限（默认 32，范围 1..=128）。
    #[serde(default = "default_protocol_max_instances")]
    pub max_instances: usize,
}

impl Default for ProtocolConfig {
    fn default() -> Self {
        Self {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: true,
            max_instances: default_protocol_max_instances(),
        }
    }
}

/// 一条有向协议转换能力声明。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolPair {
    /// 入站源协议（如 `openai_chat`）。
    pub from: String,
    /// 出站目标协议（如 `anthropic`）。
    pub to: String,
    /// 是否支持流式 SSE 增量转换。
    #[serde(default)]
    pub streaming: bool,
}

/// 独占 `protocol` 插件通过 `capabilities()` 声明的转换矩阵。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolCapabilities {
    /// 能力载荷 schema 版本（当前为 1）。
    #[serde(default)]
    pub schema_version: u32,
    /// 支持的协议列表。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 支持的有向转换对。
    #[serde(default)]
    pub pairs: Vec<ProtocolPair>,
    /// 是否支持 `strict` 降级模式。
    #[serde(default)]
    pub supports_strict: bool,
}

/// `GET /api/v1/protocol` 响应：返回当前激活的独占协议转换插件、能力矩阵、配置与实时运行指标。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolStatus {
    /// 当前激活的独占 `protocol` 插件 id（未装或未激活时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_plugin: Option<String>,
    /// 当前激活代版本号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// 已缓存的插件转换能力矩阵。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ProtocolCapabilities>,
    /// 当前生效的网关协议转换配置。
    #[serde(default)]
    pub config: ProtocolConfig,
    /// 当前在途的跨协议转换并发调用数。
    #[serde(default)]
    pub active_streams: usize,
    /// 生效的实例池并发上限。
    #[serde(default)]
    pub max_instances: usize,
    /// 累计成功转换次数。
    #[serde(default)]
    pub translations_ok: u64,
    /// 累计转换失败次数。
    #[serde(default)]
    pub translations_failed: u64,
}

// ------------------------------------------------------------------ 跨设备配置同步契约（13 规范 §8.2）

fn default_sync_branch() -> String {
    "main".into()
}

fn default_sync_auto_fetch() -> u32 {
    15
}

fn default_sync_proxy() -> String {
    "inherit".into()
}

/// 跨设备同步配置（`PUT /api/v1/sync/config`，对应 `config/sync.toml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfigDto {
    /// 是否启用同步（默认 `false`）。
    #[serde(default)]
    pub enabled: bool,
    /// 用户自有私有 Git 仓库 URL（SSH 或 HTTPS，严禁内联明文凭据）。
    #[serde(default)]
    pub remote_url: String,
    /// 同步分支（默认 `main`）。
    #[serde(default = "default_sync_branch")]
    pub branch: String,
    /// 本机可读设备名。
    #[serde(default)]
    pub device_name: String,
    /// 是否开启可选 E2EE 凭据同步（默认 `false`）。
    #[serde(default)]
    pub sync_secrets: bool,
    /// 是否同步对等节点非敏感模板（默认 `false`）。
    #[serde(default)]
    pub sync_peers_template: bool,
    /// 是否同步跨设备桌面偏好（默认 `true`，不含窗口坐标）。
    #[serde(default = "default_true")]
    pub sync_desktop_prefs: bool,
    /// 是否同步受管 `AGENTS.md` 全局与模板指令规则（默认 `true`；不直接改写原生 Agent 文件）。
    #[serde(default = "default_true")]
    pub sync_agents_md: bool,
    /// 后台定时只读 fetch 周期（分钟，默认 15；0 为关闭）。
    #[serde(default = "default_sync_auto_fetch")]
    pub auto_fetch_interval_mins: u32,
    /// 代理策略：`inherit` / `direct` / 显式代理 URL。
    #[serde(default = "default_sync_proxy")]
    pub proxy: String,
    /// 仅写入时可选传入：用户录入的 `SyncKey` 恢复口令（`zp-sync-v1-...`），服务端绝不回传。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_phrase: Option<String>,
    /// 仅写入时可选：请求服务端生成全新 256 位 `SyncKey`（明文恢复口令仅在本次响应返回一次）。
    #[serde(default)]
    pub generate_sync_key: bool,
    /// 只读展示：本机是否已配置 `SyncKey`。
    #[serde(default)]
    pub has_sync_key: bool,
    /// 只读展示：当前 `SyncKey` 的不可逆 16 位指纹。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_fingerprint: Option<String>,
}

impl Default for SyncConfigDto {
    fn default() -> Self {
        Self {
            enabled: false,
            remote_url: String::new(),
            branch: default_sync_branch(),
            device_name: String::new(),
            sync_secrets: false,
            sync_peers_template: false,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: default_sync_auto_fetch(),
            proxy: default_sync_proxy(),
            sync_key_phrase: None,
            generate_sync_key: false,
            has_sync_key: false,
            sync_key_fingerprint: None,
        }
    }
}

/// `PUT /api/v1/sync/config` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncConfigUpdateResponse {
    /// 生效后的脱敏配置。
    pub config: SyncConfigDto,
    /// 若本次请求了 `generate_sync_key = true`，仅在此处返回一次恢复口令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_sync_key: Option<String>,
}

/// 三方并发冲突条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncConflictItem {
    /// 受管相对路径（如 `gateway/router.json`）。
    pub path: String,
    /// 上次同步基线 SHA-256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    /// 当前本机 SHA-256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_hash: Option<String>,
    /// 当前远端 SHA-256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    /// 本机内容摘要预览（已脱敏）。
    #[serde(default)]
    pub local_preview: String,
    /// 远端内容摘要预览（已脱敏）。
    #[serde(default)]
    pub remote_preview: String,
}

/// 冲突逐项裁决动作（严禁“一键盲目全部覆盖”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncResolutionChoice {
    /// 保留本机版本。
    #[default]
    KeepLocal,
    /// 采纳远端版本。
    AcceptRemote,
}

/// `GET /api/v1/sync/status` 与 `POST /api/v1/sync/fetch` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncStatus {
    /// 是否已启用同步。
    #[serde(default)]
    pub enabled: bool,
    /// 宿主机系统 `git` 是否可用。
    #[serde(default)]
    pub git_available: bool,
    /// 系统 `git --version` 输出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_version: Option<String>,
    /// 当前生效配置快照。
    #[serde(default)]
    pub config: SyncConfigDto,
    /// 最近成功同步的 commit hash。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_commit: Option<String>,
    /// 最近成功同步时间（Unix 秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    /// 最近一次 fetch 观察到的远端 commit hash。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_remote_commit: Option<String>,
    /// 仅本机领先待推送的相对路径列表。
    #[serde(default)]
    pub local_ahead: Vec<String>,
    /// 仅远端领先待拉取的相对路径列表。
    #[serde(default)]
    pub remote_ahead: Vec<String>,
    /// 两端改成了相同内容、可直接收敛的路径列表。
    #[serde(default)]
    pub converged: Vec<String>,
    /// 尚待逐项人工裁决的三方冲突。
    #[serde(default)]
    pub conflicts: Vec<SyncConflictItem>,
    /// 同步导入后待走 Stage 2 确认的新插件 id 列表。
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    /// 同步导入后待走 `SyncPlan` Diff 确认的本机 Agent id 列表。
    #[serde(default)]
    pub pending_sync_agents: Vec<String>,
}

/// 网关规范快照（`GET /api/v1/sync/export` 与 `POST /api/v1/sync/import`，严守单写者边界）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncGatewaySnapshot {
    /// 规范序列化后的 `gateway/*` 文件内容（UTF-8，键为相对路径如 `gateway/router.json`）。
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// 可选凭据明文映射（仅在开启 `sync_secrets` 且经本机管理面认证的内存交换通道内传递，不落临时文件）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, String>,
}

/// `POST /api/v1/sync/import` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncImportResult {
    /// 已导入生效的文件列表。
    #[serde(default)]
    pub applied_files: Vec<String>,
    /// 远端期望但本机尚未安装/确认的插件（需用户走 Stage 2 确认）。
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    /// 导入并以本机 `MasterKey` 重新封装的凭据条目数。
    #[serde(default)]
    pub imported_secrets: usize,
}

/// `POST /api/v1/sync/pull` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncPullRequest {
    /// `false` 仅预览差异，`true` 应用无冲突的远端变更。
    #[serde(default)]
    pub apply: bool,
}

/// `POST /api/v1/sync/pull` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncPullResult {
    /// 是否实际应用了远端变更。
    #[serde(default)]
    pub applied: bool,
    /// 对应远端 commit hash。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// 本次应用或预览的远端领先文件。
    #[serde(default)]
    pub applied_files: Vec<String>,
    /// 预览时展示的远端领先清单。
    #[serde(default)]
    pub remote_ahead: Vec<String>,
    /// 若存在冲突，拒绝盲目覆盖并列出冲突项。
    #[serde(default)]
    pub conflicts: Vec<SyncConflictItem>,
    /// 需走 Stage 2 确认的新插件清单。
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    /// 需走 `SyncPlan` 确认的受影响 Agent 列表。
    #[serde(default)]
    pub pending_sync_agents: Vec<String>,
}

/// `POST /api/v1/sync/push` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncPushRequest {
    /// 可选自定义 Git 提交说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `POST /api/v1/sync/push` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncPushResult {
    /// 是否完成提交并推送。
    #[serde(default)]
    pub pushed: bool,
    /// 新提交的 commit hash。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// 本次推送的本机变更文件清单。
    #[serde(default)]
    pub pushed_files: Vec<String>,
    /// 遇到远端并发修改不同文件时自动无冲突合并导入的远端文件。
    #[serde(default)]
    pub auto_merged_remote_files: Vec<String>,
    /// 若命中同文件并发冲突，暂停推送并返回冲突项。
    #[serde(default)]
    pub conflicts: Vec<SyncConflictItem>,
}

/// `POST /api/v1/sync/resolve` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncResolveRequest {
    /// 待裁决的冲突文件相对路径。
    pub path: String,
    /// 用户对该文件的显式选择（`keep_local` / `accept_remote`）。
    pub choice: SyncResolutionChoice,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_state_wire_shape() {
        let info = PluginInfo {
            id: "mcp-hub".into(),
            name: "MCP Hub".into(),
            description: "MCP 工具与检索中枢".into(),
            version: "0.1.0".into(),
            kind: "wasm".into(),
            slots: vec![SlotInfo {
                slot: "mcp".into(),
                cardinality: "exclusive".into(),
            }],
            sha256: None,
            source: "x".into(),
            enabled: true,
            state: PluginState::Active {
                instantiated: false,
            },
            ui: None,
            capabilities: Value::Null,
        };
        let v = serde_json::to_value(&info).expect("ser");
        assert_eq!(v["state"], "active");
        assert_eq!(v["instantiated"], false);
        assert_eq!(v["description"], "MCP 工具与检索中枢");
        let back: PluginInfo = serde_json::from_value(v.clone()).expect("de");
        assert_eq!(back, info);

        let mut legacy = v;
        legacy.as_object_mut().expect("obj").remove("description");
        let legacy_back: PluginInfo = serde_json::from_value(legacy).expect("legacy de");
        assert_eq!(legacy_back.description, "");
    }

    #[test]
    fn masking() {
        assert_eq!(mask_secret("tvly-abcdef9f2a"), "tvly••••9f2a");
        assert_eq!(mask_secret("short"), "••••");
        assert_eq!(
            paths::plugin("mcp-hub", "confirm"),
            "/api/v1/plugins/mcp-hub/confirm"
        );
    }

    #[test]
    fn network_zone_inference_matches_spec() {
        assert_eq!(
            NetworkZone::infer_from_url("http://127.0.0.1:3625"),
            NetworkZone::Local
        );
        assert_eq!(
            NetworkZone::infer_from_url("http://localhost:3625"),
            NetworkZone::Local
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://[::1]:3625"),
            NetworkZone::Local
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://192.168.1.50:3625"),
            NetworkZone::Intranet
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://10.0.5.12:3625"),
            NetworkZone::Intranet
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://100.88.1.2:3625"),
            NetworkZone::Intranet
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://gpu.corp.internal:3625"),
            NetworkZone::Intranet
        );
        assert_eq!(
            NetworkZone::infer_from_url("https://zp.example.com"),
            NetworkZone::External
        );
    }

    #[test]
    fn pipeline_contract_defaults_and_roundtrip() {
        let cfg = PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "middleware-redact".into(),
                ..MiddlewareBinding::default()
            }],
            observers: vec![ObserverBinding {
                plugin_id: "observer-ledger".into(),
                ..ObserverBinding::default()
            }],
        };
        let raw = serde_json::to_string(&cfg).expect("ser");
        let back: PipelineConfig = serde_json::from_str(&raw).expect("de");
        assert_eq!(back, cfg);
        assert_eq!(
            back.middlewares[0].on_error,
            MiddlewareErrorPolicy::FailOpen
        );
        assert_eq!(back.middlewares[0].timeout_ms, 2000);
        assert_eq!(
            back.middlewares[0].surfaces,
            vec![PipelineSurface::Inference, PipelineSurface::Mcp]
        );
        assert_eq!(back.observers[0].queue_capacity, 1024);
        assert_eq!(back.observers[0].flush_interval_secs, 30);
        assert_eq!(back.observers[0].timeout_ms, 3000);
        assert_eq!(
            back.observers[0].events.len(),
            DEFAULT_OBSERVER_EVENTS.len()
        );
        assert_eq!(
            paths::observer_flush("observer-ledger"),
            "/api/v1/observers/observer-ledger/flush"
        );
    }

    #[test]
    fn provider_quota_contract_deserializes_zenmux_and_generic_payloads() {
        assert_eq!(paths::PROVIDERS_QUOTA, "/api/v1/providers/quota");
        // ZenMux Builder 订阅窗口（含 warning、remaining_resets、仅上限的月度窗口与额外字段）
        let builder_raw = serde_json::json!({
            "plan": "zenmux-builder",
            "label": "ZenMux Builder Plan",
            "tier": "pro",
            "account_status": "suspended",
            "healthy": false,
            "warning": "账户状态异常",
            "expires_at": "2027-01-01T00:00:00Z",
            "effective_usd_per_flow": 0.01,
            "unit": "Flows",
            "windows": [
                {"name": "5 小时", "used": 12.0, "limit": 100.0, "usage_percent": 12.0, "resets_at": "2026-12-09T12:00:00Z", "remaining_resets": 2},
                {"name": "本月", "used": null, "limit": 500.0, "resets_at": null}
            ]
        });
        let builder: ProviderQuotaSnapshot =
            serde_json::from_value(builder_raw).expect("zenmux builder");
        assert_eq!(builder.plan.as_deref(), Some("zenmux-builder"));
        assert_eq!(builder.tier.as_deref(), Some("pro"));
        assert_eq!(builder.healthy, Some(false));
        assert_eq!(builder.windows.len(), 2);
        assert_eq!(builder.windows[0].remaining_resets, Some(2));
        assert_eq!(builder.windows[1].used, None);
        assert_eq!(builder.windows[1].limit, Some(500.0));

        // PAYG 负余额透支 + provider_id 别名兼容
        let payg_raw = serde_json::json!({
            "provider_id": "zenmux-payg",
            "label": "ZenMux Pay As You Go",
            "currency": "usd",
            "balance": -1.25,
            "display": "-$1.2500",
            "top_up": 0.0,
            "bonus": 0.0,
            "windows": []
        });
        let payg: ProviderQuotaSnapshot = serde_json::from_value(payg_raw).expect("payg");
        assert_eq!(payg.plan.as_deref(), Some("zenmux-payg"));
        assert_eq!(payg.balance, Some(-1.25));
        assert_eq!(payg.display.as_deref(), Some("-$1.2500"));

        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-builder".into(),
                    label: "ZenMux Builder Plan".into(),
                    quota_pool: Some("zenmux-management".into()),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(builder),
                    ..ProviderQuotaEntry::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "openai".into(),
                    label: "openai".into(),
                    status: ProviderQuotaStatus::Unsupported,
                    ..ProviderQuotaEntry::default()
                },
            ],
        };
        let wire = serde_json::to_string(&resp).expect("ser");
        let back: ProviderQuotaResponse = serde_json::from_str(&wire).expect("de");
        assert_eq!(back, resp);
    }

    #[test]
    fn provider_and_mcp_server_dtos_roundtrip() {
        assert_eq!(paths::PROVIDERS, "/api/v1/providers");
        assert_eq!(paths::PROVIDERS_MODELS, "/api/v1/providers/models");
        assert_eq!(
            paths::PROVIDERS_MODELS_REFRESH,
            "/api/v1/providers/models/refresh"
        );
        let refresh_req: RefreshProviderModelsRequest =
            serde_json::from_str("{}").expect("default refresh req");
        assert!(refresh_req.sync_routes);
        let models_resp = ProviderModelsResponse {
            ttl_secs: 1800,
            updated_at: 1_700_000_000,
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax CN".into(),
                pool: "minimax-cn".into(),
                protocols: vec!["openai".into(), "anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "MiniMax-M5".into(),
                    name: "MiniMax M5".into(),
                    protocols: vec!["openai".into(), "anthropic".into()],
                    ..ProviderModelItem::default()
                }],
                fetched_at: 1_700_000_000,
                added: vec!["MiniMax-M5".into()],
                ..ProviderModelsEntry::default()
            }],
            routes_added: vec!["MiniMax-M5".into()],
        };
        let models_wire = serde_json::to_string(&models_resp).expect("ser models");
        let models_back: ProviderModelsResponse =
            serde_json::from_str(&models_wire).expect("de models");
        assert_eq!(models_back, models_resp);
        assert_eq!(paths::MCP_SERVERS, "/api/v1/mcp/servers");
        assert_eq!(
            paths::mcp_server("context7"),
            "/api/v1/mcp/servers/context7"
        );
        assert_eq!(
            paths::mcp_server_test("context7"),
            "/api/v1/mcp/servers/context7/test"
        );
        assert_eq!(
            paths::provider_authorize("provider-copilot", "copilot"),
            "/api/v1/providers/provider-copilot/copilot/authorize"
        );
        assert_eq!(
            paths::provider_finish("provider-copilot", "copilot"),
            "/api/v1/providers/provider-copilot/copilot/finish"
        );

        let update = UpdatePoolKeyRequest {
            label: Some("cn-main".into()),
            secret: Some("sk-rotated".into()),
            weight: Some(2),
            priority: Some(0),
        };
        assert_eq!(
            serde_json::from_str::<UpdatePoolKeyRequest>(
                &serde_json::to_string(&update).expect("ser update")
            )
            .expect("de update"),
            update
        );

        let prov = ProviderDescriptorInfo {
            plugin_id: "provider-copilot".into(),
            plugin_name: "GitHub Copilot".into(),
            provider_id: "copilot".into(),
            name: "GitHub Copilot".into(),
            auth: vec!["device_code".into()],
            quota_supported: Some(true),
            quota_pool: None,
        };
        assert_eq!(
            serde_json::from_str::<ProviderDescriptorInfo>(
                &serde_json::to_string(&prov).expect("ser prov")
            )
            .expect("de prov"),
            prov
        );

        let server = McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            auth_pool: Some("context7".into()),
            auth_headers: vec![McpServerAuthHeaderInfo {
                name: "authorization".into(),
                pool: "context7".into(),
                bearer: true,
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "main".into(),
                    masked: "ctx7••••1234".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            }],
            source: None,
        };
        assert_eq!(
            serde_json::from_str::<McpServerInfo>(
                &serde_json::to_string(&server).expect("ser server")
            )
            .expect("de server"),
            server
        );
    }

    #[test]
    fn request_trace_telemetry_fields_default_and_roundtrip() {
        // 旧版 1.0 载荷不含 ttft/tokens/cache 字段，应向后兼容反序列化为 None
        let legacy = serde_json::json!({
            "request_id": "req_legacy",
            "instance_id": "inst_a",
            "started_at_ms": 1_700_000_000_000u64,
            "kind": "inference",
            "status": 200,
            "total_ms": 120
        });
        let parsed: RequestTrace = serde_json::from_value(legacy).expect("de legacy trace");
        assert_eq!(parsed.ttft_ms, None);
        assert_eq!(parsed.input_tokens, None);
        assert_eq!(parsed.output_tokens, None);
        assert_eq!(parsed.cache_read_tokens, None);
        assert_eq!(parsed.cache_write_tokens, None);

        let full = RequestTrace {
            request_id: "req_tel".into(),
            instance_id: "inst_a".into(),
            started_at_ms: 1_700_000_000_000,
            kind: "inference".into(),
            model: Some("claude-sonnet-4".into()),
            protocol: Some("anthropic".into()),
            status: 200,
            total_ms: 1_800,
            ttft_ms: Some(320),
            input_tokens: Some(1_000),
            output_tokens: Some(250),
            cache_read_tokens: Some(750),
            cache_write_tokens: Some(100),
            ..Default::default()
        };
        let wire = serde_json::to_string(&full).expect("ser trace");
        let back: RequestTrace = serde_json::from_str(&wire).expect("de trace");
        assert_eq!(back, full);
    }

    #[test]
    #[allow(deprecated)]
    fn route_b_hub_and_provider_capability_dtos_roundtrip() {
        assert_eq!(paths::ROUTER, "/api/v1/router");
        assert_eq!(paths::MCP_CONFIG, "/api/v1/mcp/config");
        assert_eq!(paths::MCP_SEARCH, "/api/v1/mcp/search");
        assert_eq!(paths::SKILLS_CONFIG, "/api/v1/skills/config");
        assert_eq!(paths::PROTOCOL, "/api/v1/protocol");
        assert_eq!(
            paths::plugin_ui("provider-std", "describe"),
            "/api/v1/plugins/provider-std/ui/describe"
        );

        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(false),
            quota_pool: None,
            protocols: vec!["openai_chat".into(), "openai_responses".into()],
            supports_custom_instances: true,
            default_base_url: Some("https://api.openai.com/v1".into()),
            extra_pools: vec![KeyPoolSpec {
                pool: "openai-admin".into(),
                label: "Management Key".into(),
                description: Some("Optional quota/admin key".into()),
                purpose: Some("quota".into()),
                optional: true,
                prefixes: vec!["sk-admin-".into()],
                console_url: Some(
                    "https://platform.openai.com/settings/organization/admin-keys".into(),
                ),
            }],
        };
        let wire = serde_json::to_string(&cap).expect("ser cap");
        let cap_back: ProviderCapabilityInfo = serde_json::from_str(&wire).expect("de cap");
        assert_eq!(cap_back, cap);
        // Existing ProviderDescriptorInfo consumers still decode the same payload cleanly.
        let legacy: ProviderDescriptorInfo = serde_json::from_str(&wire).expect("de legacy");
        assert_eq!(legacy, ProviderDescriptorInfo::from(cap));

        let decision_cfg = serde_json::json!({
            "enabled": true,
            "kind": "systemone",
            "model": "jev-latest",
            "min_confidence": 0.6
        });
        let router = RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "smart-coding".into(),
                    decision: Some(decision_cfg.clone()),
                    candidates: vec![RouterCandidateDto {
                        id: Some("sonnet-default".into()),
                        description: Some("General coding".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        model: "claude-sonnet-4-5".into(),
                        protocol: Some("anthropic".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouterRouteDto {
                    name: "gpt-4o".into(),
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-std".into()),
                        provider: Some("openai".into()),
                        model: "gpt-4o".into(),
                        protocol: Some("openai_chat".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            aliases: BTreeMap::from([("default".into(), "gpt-4o".into())]),
            default_route: Some("gpt-4o".into()),
        };
        let router_wire = serde_json::to_value(&router).expect("ser router");
        assert_eq!(router_wire["routes"][0]["decision"], decision_cfg);
        assert_eq!(
            router_wire["routes"][0]["candidates"][0]["id"],
            "sonnet-default"
        );
        assert_eq!(
            router_wire["routes"][0]["candidates"][0]["description"],
            "General coding"
        );
        assert!(router_wire["routes"][1].get("decision").is_none());
        assert!(
            router_wire["routes"][1]["candidates"][0]
                .get("id")
                .is_none()
        );
        assert_eq!(
            serde_json::from_value::<RouterConfigDto>(router_wire).expect("de router"),
            router
        );

        let search = SearchConfigDto {
            sources: vec![SearchSourceDto {
                id: "anysearch".into(),
                kind: "anysearch".into(),
                pool: Some("anysearch".into()),
                ..Default::default()
            }],
        };
        let mcp = McpConfigDto {
            enabled: true,
            servers: vec![],
            assignments: vec![Assignment {
                id: "web_search".into(),
                load_mode: LoadMode::Dynamic,
                ..Default::default()
            }],
            search,
        };
        assert_eq!(
            serde_json::from_str::<McpConfigDto>(&serde_json::to_string(&mcp).expect("ser mcp"))
                .expect("de mcp"),
            mcp
        );

        let skills = SkillsConfigDto { enabled: false };
        assert_eq!(
            serde_json::from_str::<SkillsConfigDto>(
                &serde_json::to_string(&skills).expect("ser skills")
            )
            .expect("de skills"),
            skills
        );
        // Legacy Status JSON without mcp_enabled/skills_enabled/web_search_mode.
        let legacy_status: Status = serde_json::from_value(serde_json::json!({
            "version": "0.4.0",
            "inference_addr": "127.0.0.1:3625",
            "admin_addr": "127.0.0.1:3626",
            "uptime_secs": 1,
            "safe_mode": false,
            "revision": 1
        }))
        .expect("de legacy status");
        assert!(legacy_status.mcp_enabled);
        assert!(!legacy_status.skills_enabled);
        assert_eq!(legacy_status.web_search_mode, WebSearchMode::Auto);
    }

    #[test]
    fn wave2_model_selection_policy_trace_network_and_log_dtos_roundtrip() {
        assert_eq!(
            paths::PROVIDERS_MODELS_SELECTION,
            "/api/v1/providers/models/selection"
        );
        assert_eq!(paths::MODELS_POLICY, "/api/v1/models/policy");
        assert_eq!(paths::NETWORK, "/api/v1/network");
        assert_eq!(paths::NETWORK_TEST, "/api/v1/network/test");
        assert_eq!(paths::LOGS_FILES, "/api/v1/logs/files");
        assert_eq!(paths::LOGS_TAIL, "/api/v1/logs/tail");

        // Legacy ProviderModelItem without enabled/reasoning_efforts deserializes with enabled = true.
        let legacy_model: ProviderModelItem =
            serde_json::from_value(serde_json::json!({"id": "gpt-4o"})).expect("legacy model");
        assert!(legacy_model.enabled);
        assert!(legacy_model.reasoning_efforts.is_empty());
        assert_eq!(legacy_model.default_reasoning_effort, None);
        assert!(ProviderModelItem::default().enabled);
        assert_eq!(ProviderModelsEntry::default().selection_mode, "all");

        let sel = UpdateProviderModelsSelectionRequest {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            mode: "allowlist".into(),
            enabled: vec!["anthropic/claude-sonnet-4-6".into()],
            disabled: vec![],
        };
        assert_eq!(
            serde_json::from_str::<UpdateProviderModelsSelectionRequest>(
                &serde_json::to_string(&sel).expect("ser sel")
            )
            .expect("de sel"),
            sel
        );

        let policy = ModelPolicyDto {
            global_max_context_tokens: Some(524_288),
            per_agent_max_context_tokens: BTreeMap::from([("claude".into(), 200_000)]),
            per_agent_reasoning_effort: BTreeMap::from([("claude".into(), "high".into())]),
        };
        assert_eq!(policy.cap_context(None, Some(1_000_000)), Some(524_288));
        assert_eq!(policy.cap_context(None, Some(128_000)), Some(128_000));
        assert_eq!(
            policy.cap_context(Some("claude"), Some(1_000_000)),
            Some(200_000)
        );
        assert_eq!(
            serde_json::from_str::<ModelPolicyDto>(
                &serde_json::to_string(&policy).expect("ser policy")
            )
            .expect("de policy"),
            policy
        );

        let trace = RequestTrace {
            request_id: "req_detail".into(),
            instance_id: "inst_1".into(),
            started_at_ms: 1_700_000_000_000,
            kind: "inference".into(),
            status: 200,
            total_ms: 950,
            actual_model: Some("claude-sonnet-4-6".into()),
            served_model: Some("claude-sonnet-4-6-20260201".into()),
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(640),
            reasoning_observed: true,
            stop_reason: Some("end_turn".into()),
            error_summary: None,
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<RequestTrace>(
                &serde_json::to_string(&trace).expect("ser trace")
            )
            .expect("de trace"),
            trace
        );

        let net = NetworkConfigDto {
            mode: "custom".into(),
            http_proxy: Some("http://127.0.0.1:7897".into()),
            https_proxy: Some("http://127.0.0.1:7897".into()),
            all_proxy: None,
            no_proxy: "localhost,127.0.0.1".into(),
            effective_source: Some("custom".into()),
            effective_proxy: Some("http=http://127.0.0.1:7897".into()),
        };
        assert_eq!(
            serde_json::from_str::<NetworkConfigDto>(
                &serde_json::to_string(&net).expect("ser net")
            )
            .expect("de net"),
            net
        );

        let log_file = LogFileInfo {
            name: "zenpied-runtime.2026-12-09.log".into(),
            path: "/tmp/logs/zenpied-runtime.2026-12-09.log".into(),
            size_bytes: 1024,
            modified_at: 1_700_000_000,
        };
        assert_eq!(
            serde_json::from_str::<LogFileInfo>(
                &serde_json::to_string(&log_file).expect("ser log")
            )
            .expect("de log"),
            log_file
        );
    }

    #[test]
    fn inference_model_item_protocols_default_omission_and_roundtrip() {
        // Default item omits empty `protocols` on the wire.
        let bare = InferenceModelItem {
            id: "gpt-4o".into(),
            owned_by: "openai".into(),
            ..Default::default()
        };
        let bare_wire = serde_json::to_value(&bare).expect("ser bare model");
        assert!(bare_wire.get("protocols").is_none());

        // Legacy `/v1/models` payload without `protocols` deserializes with an empty Vec.
        let legacy: InferenceModelItem = serde_json::from_value(serde_json::json!({
            "id": "claude-sonnet-4-6",
            "owned_by": "anthropic"
        }))
        .expect("de legacy model");
        assert_eq!(legacy.id, "claude-sonnet-4-6");
        assert!(legacy.protocols.is_empty());
        assert!(!legacy.translated);

        // Model with passthrough or multi-protocol metadata round-trips losslessly.
        let embed = InferenceModelItem {
            id: "text-embedding-3-large".into(),
            owned_by: "openai".into(),
            protocols: vec!["embeddings".into()],
            translated: false,
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "openai".into(),
                label: "OpenAI".into(),
            }],
            ..Default::default()
        };
        let embed_wire = serde_json::to_value(&embed).expect("ser embed model");
        assert_eq!(embed_wire["protocols"], serde_json::json!(["embeddings"]));
        let embed_back: InferenceModelItem =
            serde_json::from_value(embed_wire).expect("de embed model");
        assert_eq!(embed_back, embed);
    }

    #[test]
    fn web_search_and_mcp_registry_source_dtos_roundtrip() {
        assert_eq!(paths::WEB_SEARCH_POLICY, "/api/v1/web-search/policy");
        assert_eq!(
            paths::MCP_REGISTRY_SOURCES,
            "/api/v1/mcp/registries/sources"
        );
        assert_eq!(federation_headers::SEARCHING, "x-zenpie-searching");

        assert_eq!(WebSearchMode::default(), WebSearchMode::Auto);
        assert!(WebSearchMode::Auto.is_default());
        assert_eq!(
            WebSearchMode::parse("native_only"),
            Some(WebSearchMode::NativeOnly)
        );
        assert_eq!(
            WebSearchMode::parse("emulate"),
            Some(WebSearchMode::Emulate)
        );
        assert_eq!(WebSearchMode::parse("off"), Some(WebSearchMode::Off));
        assert_eq!(WebSearchMode::NativeOnly.as_str(), "native_only");

        let policy = WebSearchPolicyDto {
            mode: WebSearchMode::NativeOnly,
            per_provider: BTreeMap::from([
                ("provider-std/openai".into(), WebSearchMode::Auto),
                ("provider-std/deepseek".into(), WebSearchMode::Emulate),
            ]),
        };
        let policy_wire = serde_json::to_string(&policy).expect("ser policy");
        assert_eq!(
            serde_json::from_str::<WebSearchPolicyDto>(&policy_wire).expect("de policy"),
            policy
        );

        let item = ProviderModelItem {
            id: "gpt-4o".into(),
            web_search: Some(ModelWebSearchCapability {
                protocols: vec!["openai_responses".into()],
                with_function_tools: true,
                quirks: vec!["responses_only".into()],
            }),
            ..Default::default()
        };
        let item_wire = serde_json::to_string(&item).expect("ser item");
        assert_eq!(
            serde_json::from_str::<ProviderModelItem>(&item_wire).expect("de item"),
            item
        );

        let trace = RequestTrace {
            web_search_requests: Some(2),
            web_search_mode: Some("emulated".into()),
            ..Default::default()
        };
        let trace_wire = serde_json::to_value(&trace).expect("ser trace");
        assert_eq!(trace_wire["web_search_requests"], 2);
        assert_eq!(trace_wire["web_search_mode"], "emulated");
        assert_eq!(
            serde_json::from_value::<RequestTrace>(trace_wire).expect("de trace"),
            trace
        );

        let source = mcp_registry::SourceDescriptor {
            id: "smithery".into(),
            label: "Smithery".into(),
            enabled: true,
            auth_configured: false,
            attribution: Some("Powered by Smithery".into()),
        };
        let source_wire = serde_json::to_string(&source).expect("ser source");
        assert_eq!(
            serde_json::from_str::<mcp_registry::SourceDescriptor>(&source_wire)
                .expect("de source"),
            source
        );

        let search = mcp_registry::Search {
            query: "github".into(),
            source: Some("official".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<mcp_registry::Search>(
                &serde_json::to_string(&search).expect("ser search")
            )
            .expect("de search"),
            search
        );

        let preview_req = mcp_registry::PreviewRequest {
            name: "io.github.org/srv".into(),
            source: Some("glama".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<mcp_registry::PreviewRequest>(
                &serde_json::to_string(&preview_req).expect("ser preview req")
            )
            .expect("de preview req"),
            preview_req
        );
    }
}
