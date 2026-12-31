use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use zenpie_abi::json::Value;
use zenpie_decl::{Assignment, LoadMode};

use crate::{AgentSyncPolicy, McpServerToolInfo, NetworkZone, ProviderModelLimit, default_true};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PeerHealth {
    Online,
    Degraded,
    Probing,
    #[default]
    Unreachable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub health: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationMcpTool {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub suggested_load_mode: LoadMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationMcpService {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpServerToolInfo>,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FederationCatalog {
    pub protocol_version: u32,
    pub instance_id: String,
    pub name: String,
    pub zone: NetworkZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub models: Vec<FederationModel>,
    #[serde(default)]
    pub mcp_tools: Vec<FederationMcpTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_services: Vec<FederationMcpService>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    pub zone: NetworkZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub inference_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub has_admin_key: bool,
    pub enabled: bool,
    pub health: PeerHealth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<FederationModel>,
    #[serde(default)]
    pub mcp_tool_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_services: Vec<FederationMcpService>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default)]
    pub allow_insecure_http: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddPeerRequest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub zone: Option<NetworkZone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub inference_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
    pub api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<String>,
    #[serde(default)]
    pub allow_insecure_http: bool,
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
            .field("admin_key", &crate::redacted(&self.admin_key))
            .field("api_key", &"<redacted>")
            .field("proxy", &self.proxy)
            .field("extra_roots", &self.extra_roots)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("enabled", &self.enabled)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpdatePeerRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone: Option<NetworkZone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inference_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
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
            .field("admin_key", &crate::redacted(&self.admin_key))
            .field("api_key", &crate::redacted(&self.api_key))
            .field("proxy", &self.proxy)
            .field("enabled", &self.enabled)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .finish()
    }
}

fn default_sync_branch() -> String {
    "main".into()
}

fn default_sync_auto_fetch() -> u32 {
    15
}

