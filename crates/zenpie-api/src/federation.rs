use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_decl::{Assignment, LoadMode, Targets};

use crate::{McpServerToolInfo, NetworkZone, ProviderModelLimit, default_true};

// ------------------------------------------------------------------ 多实例对等联邦契约（06-multi-instance-federation.md）

/// 对等节点可达性健康态（06-multi-instance-federation.md 的「网络范围」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PeerHealth {
    /// 探活与业务调用正常。
    Online,
    /// 间歇超时或上游 5xx / 429。
    Degraded,
    /// 网关刚启动或刚启用，正在执行首次连通性探测。
    Probing,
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
    /// 支持的思考强度档位列表（旧版服务端缺省为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 默认思考强度（可选，旧版服务端缺省为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    /// 上下文与输出上限（可选，旧版服务端缺省为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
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
    /// 所属远端 MCP 服务 ID（外部服务为 `<server_id>`，工具插件为 `tool:<plugin_id>`；旧版服务端缺省为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
}

/// 联邦自有 MCP 服务摘要（`GET /v1/federation/catalog` 与 `GET /api/v1/peers`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationMcpService {
    /// 远端 MCP 服务 ID（外部服务为 `<server_id>`，扩展工具插件为 `tool:<plugin_id>`）。
    pub id: String,
    /// 服务展示名（如 `Context7`、`联网搜索与网页抓取`）。
    #[serde(default)]
    pub label: String,
    /// 脱敏接口地址（不含凭据或查询参数；扩展工具插件或非 HTTP 服务为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// 该服务提供的可用工具数量。
    #[serde(default)]
    pub tool_count: usize,
    /// 该服务暴露的工具/接口摘要列表（可选，供本地详情抽屉展示）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpServerToolInfo>,
}

/// 推断单条联邦 MCP 工具所属的远端服务 ID（优先读取显式 `service_id`，否则从 `id` 拆出 `<server_id>` / `tool:<plugin_id>`）。
pub fn federation_tool_service_id(tool: &FederationMcpTool) -> String {
    if let Some(sid) = tool
        .service_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return sid.to_string();
    }
    let id = tool.id.trim();
    if let Some((prefix, _)) = id.split_once("::") {
        let p = prefix.trim();
        if !p.is_empty() {
            return p.to_string();
        }
    }
    if !id.is_empty() {
        return id.to_string();
    }
    tool.name.trim().to_string()
}

fn infer_service_label_from_tool(service_id: &str, tool: &FederationMcpTool) -> String {
    let desc = tool.description.trim();
    if let Some(rest) = desc.strip_prefix('[')
        && let Some((bracketed, _)) = rest.split_once(']')
    {
        let label = bracketed.trim();
        if !label.is_empty() {
            return label.to_string();
        }
    }
    service_id
        .strip_prefix("tool:")
        .map(|pid| pid.strip_prefix("tools-").unwrap_or(pid))
        .unwrap_or(service_id)
        .to_string()
}

fn strip_leading_label_prefix(desc: &str, label: &str) -> String {
    let trimmed = desc.trim();
    let prefix = format!("[{label}]");
    trimmed
        .strip_prefix(&prefix)
        .map(str::trim)
        .unwrap_or(trimmed)
        .to_string()
}

/// 解析对端目录中的可用 MCP 服务列表（新版直接返回 `mcp_services`，旧版自动按 `mcp_tools` 归并推导）。
pub fn resolved_federation_mcp_services(catalog: &FederationCatalog) -> Vec<FederationMcpService> {
    if !catalog.mcp_services.is_empty() {
        return catalog.mcp_services.clone();
    }
    let mut services: Vec<FederationMcpService> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for tool in &catalog.mcp_tools {
        let sid = federation_tool_service_id(tool);
        if sid.is_empty() {
            continue;
        }
        let tool_name = tool
            .id
            .split_once("::")
            .map(|(_, t)| t.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tool.name.trim());
        let idx = if let Some(&i) = index.get(&sid) {
            i
        } else {
            let i = services.len();
            let label = infer_service_label_from_tool(&sid, tool);
            services.push(FederationMcpService {
                id: sid.clone(),
                label,
                endpoint: None,
                tool_count: 0,
                tools: Vec::new(),
            });
            index.insert(sid, i);
            i
        };
        let svc = &mut services[idx];
        svc.tool_count += 1;
        if !tool_name.is_empty() {
            svc.tools.push(McpServerToolInfo {
                name: tool_name.to_string(),
                title: None,
                description: strip_leading_label_prefix(&tool.description, &svc.label),
            });
        }
    }
    services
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
    /// 本节点自有可用 MCP 服务列表（按服务维度聚合，旧版服务端缺省为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_services: Vec<FederationMcpService>,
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
    /// 已镜像对方自有模型列表（旧版服务端缺省为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<FederationModel>,
    /// 已镜像对方自有 MCP 工具数。
    #[serde(default)]
    pub mcp_tool_count: usize,
    /// 已镜像对方自有可用 MCP 服务列表（旧版服务端缺省为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_services: Vec<FederationMcpService>,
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

/// `POST /api/v1/peers` 注册对等节点请求（`Debug` 自动脱敏 `api_key`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

impl fmt::Debug for AddPeerRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddPeerRequest")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("zone", &self.zone)
            .field("env", &self.env)
            .field("inference_url", &self.inference_url)
            .field("admin_url", &self.admin_url)
            .field("api_key", &"<redacted>")
            .field("proxy", &self.proxy)
            .field("extra_roots", &self.extra_roots)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// `PUT /api/v1/peers/{id}` 更新对等节点请求（`Debug` 自动脱敏 `api_key`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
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

impl fmt::Debug for UpdatePeerRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdatePeerRequest")
            .field("name", &self.name)
            .field("zone", &self.zone)
            .field("env", &self.env)
            .field("inference_url", &self.inference_url)
            .field("admin_url", &self.admin_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("proxy", &self.proxy)
            .field("enabled", &self.enabled)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .finish()
    }
}

