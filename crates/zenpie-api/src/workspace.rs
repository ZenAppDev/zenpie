use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentPoliciesDto, AgentRulesDto, InFlightRequest, KeySummary, LogEntry, LogFileInfo,
    McpServerInfo, ModelPolicyDto, NetworkConfigDto, PeerInfo, PipelineStatus, PluginInfo,
    PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderModelsResponse,
    ReflectedToolsResponse, RequestTrace, RouterConfigDto, RouterStatus, Status, StorageStats,
    SyncStatus, WebSearchPolicyDto, ZoneProfile,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceBootstrapDto {
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub plugins: Vec<PluginInfo>,
    #[serde(default)]
    pub keypools: Vec<PoolStatus>,
    #[serde(default)]
    pub peers: Vec<PeerInfo>,
    #[serde(default)]
    pub providers: Vec<ProviderCapabilityInfo>,
    #[serde(default)]
    pub provider_models: ProviderModelsResponse,
    #[serde(default)]
    pub web_search_policy: WebSearchPolicyDto,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerInfo>,
    #[serde(default)]
    pub mcp_tools: ReflectedToolsResponse,
    #[serde(default)]
    pub router_config: RouterConfigDto,
    #[serde(default)]
    pub router_status: RouterStatus,
    #[serde(default)]
    pub api_keys: Vec<KeySummary>,
    #[serde(default)]
    pub admin_keys: Vec<KeySummary>,
    #[serde(default)]
    pub zone_profiles: Vec<ZoneProfile>,
    #[serde(default)]
    pub model_policy: ModelPolicyDto,
    #[serde(default)]
    pub network_config: NetworkConfigDto,
    #[serde(default)]
    pub pipeline: PipelineStatus,
    #[serde(default)]
    pub protocol: ProtocolStatus,
    #[serde(default)]
    pub storage: Option<StorageStats>,
    #[serde(default)]
    pub sync: Option<SyncStatus>,
    #[serde(default)]
    pub inflight: Vec<InFlightRequest>,
    #[serde(default)]
    pub logs: Vec<LogEntry>,
    #[serde(default)]
    pub log_files: Vec<LogFileInfo>,
    #[serde(default)]
    pub agent_rules: Option<AgentRulesDto>,
    #[serde(default)]
    pub agent_policies: Option<AgentPoliciesDto>,
    #[serde(default)]
    pub mcp_settings: Value,
    #[serde(default)]
    pub router_settings: Value,
    #[serde(default)]
    pub provider_std_settings: Value,
    #[serde(default)]
    pub usage_status: Value,
    #[serde(default)]
    pub usage_summary: Value,
    #[serde(default)]
    pub usage_budget: Value,
    #[serde(default)]
    pub flow_metrics: Value,
    #[serde(default)]
    pub traces: Vec<RequestTrace>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceMonitorDto {
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub keypools: Vec<PoolStatus>,
    #[serde(default)]
    pub logs: Vec<LogEntry>,
    #[serde(default)]
    pub pipeline: PipelineStatus,
    #[serde(default)]
    pub inflight: Vec<InFlightRequest>,
    #[serde(default)]
    pub traces: Vec<RequestTrace>,
    #[serde(default)]
    pub usage_status: Value,
    #[serde(default)]
    pub usage_summary: Value,
    #[serde(default)]
    pub usage_budget: Value,
    #[serde(default)]
    pub flow_metrics: Value,
}
