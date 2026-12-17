//! 管理面 API 契约(`127.0.0.1:3626` 的 `/api/v1/*` 与 SSE，01-architecture.md 的「安全边界」一节、ADR-0013）。
//!
//! 网关的 axum 路由与 `zenpie-desktop` 的 `AdminClient` 共用这里的路径与类型；桌面端只认这层契约，
//! 不依赖网关实现（tests/deps 分层红线）。所有结构体对未知字段宽容，便于双端独立演进。
//!
//! `1.0` 起按 SemVer 演进（03-plugin-abi.md 的「ABI 版本」一节）：`1.x` 只追加路径常量、带 `#[serde(default)]` 的字段
//! 与 `#[non_exhaustive]` 枚举的新变体。所有结构体都实现了 `Default`，下游构造时请写
//! `..Default::default()`，追加字段就不会让你的代码编译失败。

#![forbid(unsafe_code)]

mod discovery;
mod federation;
pub mod mcp_registry;
mod models;
mod pipeline;
mod providers;
mod telemetry;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_reasoning;
mod usage;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use discovery::*;
pub use federation::*;
pub use models::*;
pub use pipeline::*;
pub use providers::*;
pub use telemetry::*;
pub use usage::*;
pub use zenpie_decl::{
    AGENT_LAUNCHERS_FILE, ActionSpec, ActionStyle, AgentLaunchSpec, AgentLauncherEntry,
    AgentLaunchersFile, Assignment, ConfigSchema, FieldKind, FieldSpec, LaunchSpecError, LoadMode,
    PluginUiDescribe, SelectOption, StatusItem, StatusTone, StatusView, Targets, VisibleWhen,
};

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn one() -> u32 {
    1
}

/// 管理面鉴权头（01-architecture.md 的「安全边界」一节）。
pub const ADMIN_HEADER: &str = "x-zenpie-admin-key";

/// 多实例对等联邦协议版本（06-multi-instance-federation.md 的「转发规则与防环」一节）。
pub const FEDERATION_PROTOCOL_VERSION: u32 = 1;