// ------------------------------------------------------------------ 跨设备配置同步契约（11-cross-device-sync.md 的「命令与界面」一节）

fn default_sync_branch() -> String {
    "main".into()
}

fn default_sync_auto_fetch() -> u32 {
    15
}

fn default_sync_proxy() -> String {
    "inherit".into()
}

/// 跨设备同步冲突自动裁决策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncConflictPolicy {
    /// 按文件最近修改时间自动裁决：较新的一方胜出（默认）。
    #[default]
    LatestWins,
    /// 暂停同步并由用户逐项手工裁决。
    Manual,
}

/// 跨设备同步配置（`PUT /api/v1/sync/config`，对应 `config/sync.toml`；`Debug` 自动脱敏口令与 Token）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfigDto {
    /// 是否启用同步（默认 `false`）。
    #[serde(default)]
    pub enabled: bool,
    /// 用户自有私有仓库标识（推荐 `owner/repo`，兼容完整 GitHub URL，严禁内联明文凭据）。
    #[serde(default)]
    pub remote_url: String,
    /// GitHub 用户名（写入时与 `github_repo` 优先组装为 `owner/repo`；读取时自动从 `remote_url` 拆出）。
    #[serde(default)]
    pub github_owner: String,
    /// GitHub 私有仓库名（写入时与 `github_owner` 优先组装为 `owner/repo`；读取时自动从 `remote_url` 拆出）。
    #[serde(default)]
    pub github_repo: String,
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
    /// 后台定时检查/同步周期（分钟，默认 15；0 为关闭）。
    #[serde(default = "default_sync_auto_fetch")]
    pub auto_fetch_interval_mins: u32,
    /// 到达周期时是否自动执行双向同步（默认 `true`；关闭时仅只读检查）。
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    /// 冲突处理策略（默认 `LatestWins`）。
    #[serde(default)]
    pub conflict_policy: SyncConflictPolicy,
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
    /// 仅写入时可选传入：GitHub 上传 Token（PAT），保存于 `.zenpie/data/sync-git.token`（`0600`），服务端绝不回传。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_token: Option<String>,
    /// 仅写入时可选传入：清除已保存的本机 GitHub 上传 Token。
    #[serde(default)]
    pub clear_git_token: bool,
    /// 只读展示：本机是否已配置 GitHub 上传 Token。
    #[serde(default)]
    pub has_git_token: bool,
}

impl Default for SyncConfigDto {
    fn default() -> Self {
        Self {
            enabled: false,
            remote_url: String::new(),
            github_owner: String::new(),
            github_repo: String::new(),
            branch: default_sync_branch(),
            device_name: String::new(),
            sync_secrets: false,
            sync_peers_template: false,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: default_sync_auto_fetch(),
            auto_sync: true,
            conflict_policy: SyncConflictPolicy::LatestWins,
            proxy: default_sync_proxy(),
            sync_key_phrase: None,
            generate_sync_key: false,
            has_sync_key: false,
            sync_key_fingerprint: None,
            git_token: None,
            clear_git_token: false,
            has_git_token: false,
        }
    }
}

