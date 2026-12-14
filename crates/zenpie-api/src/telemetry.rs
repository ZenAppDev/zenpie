use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{is_false, one};

/// 一次推理响应中模型发起的工具调用摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceToolCall {
    /// 工具名称。
    pub name: String,
    /// 工具类型（如 `"function"` / `"custom"` / `"server"`）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// 本次响应中调用该工具的次数。
    #[serde(default = "one")]
    pub count: u32,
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
    /// 实际发往上游的目标协议（12-protocol-translation.md；未发生转换时可为空）。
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
/// 桌面端据此把多台节点的记录串成完整调用链（06-multi-instance-federation.md 的「转发规则与防环」一节）。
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
    /// 本次是否触发了用户显式放行的跨安全域回退（06-multi-instance-federation.md 的「网络范围」一节）。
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
    /// 入站请求中向模型声明的可用工具数量（未声明或为 0 时省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_offered: Option<u32>,
    /// 本次推理响应中模型实际发起的工具调用汇总（按首次出现顺序去重计数）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<TraceToolCall>,
}

fn default_network_mode() -> String {
    "system".to_string()
}

/// 命名代理网关条目 DTO（对应 `network.toml` `[[proxies]]`）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxyProfileDto {
    /// 稳定标识（如 `"corp"`、`"us-edge"`）。
    pub id: String,
    /// 人类可读展示名。
    #[serde(default)]
    pub name: String,
    /// 代理地址（支持 `http://` / `https://` / `socks5://` / `socks5h://` 及可选 `user:pass@`）。
    pub url: String,
    /// 可选条目级 `no_proxy` 规则。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
}

/// 代理路由目标 DTO（序列化为 `"inherit"` / `"direct"` / `"system"` / `"profile:<id>"`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ProxyTargetDto {
    /// 继承上一级目标。
    #[default]
    Inherit,
    /// 强制直连（绕过环境变量与系统代理）。
    Direct,
    /// 跟随系统/环境变量代理。
    System,
    /// 指向 `proxies` 列表中的指定 `id`。
    Profile(String),
}

impl ProxyTargetDto {
    /// 是否为 `Inherit`。
    #[must_use]
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    /// 转换为线上传输字符串。
    #[must_use]
    pub fn to_wire_string(&self) -> String {
        match self {
            Self::Inherit => "inherit".to_string(),
            Self::Direct => "direct".to_string(),
            Self::System => "system".to_string(),
            Self::Profile(id) => format!("profile:{id}"),
        }
    }
}

impl fmt::Display for ProxyTargetDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_wire_string())
    }
}

impl FromStr for ProxyTargetDto {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") {
            return Ok(Self::Inherit);
        }
        if trimmed.eq_ignore_ascii_case("direct") {
            return Ok(Self::Direct);
        }
        if trimmed.eq_ignore_ascii_case("system") {
            return Ok(Self::System);
        }
        if let Some((prefix, rest)) = trimmed.split_once(':')
            && prefix.eq_ignore_ascii_case("profile")
        {
            let id = rest.trim();
            if id.is_empty() {
                return Err("proxy target `profile:` missing profile id".to_string());
            }
            return Ok(Self::Profile(id.to_string()));
        }
        Err(format!(
            "unsupported proxy target `{trimmed}` (expected inherit|direct|system|profile:<id>)"
        ))
    }
}

impl Serialize for ProxyTargetDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_wire_string())
    }
}

impl<'de> Deserialize<'de> for ProxyTargetDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// 按子系统划分的代理路由策略 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkScopeRoutesDto {
    /// OTA 更新检查与归档下载代理目标。
    #[serde(default, skip_serializing_if = "ProxyTargetDto::is_inherit")]
    pub ota_update: ProxyTargetDto,
    /// 跨设备同步插件出站代理目标。
    #[serde(default, skip_serializing_if = "ProxyTargetDto::is_inherit")]
    pub git_sync: ProxyTargetDto,
    /// 插件索引与市场包下载代理目标。
    #[serde(default, skip_serializing_if = "ProxyTargetDto::is_inherit")]
    pub plugin_registry: ProxyTargetDto,
    /// MCP / Skills / Tools / Observer 插件出站代理目标。
    #[serde(default, skip_serializing_if = "ProxyTargetDto::is_inherit")]
    pub mcp_and_tools: ProxyTargetDto,
}

impl NetworkScopeRoutesDto {
    /// 全部作用域均为 `Inherit` 时返回 `true`。
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.ota_update.is_inherit()
            && self.git_sync.is_inherit()
            && self.plugin_registry.is_inherit()
            && self.mcp_and_tools.is_inherit()
    }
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
    /// 只读生效来源（`"direct"` / `"custom"` / `"profile:<id>"` / `"env"` / `"windows-wininet"` / `"macos-scutil"` / `"none"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_source: Option<String>,
    /// 只读生效代理摘要（密码已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_proxy: Option<String>,
    /// 默认出站路由目标（`Inherit` 时回退到 `mode`；支持 `Direct` / `System` / `Profile(id)`）。
    #[serde(default, skip_serializing_if = "ProxyTargetDto::is_inherit")]
    pub default_target: ProxyTargetDto,
    /// 命名代理网关列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<ProxyProfileDto>,
    /// 按子系统划分的作用域路由。
    #[serde(default, skip_serializing_if = "NetworkScopeRoutesDto::is_default")]
    pub scopes: NetworkScopeRoutesDto,
    /// 按供应商覆盖的代理目标（键为 `"plugin_id/provider_id"` 或 `"plugin_id"`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_routes: BTreeMap<String, ProxyTargetDto>,
    /// 按逻辑 Agent 覆盖的代理目标（键为 `"agent_id"`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_routes: BTreeMap<String, ProxyTargetDto>,
    /// 按插件 ID 覆盖的代理目标。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_routes: BTreeMap<String, ProxyTargetDto>,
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
            default_target: ProxyTargetDto::Inherit,
            proxies: Vec::new(),
            scopes: NetworkScopeRoutesDto::default(),
            provider_routes: BTreeMap::new(),
            agent_routes: BTreeMap::new(),
            plugin_routes: BTreeMap::new(),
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
    /// 可选待测代理路由目标（如 `Direct` / `System` / `Profile("us")`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ProxyTargetDto>,
    /// 可选待测临时代理地址（未保存的代理表草稿行可直接测连通性）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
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

/// `GET /api/v1/logs` 的一条已打码日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogEntry {
    /// 记录时间（Unix 秒，09-persistence-and-caching.md 的「目录分工」一节）。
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
