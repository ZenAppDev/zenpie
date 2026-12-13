//! 官方 MCP 黄页查询与确认契约（07-mcp-hub.md 的「宿主与 mcp-hub 插件的分工」一节）。

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// 搜索参数。`cache_only` 请求只读取缓存。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    /// 搜索词。
    #[serde(alias = "q")]
    pub query: String,
    /// 可选黄页来源过滤（`"all"` | `"curated"` | `"official"` | `"glama"` | `"smithery"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 上一页返回的游标。
    pub cursor: Option<String>,
    /// 是否只读缓存。
    pub cache_only: bool,
    /// 是否绕过 Fresh TTL。
    pub force: bool,
}

/// 固定名称与版本的黄页记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// 命名空间中的服务名。
    pub name: String,
    /// 注册版本。
    pub version: String,
    /// 对用户显示的标题。
    pub title: String,
    /// 来源描述。
    pub description: String,
    /// 含 Streamable HTTP 端点。
    pub streamable_http: bool,
    /// 条目所属黄页来源标识（`"curated"` | `"official"` | `"glama"` | `"smithery"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 可选来源署名文本或链接（如 Glama 要求标注 `glama.ai`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}

/// 单个 MCP 黄页源的状态描述（`GET /api/v1/mcp/registries/sources`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDescriptor {
    /// 来源标识（`"curated"` | `"official"` | `"glama"` | `"smithery"`）。
    pub id: String,
    /// 界面展示名称。
    #[serde(default)]
    pub label: String,
    /// 是否启用。
    #[serde(default)]
    pub enabled: bool,
    /// 如需鉴权，是否已配置对应 KeyPool。
    #[serde(default)]
    pub auth_configured: bool,
    /// 可选署名信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}

/// 一页缓存或联网查询结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchPage {
    /// 服务。
    pub items: Vec<Listing>,
    /// 下一页游标。
    pub next_cursor: Option<String>,
    /// 最近一次同步的 Unix 秒。
    pub fetched_at: Option<u64>,
    /// 是否已过 Fresh TTL。
    pub stale: bool,
    /// 是否因网络失败而展示缓存。
    pub offline: bool,
}

/// 请求审阅固定版本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRequest {
    /// 命名空间中的服务名。
    pub name: String,
    /// 版本。
    pub version: String,
    /// 可选来源提示（`"curated"` | `"official"` | `"glama"` | `"smithery"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// 需要用户填写的 HTTP Header。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderField {
    /// HTTP Header 名称。
    pub name: String,
    /// 来源说明。
    pub description: String,
    /// 必填。
    pub required: bool,
    /// Registry 模板要求的 Bearer 前缀。
    pub bearer: bool,
}

/// 一个经校验、可选的 Streamable HTTP 端点。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// 完整 URL。
    pub url: String,
    /// 即将授权的网络主机。
    pub host: String,
    /// 需要人工填入的请求头。
    pub headers: Vec<HeaderField>,
}

/// 供原生界面审阅的固定版本详情。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// 原始记录。
    pub listing: Listing,
    /// 受支持的端点，按来源顺序。
    pub endpoints: Vec<Endpoint>,
    /// 其他传输与无法安全预填的端点。
    pub unavailable: Vec<String>,
    /// 审阅内容的 SHA-256。
    pub sha256: String,
    /// 可选来源署名文本或链接（如 `glama.ai`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}

/// 确认审阅并授权选定端点。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    /// 当前激活的 MCP 插件。
    pub plugin_id: String,
    /// 审阅的固定版本。
    pub record: PreviewRequest,
    /// 审阅摘要。
    pub sha256: String,
    /// 在审阅详情中选定的 URL。
    pub url: String,
    /// 仅向用户选中的 Agent 分发。
    pub agents: Vec<String>,
    /// 用户填写的 Header 值，由网关加密持久化。
    pub headers: BTreeMap<String, String>,
}

impl fmt::Debug for Confirm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Confirm")
            .field("plugin_id", &self.plugin_id)
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

/// 持久化及只读探活结果。探活失败时条目仍可在矩阵中调整。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    /// 新服务 ID。
    pub id: String,
    /// 成功读取的工具数量。
    pub tool_count: Option<usize>,
}

fn slug_core(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    loop {
        let next = if let Some(rest) = s.strip_prefix("mcp-") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp-server") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-server") {
            rest.to_string()
        } else {
            break;
        };
        let trimmed = next.trim_matches('-').to_string();
        if trimmed.is_empty() || trimmed == s {
            break;
        }
        s = trimmed;
    }
    s
}

/// 判定提取出的 MCP 标识是否过于宽泛（不能单独作为去重依据）。
pub fn is_generic_mcp_slug(slug: &str) -> bool {
    matches!(
        slug,
        "" | "mcp"
            | "server"
            | "remote"
            | "api"
            | "http"
            | "sse"
            | "docs"
            | "client"
            | "official"
            | "app"
    )
}

/// 从服务 ID、展示名或 Registry 名称（如 `io.github.upstash/context7`、`com.notion/mcp`）提取规范核心标识。
pub fn canonical_mcp_slug(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((ns, tail)) = trimmed.rsplit_once('/') {
        let tail_core = slug_core(tail);
        if !is_generic_mcp_slug(&tail_core) {
            return tail_core;
        }
        let ns_tail = ns.rsplit('.').next().unwrap_or(ns);
        let ns_core = slug_core(ns_tail);
        if !is_generic_mcp_slug(&ns_core) {
            return ns_core;
        }
        return tail_core;
    }
    slug_core(trimmed)
}
