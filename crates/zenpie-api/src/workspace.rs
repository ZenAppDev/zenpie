use std::collections::BTreeMap;

use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

use crate::{
    AgentLabelEntry, AgentPoliciesDto, AgentRowDto, AgentRulesDto, CliInstallInfoDto,
    InFlightRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo,
    ModelPolicyDto, NetworkConfigDto, OtaSnapshotDto, PeerInfo, PipelineStatus, PluginInfo,
    PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderModelsResponse,
    ReflectedToolsResponse, RequestTrace, RouterConfigDto, RouterStatus, SkillOriginMeta, Status,
    StorageStats, SyncStatus, WebSearchPolicyDto, ZoneProfile,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[deser(default)]
pub struct WorkspaceBootstrapDto {
    pub status: Status,
    pub plugins: Vec<PluginInfo>,
    pub keypools: Vec<PoolStatus>,
    pub peers: Vec<PeerInfo>,
    pub providers: Vec<ProviderCapabilityInfo>,
    pub provider_models: ProviderModelsResponse,
    pub web_search_policy: WebSearchPolicyDto,
    pub mcp_servers: Vec<McpServerInfo>,
    pub mcp_tools: ReflectedToolsResponse,
    pub router_config: RouterConfigDto,
    pub router_status: RouterStatus,
    pub api_keys: Vec<KeySummary>,
    pub admin_keys: Vec<KeySummary>,
    pub zone_profiles: Vec<ZoneProfile>,
    pub model_policy: ModelPolicyDto,
    pub network_config: NetworkConfigDto,
    pub pipeline: PipelineStatus,
    pub protocol: ProtocolStatus,
    pub storage: Option<StorageStats>,
    pub sync: Option<SyncStatus>,
    pub inflight: Vec<InFlightRequest>,
    pub logs: Vec<LogEntry>,
    pub log_files: Vec<LogFileInfo>,
    pub agent_rules: Option<AgentRulesDto>,
    pub agent_policies: Option<AgentPoliciesDto>,
    pub mcp_settings: Value,
    pub router_settings: Value,
    pub provider_std_settings: Value,
    pub usage_status: Value,
    pub usage_summary: Value,
    pub usage_budget: Value,
    pub flow_metrics: Value,
    pub traces: Vec<RequestTrace>,
    pub detailed_models: Vec<InferenceModelItem>,
    pub agents: Vec<AgentRowDto>,
    pub agent_labels: Vec<AgentLabelEntry>,
    pub skill_meta: BTreeMap<String, SkillOriginMeta>,
    pub ota: Option<OtaSnapshotDto>,
    pub prefs: Option<Value>,
    pub autostart: Option<bool>,
    pub cli_install: Option<CliInstallInfoDto>,
    pub skills_count: usize,
    pub catalog_icons: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[deser(default)]
pub struct WorkspaceMonitorDto {
    pub status: Status,
    pub keypools: Vec<PoolStatus>,
    pub logs: Vec<LogEntry>,
    pub pipeline: PipelineStatus,
    pub inflight: Vec<InFlightRequest>,
    pub traces: Vec<RequestTrace>,
    pub usage_status: Value,
    pub usage_summary: Value,
    pub usage_budget: Value,
    pub flow_metrics: Value,
    pub agents: Vec<AgentRowDto>,
    pub ota: Option<OtaSnapshotDto>,
    pub skills_count: usize,
}
