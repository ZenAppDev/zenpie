use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_decl::LoadMode;

use crate::{NetworkZone, default_true};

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