fn default_sync_proxy() -> String {
    "inherit".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncConflictPolicy {
    #[default]
    LatestWins,
    Manual,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfigDto {
    pub enabled: bool,
    pub remote_url: String,
    pub github_owner: String,
    pub github_repo: String,
    #[serde(default = "default_sync_branch")]
    pub branch: String,
    pub device_name: String,
    pub sync_secrets: bool,
    pub sync_peers_template: bool,
    #[serde(default = "default_true")]
    pub sync_desktop_prefs: bool,
    #[serde(default = "default_true")]
    pub sync_agents_md: bool,
    #[serde(default = "default_sync_auto_fetch")]
    pub auto_fetch_interval_mins: u32,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    pub conflict_policy: SyncConflictPolicy,
    #[serde(default = "default_sync_proxy")]
    pub proxy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_key_phrase: Option<String>,
    pub generate_sync_key: bool,
    pub has_sync_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_key_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_token: Option<String>,
    pub clear_git_token: bool,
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
            .field("sync_key_phrase", &crate::redacted(&self.sync_key_phrase))
            .field("has_sync_key", &self.has_sync_key)
            .field("git_token", &crate::redacted(&self.git_token))
            .field("has_git_token", &self.has_git_token)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncConfigUpdateResponse {
    pub config: SyncConfigDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_sync_key: Option<String>,
}

impl fmt::Debug for SyncConfigUpdateResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncConfigUpdateResponse")
            .field("config", &self.config)
            .field(
                "generated_sync_key",
                &crate::redacted(&self.generated_sync_key),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncConflictItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    #[serde(default)]
    pub local_preview: String,
    #[serde(default)]
    pub remote_preview: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncResolutionChoice {
    #[default]
    KeepLocal,
    AcceptRemote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncBackendUiHints {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialog_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dialog_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_placeholder: Option<String>,
    pub supports_owner_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncStatus {
    pub enabled: bool,
    pub git_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_plugin_name: Option<String>,
    pub config: SyncConfigDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_synced_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_remote_commit: Option<String>,
    pub local_ahead: Vec<String>,
    pub remote_ahead: Vec<String>,
    pub converged: Vec<String>,
    pub conflicts: Vec<SyncConflictItem>,
    pub pending_install_plugins: Vec<String>,
    pub pending_sync_agents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_ui: Option<Box<SyncBackendUiHints>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncTestRequest {
    pub remote_url: String,
    #[serde(default = "default_sync_branch")]
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_token: Option<String>,
}

impl fmt::Debug for SyncTestRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncTestRequest")
            .field("remote_url", &self.remote_url)
            .field("branch", &self.branch)
            .field("git_token", &crate::redacted(&self.git_token))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncTestResult {
    pub ok: bool,
    pub plugin_id: String,
    pub slug: String,
    pub branch: String,
    pub private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    pub message: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncGatewaySnapshot {
    pub files: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncImportResult {
    pub applied_files: Vec<String>,
    pub pending_install_plugins: Vec<String>,
    pub imported_secrets: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncPullRequest {
    pub apply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncPullResult {
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub applied_files: Vec<String>,
    pub remote_ahead: Vec<String>,
    pub conflicts: Vec<SyncConflictItem>,
    pub pending_install_plugins: Vec<String>,
    pub pending_sync_agents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncPushRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SyncPushResult {
    pub pushed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub pushed_files: Vec<String>,
    pub auto_merged_remote_files: Vec<String>,
    pub conflicts: Vec<SyncConflictItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SyncResolveRequest {
    pub path: String,
    pub choice: SyncResolutionChoice,
}

pub fn parse_repo_slug(raw: &str) -> Option<(String, String)> {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = t
        .strip_prefix("ssh://")
        .or_else(|| t.strip_prefix("https://"))
        .or_else(|| t.strip_prefix("http://"))
    {
        rest.split_once('/')?.1
    } else if let Some(rest) = t
        .strip_prefix("github.com/")
        .or_else(|| t.strip_prefix("www.github.com/"))
    {
        rest
    } else if let Some((_, rhs)) = t.split_once(':')
        && t.contains('@')
        && !t.contains("://")
    {
        rhs
    } else if !t.contains("://") && !t.contains('@') {
        t
    } else {
        return None;
    };
    let mut parts = path_part.trim_matches('/').split('/');
    let (owner, repo_raw) = (parts.next()?.trim(), parts.next()?.trim());
    if parts.next().is_some() {
        return None;
    }
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    let ok = |s: &str, extra: bool| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric() || b == b'-' || (extra && matches!(b, b'_' | b'.'))
            })
    };
    (ok(owner, false) && ok(repo, true)).then(|| (owner.to_string(), repo.to_string()))
}

pub fn format_repo_slug(owner: &str, repo: &str) -> Option<String> {
    let (o, r) = (
        owner.trim(),
        repo.trim().strip_suffix(".git").unwrap_or(repo.trim()),
    );
    let slug = match (o.is_empty(), r.is_empty()) {
        (true, true) => return None,
        (true, false) => parse_repo_slug(r),
        (false, true) => parse_repo_slug(o),
        (false, false) => parse_repo_slug(&format!("{o}/{r}")),
    };
    slug.map(|(po, pr)| format!("{po}/{pr}"))
}

fn default_schema_v1() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AgentRulesDto {
    pub exists: bool,
    pub content: String,
}

pub type AgentSyncPolicyDto = AgentSyncPolicy;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPoliciesDto {
    #[serde(default = "default_schema_v1")]
    pub schema_version: u32,
    pub policies: BTreeMap<String, AgentSyncPolicy>,
}

impl Default for AgentPoliciesDto {
    fn default() -> Self {
        Self {
            schema_version: 1,
            policies: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSkillSummary {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub total_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RemoteSkillsResponse {
    pub skills: Vec<RemoteSkillSummary>,
    pub assignments: Vec<Assignment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RemoteSkillMarkdownResponse {
    pub id: String,
    #[serde(default)]
    pub content: String,
}