impl fmt::Debug for SyncConfigDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncConfigDto")
            .field("enabled", &self.enabled)
            .field("remote_url", &self.remote_url)
            .field("github_owner", &self.github_owner)
            .field("github_repo", &self.github_repo)
            .field("branch", &self.branch)
            .field("device_name", &self.device_name)
            .field("sync_secrets", &self.sync_secrets)
            .field("auto_fetch_interval_mins", &self.auto_fetch_interval_mins)
            .field("auto_sync", &self.auto_sync)
            .field("conflict_policy", &self.conflict_policy)
            .field(
                "sync_key_phrase",
                &self.sync_key_phrase.as_ref().map(|_| "<redacted>"),
            )
            .field("has_sync_key", &self.has_sync_key)
            .field("git_token", &self.git_token.as_ref().map(|_| "<redacted>"))
            .field("has_git_token", &self.has_git_token)
            .finish_non_exhaustive()
    }
}

/// `PUT /api/v1/sync/config` 响应（`Debug` 自动脱敏 `generated_sync_key`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncConfigUpdateResponse {
    /// 生效后的脱敏配置。
    pub config: SyncConfigDto,
    /// 若本次请求了 `generate_sync_key = true`，仅在此处返回一次恢复口令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_sync_key: Option<String>,
}

impl fmt::Debug for SyncConfigUpdateResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncConfigUpdateResponse")
            .field("config", &self.config)
            .field(
                "generated_sync_key",
                &self.generated_sync_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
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

/// 由活跃远程同步插件通过 `sync-backend-info` 动态下发的表单文案提示（宿主零硬编码后端品牌）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncBackendUiHints {
    /// 配置抽屉标题（如「绑定 GitHub 私有同步仓库」）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog_title: Option<String>,
    /// 配置抽屉顶部说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog_description: Option<String>,
    /// 账户/命名空间输入框标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    /// 账户/命名空间输入框占位符。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_placeholder: Option<String>,
    /// 仓库名输入框标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_label: Option<String>,
    /// 仓库名输入框占位符。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_placeholder: Option<String>,
    /// 单字段目标标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    /// 单字段目标占位符。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_placeholder: Option<String>,
    /// 访问令牌输入框标签。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_label: Option<String>,
    /// 访问令牌输入框占位符。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_placeholder: Option<String>,
    /// 是否拆分为「用户名 + 仓库名」双输入框。
    #[serde(default)]
    pub supports_owner_repo: bool,
}

/// `GET /api/v1/sync/status` 与 `POST /api/v1/sync/fetch` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncStatus {
    /// 是否已启用同步。
    #[serde(default)]
    pub enabled: bool,
    /// 远程同步后端插件是否已启用（兼容旧字段名 `git_available`）。
    #[serde(default)]
    pub git_available: bool,
    /// 远程同步后端展示名称或版本（兼容旧字段名 `git_version`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_version: Option<String>,
    /// 当前生效的远程同步插件 ID（未安装/未启用时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_plugin_id: Option<String>,
    /// 当前生效的远程同步插件展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_plugin_name: Option<String>,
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
    /// 活跃同步插件动态下发的界面文案提示（缺失时桌面端自动使用通用文案）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_ui: Option<Box<SyncBackendUiHints>>,
}

/// `POST /api/v1/sync/test` 请求：测试远程同步仓库与 Token 连通性（`Debug` 自动脱敏 `git_token`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncTestRequest {
    /// GitHub 用户名（可选，优先级高于 `remote_url`）。
    #[serde(default)]
    pub github_owner: String,
    /// GitHub 私有仓库名（可选，优先级高于 `remote_url`）。
    #[serde(default)]
    pub github_repo: String,
    /// 兼容完整 `owner/repo` 或 URL。
    #[serde(default)]
    pub remote_url: String,
    /// 目标分支（默认 `main`）。
    #[serde(default = "default_sync_branch")]
    pub branch: String,
    /// 可选临时覆盖的上传 Token（留空则使用本机已保存的 `.zenpie/data/sync-git.token`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_token: Option<String>,
}

impl fmt::Debug for SyncTestRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncTestRequest")
            .field("github_owner", &self.github_owner)
            .field("github_repo", &self.github_repo)
            .field("remote_url", &self.remote_url)
            .field("branch", &self.branch)
            .field("git_token", &self.git_token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// `POST /api/v1/sync/test` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncTestResult {
    /// 连通与私有仓库校验是否通过。
    #[serde(default)]
    pub ok: bool,
    /// 执行本次检查的同步插件 ID。
    #[serde(default)]
    pub plugin_id: String,
    /// 规范仓库标识（如 `owner/repo`）。
    #[serde(default)]
    pub slug: String,
    /// 目标同步分支。
    #[serde(default)]
    pub branch: String,
    /// 是否确认为私有仓库。
    #[serde(default)]
    pub private: bool,
    /// 分支最新 commit SHA（空仓时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    /// 面向用户的中文结果说明。
    #[serde(default)]
    pub message: String,
}

