//! 09 §3.1 的官方 MCP 黄页查询与确认契约。

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// 搜索参数。`cache_only` 请求只读取网关磁盘缓存。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    /// 搜索词。
    #[serde(alias = "q")]
    pub query: String,
    /// 上一页返回的游标。
    pub cursor: Option<String>,
    /// 是否只读缓存。
    pub cache_only: bool,
    /// 是否绕过 Fresh TTL。
    pub force: bool,
}

/// 固定名称与版本的黄页记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// 官方命名空间中的服务名。
    pub name: String,
    /// 注册版本。
    pub version: String,
    /// 对用户显示的标题。
    pub title: String,
    /// 来源描述。
    pub description: String,
    /// 含 Streamable HTTP 端点。
    pub streamable_http: bool,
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewRequest {
    /// 官方命名空间中的服务名。
    pub name: String,
    /// 版本。
    pub version: String,
}

/// 需要用户填写的 HTTP Header。
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    /// 完整 URL。
    pub url: String,
    /// 即将授权的网络主机。
    pub host: String,
    /// 需要人工填入的请求头。
    pub headers: Vec<HeaderField>,
}

/// 供原生界面审阅的固定版本详情。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    /// 原始记录。
    pub listing: Listing,
    /// 受支持的端点，按官方来源的顺序。
    pub endpoints: Vec<Endpoint>,
    /// 其他传输与无法安全预填的端点。
    pub unavailable: Vec<String>,
    /// 审阅内容的 SHA-256。
    pub sha256: String,
}

/// 确认审阅并授权选定端点。
#[derive(Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Added {
    /// 新服务 ID。
    pub id: String,
    /// 成功读取的工具数量。
    pub tool_count: Option<usize>,
}