/// 联邦标准 HTTP 头常量（06-multi-instance-federation.md 的「转发规则与防环」一节）。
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
    /// 更新单个供应商的优先上游协议（`None` / `"auto"` 恢复自动原生匹配）。
    pub const PROVIDER_PROTOCOL: &str = "/api/v1/providers/protocol";
    /// 全部活跃模型供应商的配额与余额聚合快照（按需查询，见 03-plugin-abi.md 的「槽位与跨插件调用」一节）。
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
    /// 当前所有活跃 `Slot::Tools` 插件反射为 MCP 的工具列表（只读）。
    pub const MCP_TOOLS: &str = "/api/v1/mcp/tools";
    /// 全局及按供应商的推理期联网搜索策略（`auto` | `native_only` | `emulate` | `off`）。
    pub const WEB_SEARCH_POLICY: &str = "/api/v1/web-search/policy";
    /// Built-in Router configuration (`routes`, `aliases`, `default_route`).
    pub const ROUTER: &str = "/api/v1/router";
    /// 订阅源。
    pub const SOURCES: &str = "/api/v1/plugins/sources";
    /// 纯本地只读索引目录（仅读本地缓存与已读基线，严禁外网请求，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
    pub const PLUGIN_CATALOG: &str = "/api/v1/plugins/catalog";
    /// 纯本地只读更新比对（基于本地缓存索引与已装版本比对，严禁外网请求，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
    pub const PLUGIN_UPDATES: &str = "/api/v1/plugins/updates";
    /// 显式异步索引同步（Fresh TTL + Single-Flight + ETag，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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
    /// 存储空间占用统计（09-persistence-and-caching.md 的「目录分工」一节）。
    pub const STORAGE: &str = "/api/v1/storage";
    /// 清理可重建缓存(仅清空 `cache/`,严禁触碰 `config/`、`data/`、`state/`，09-persistence-and-caching.md 的「目录分工」一节）。
    pub const STORAGE_CLEAR_CACHE: &str = "/api/v1/storage/clear-cache";
    /// 网关停机（排空后退出，供 daemonctl / OTA 使用）。
    pub const SHUTDOWN: &str = "/api/v1/shutdown";
    /// 最近插件与网关日志（已打码）。
    pub const LOGS: &str = "/api/v1/logs";
    /// 磁盘诊断与审计日志文件清单（`~/.zenpie/logs/`）。
    pub const LOGS_FILES: &str = "/api/v1/logs/files";
    /// 读取单个日志文件的尾部内容（严格目录禁闭校验）。
    pub const LOGS_TAIL: &str = "/api/v1/logs/tail";
    /// 清理历史日志文件与运行期日志缓冲（活动句柄原地截断归零）。
    pub const LOGS_CLEAR: &str = "/api/v1/logs/clear";
    /// 管理面对等节点列表与注册（06-multi-instance-federation.md）。
    pub const PEERS: &str = "/api/v1/peers";
    /// 推理面只读联邦自有能力目录（06-multi-instance-federation.md 的「转发规则与防环」一节）。
    pub const FEDERATION_CATALOG: &str = "/v1/federation/catalog";
    /// 安全域 Profile（06-multi-instance-federation.md 的「网络范围」一节）：API Key 绑定后按 Key ∩ Profile 收窄可用安全域。
    pub const ZONE_PROFILES: &str = "/api/v1/zone-profiles";
    /// 跨节点请求追踪记录（代理至活跃 `usage-recorder` 插件，无插件时返回空列表）。
    pub const REQUESTS: &str = "/api/v1/requests";
    /// 当前瞬态在途请求快照（纯内存实时阶段，供流转图与托盘冷启动水合）。
    pub const REQUESTS_INFLIGHT: &str = "/api/v1/requests/inflight";
    /// 用量记录插件可用状态与能力清单。
    pub const USAGE_STATUS: &str = "/api/v1/usage/status";
    /// 按时间范围与维度汇总的用量、费用与缓存命中率。
    pub const USAGE_SUMMARY: &str = "/api/v1/usage/summary";
    /// 分页筛选历史请求追踪列表。
    pub const USAGE_TRACES: &str = "/api/v1/usage/traces";
    /// 实时流转图近期窗口吞吐、延迟与节点累计指标。
    pub const USAGE_FLOW_METRICS: &str = "/api/v1/usage/flow-metrics";
    /// 清空用量记录插件中存储的历史汇总与追踪记录。
    pub const USAGE_CLEAR: &str = "/api/v1/usage/clear";
    /// 中间件与观察者执行管线配置与运行态（10-middleware-and-observer.md 的「界面在哪」一节）。
    pub const PIPELINE: &str = "/api/v1/pipeline";
    /// 独占 `protocol` 协议转换槽位配置与运行态（12-protocol-translation.md）。
    pub const PROTOCOL: &str = "/api/v1/protocol";
    /// 跨设备同步状态（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_STATUS: &str = "/api/v1/sync/status";
    /// 跨设备同步配置读写（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_CONFIG: &str = "/api/v1/sync/config";
    /// 测试远程同步仓库与上传 Token 连通性。
    pub const SYNC_TEST: &str = "/api/v1/sync/test";
    /// 网关规范快照导出（单写者边界，11-cross-device-sync.md 的「规则」与「命令与界面」两节）。
    pub const SYNC_EXPORT: &str = "/api/v1/sync/export";
    /// 网关规范快照导入（单写者边界，11-cross-device-sync.md 的「规则」与「命令与界面」两节）。
    pub const SYNC_IMPORT: &str = "/api/v1/sync/import";
    /// 仅只读 `git fetch` 并计算三方差异（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_FETCH: &str = "/api/v1/sync/fetch";
    /// 预览或应用无冲突远端变更（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_PULL: &str = "/api/v1/sync/pull";
    /// 规范导出并提交推送本地变更（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_PUSH: &str = "/api/v1/sync/push";
    /// 逐项解决三方并发冲突（11-cross-device-sync.md 的「命令与界面」一节）。
    pub const SYNC_RESOLVE: &str = "/api/v1/sync/resolve";
    /// 远程管理面受管全局指令规则读写（`<config>/AGENTS.md`）。
    pub const AGENT_RULES: &str = "/api/v1/agent-rules";
    /// 远程管理面 Agent 同步策略表读写（`<config>/agent-sync-policies.json`）。
    pub const AGENT_POLICIES: &str = "/api/v1/agent-policies";
    /// 远程管理面受管技能列表。
    pub const SKILLS: &str = "/api/v1/skills";
    /// 远程管理面技能分配矩阵更新。
    pub const SKILLS_ASSIGNMENTS: &str = "/api/v1/skills/assignments";
    /// 远程管理面技能包安装落盘。
    pub const SKILLS_INSTALL: &str = "/api/v1/skills/install";
    /// 独占路由插件的实时决策指标、熔断状态与会话亲和统计（只读）。
    pub const ROUTER_STATUS: &str = "/api/v1/router/status";

    /// `/api/v1/skills/{id}`。
    pub fn skill(id: &str) -> String {
        format!("/api/v1/skills/{id}")
    }

    /// `/api/v1/skills/{id}/markdown`。
    pub fn skill_markdown(id: &str) -> String {
        format!("/api/v1/skills/{id}/markdown")
    }

    /// `/api/v1/usage/traces/{id}`。
    pub fn usage_trace(id: &str) -> String {
        format!("/api/v1/usage/traces/{id}")
    }

    /// `/api/v1/usage/traces/{id}/preview`。
    pub fn usage_trace_preview(id: &str) -> String {
        format!("/api/v1/usage/traces/{id}/preview")
    }

    /// `/api/v1/observers/{id}/flush`（10-middleware-and-observer.md 的「界面在哪」一节）。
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

    /// `/api/v1/mcp/servers/{id}/oauth/authorize`。
    pub fn mcp_server_oauth_authorize(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/authorize")
    }

    /// `/api/v1/mcp/servers/{id}/oauth/finish`。
    pub fn mcp_server_oauth_finish(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/finish")
    }

    /// `/api/v1/mcp/servers/{id}/oauth/logout`。
    pub fn mcp_server_oauth_logout(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/logout")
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

/// 节点所属安全域（06-multi-instance-federation.md 的「网络范围」一节）。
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

    /// 从主机名或 IP 字面量分类默认安全域（06-multi-instance-federation.md 的「网络范围」一节：兼容 `*.localhost`、`.home.arpa`、`.ts.net`、单标签内网主机名与 IPv4-mapped IPv6)。
    pub fn classify_host(host: &str) -> Self {
        let lower = host.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Self::External;
        }
        if lower == "localhost" || lower.ends_with(".localhost") {
            return Self::Local;
        }
        if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => classify_ipv4_zone(v4),
                std::net::IpAddr::V6(v6) => {
                    if v6.is_loopback() {
                        Self::Local
                    } else if let Some(mapped) = v6.to_ipv4_mapped() {
                        classify_ipv4_zone(mapped)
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
        if lower.ends_with(".local")
            || lower.ends_with(".internal")
            || lower.ends_with(".lan")
            || lower.ends_with(".home.arpa")
            || lower.ends_with(".ts.net")
            || !lower.contains('.')
        {
            return Self::Intranet;
        }
        Self::External
    }

    /// 从节点 URL 推断默认安全域（06-multi-instance-federation.md 的「网络范围」一节）。
    pub fn infer_from_url(url: &str) -> Self {
        let authority = url
            .trim()
            .split_once("://")
            .map_or(url.trim(), |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if host_port.starts_with('[') {
            host_port
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or_default()
        } else {
            host_port.split(':').next().unwrap_or_default()
        };
        Self::classify_host(host)
    }
}

fn classify_ipv4_zone(v4: std::net::Ipv4Addr) -> NetworkZone {
    let o = v4.octets();
    if v4.is_loopback() {
        NetworkZone::Local
    } else if v4.is_private() || v4.is_link_local() || (o[0] == 100 && (64..=127).contains(&o[1])) {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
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
    /// 不可变节点身份（`inst_<id>`，06-multi-instance-federation.md 的「转发规则与防环」一节）。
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
    /// 当前正在处理的推理、MCP、媒体流或管理写请求数（含流式响应体）。
    #[serde(default)]
    pub active_requests: u64,
    /// 距离最近一次真实业务活动（推理、MCP、媒体流或配置写操作）的连续空闲秒数；有活跃请求时为 `0`。
    #[serde(default)]
    pub idle_secs: u64,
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
    /// 插件自带的 SVG 图标源码（经宿主安全校验，<= 32 KiB，不含脚本与外链）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    /// 是否锁定版本（跳过自动更新检查提示）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// 是否存在可回退的旧版本快照。
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_rollback: bool,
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
    /// 允许访问的安全域白名单(空为不限,用于 Project Profile 防外泄收窄，06-multi-instance-federation.md 的「网络范围」一节）。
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

/// 新建凭据响应：明文只在这里出现一次（`Debug` 自动脱敏）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyResponse {
    /// id。
    pub id: String,
    /// 明文。
    pub secret: String,
}

impl std::fmt::Debug for NewKeyResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewKeyResponse")
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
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

/// 安全域 Profile（06-multi-instance-federation.md 的「网络范围」一节）：一组可复用的安全域 / 环境标签收窄规则。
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