/// 网关规范快照（`GET /api/v1/sync/export` 与 `POST /api/v1/sync/import`，严守单写者边界；`Debug` 自动脱敏 `secrets`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncGatewaySnapshot {
    /// 规范序列化后的 `gateway/*` 文件内容（UTF-8，键为相对路径如 `gateway/router.json`）。
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// 可选凭据明文映射（仅在开启 `sync_secrets` 且经本机管理面认证的内存交换通道内传递，不落临时文件）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, String>,
}

impl fmt::Debug for SyncGatewaySnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncGatewaySnapshot")
            .field("files", &self.files.keys().collect::<Vec<_>>())
            .field("secrets_count", &self.secrets.len())
            .finish()
    }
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

// ------------------------------------------------------------------ 远程管理面 Agent 规则 / 策略 / 技能契约

fn default_agent_mode() -> String {
    "merge".into()
}

fn default_schema_v1() -> u32 {
    1
}

/// `GET/PUT /api/v1/agent-rules`：远程实例 `<config>/AGENTS.md` 全局指令规则快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentRulesDto {
    /// `<config>/AGENTS.md` 是否已存在。
    #[serde(default)]
    pub exists: bool,
    /// 规范 LF 文本正文。
    #[serde(default)]
    pub content: String,
}

/// 单个 Agent 同步策略条目（与 `<config>/agent-sync-policies.json` 对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSyncPolicyDto {
    /// 接管模式：`private` | `merge` | `full_takeover`。
    #[serde(default = "default_agent_mode")]
    pub mode: String,
    /// 是否同步模型与路由入口。
    #[serde(default = "default_true")]
    pub sync_models: bool,
    /// 是否同步 MCP 聚合网关接入。
    #[serde(default = "default_true")]
    pub sync_mcp: bool,
    /// 是否同步静态 Skills。
    #[serde(default = "default_true")]
    pub sync_skills: bool,
    /// 是否同步全局 `AGENTS.md` 指令规则。
    #[serde(default = "default_true")]
    pub sync_rules: bool,
    /// 独立指定的默认模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// 独立指定的思考强度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl Default for AgentSyncPolicyDto {
    fn default() -> Self {
        Self {
            mode: default_agent_mode(),
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            default_model: None,
            reasoning_effort: None,
        }
    }
}

/// `GET/PUT /api/v1/agent-policies`：远程实例 Agent 同步策略集合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPoliciesDto {
    /// 格式版本（固定 1）。
    #[serde(default = "default_schema_v1")]
    pub schema_version: u32,
    /// `agent_plugin_id -> policy`。
    #[serde(default)]
    pub policies: BTreeMap<String, AgentSyncPolicyDto>,
}

impl Default for AgentPoliciesDto {
    fn default() -> Self {
        Self {
            schema_version: 1,
            policies: BTreeMap::new(),
        }
    }
}

/// 远程实例上已安装/托管的一条技能摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSkillSummary {
    /// 技能唯一 ID。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 一句话摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 来源类型（`local` / `remote`）。
    #[serde(default)]
    pub origin: String,
    /// 相对路径（如 `local/<id>`）。
    #[serde(default)]
    pub path: String,
    /// 磁盘文件数。
    #[serde(default)]
    pub file_count: usize,
    /// 磁盘总字节数。
    #[serde(default)]
    pub total_bytes: usize,
}

/// `GET /api/v1/skills` 等接口返回的远程技能库与分配列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSkillsResponse {
    /// 技能摘要列表。
    #[serde(default)]
    pub skills: Vec<RemoteSkillSummary>,
    /// 分配矩阵条目。
    #[serde(default)]
    pub assignments: Vec<Assignment>,
}

/// `GET /api/v1/skills/{id}/markdown` 返回的远程技能 `SKILL.md` 正文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSkillMarkdownResponse {
    /// 技能 ID。
    pub id: String,
    /// `SKILL.md` 正文（LF 规范化后的 UTF-8 文本）。
    #[serde(default)]
    pub content: String,
}

/// `PUT /api/v1/skills/assignments` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdateRemoteSkillAssignmentsRequest {
    /// 完整技能分配矩阵。
    #[serde(default)]
    pub assignments: Vec<Assignment>,
}

/// `POST /api/v1/skills/install` 请求：将技能文件包推送并安装到远程实例 `<data>/skills/local/<id>/`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InstallRemoteSkillRequest {
    /// 技能 ID。
    pub id: String,
    /// 可选展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 可选摘要说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 相对 POSIX 路径到文件正文的映射（必须含有效技能文件且受路径与体积限制）。
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// 初始分发目标 Agent。
    #[serde(default)]
    pub targets: Targets,
    /// 初始加载模式。
    #[serde(default)]
    pub load_mode: LoadMode,
}
