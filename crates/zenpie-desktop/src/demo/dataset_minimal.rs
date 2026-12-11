use std::collections::BTreeMap;

use zenpie_api::{
    Assignment, LoadMode, McpConfigDto, McpServerInfo, ModelPolicyDto, NetworkConfigDto,
    NetworkZone, PoolKeyStatus, PoolStatus, ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit, ProviderModelsEntry,
    ProviderModelsResponse, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow, RequestTrace, RouterCandidateDto, RouterConfigDto,
    RouterRouteDto, SearchConfigDto, Status as GatewayStatus, SyncStatus, Targets, TraceHop,
};

use super::DEMO_REFERENCE_NOW_MS;
use super::eligibility::CapabilityEligibility;
use super::types::{DemoAgent, DemoDataset, DemoKeyMeta, DemoMode};
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};
use crate::matrix::{Capability, MatrixRow};
use crate::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot};

/// 构建零条目空状态数据集（用于验证空列表、空状态出路与 `0.0` TPS）。
pub(super) fn build_empty_dataset() -> DemoDataset {
    DemoDataset {
        mode: DemoMode::Empty,
        now_ms: DEMO_REFERENCE_NOW_MS,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_empty".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 0,
            safe_mode: false,
            revision: 0,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents: Vec::new(),
        providers: Vec::new(),
        provider_models: ProviderModelsResponse::default(),
        keypools: Vec::new(),
        key_meta: BTreeMap::new(),
        provider_quotas: ProviderQuotaResponse::default(),
        mcp_servers: Vec::new(),
        mcp_config: McpConfigDto::default(),
        skills: Vec::new(),
        matrix_rows: Vec::new(),
        pending_assignments: Vec::new(),
        previews: BTreeMap::new(),
        protocol_status: ProtocolStatus::default(),
        model_policy: ModelPolicyDto::default(),
        router_config: RouterConfigDto::default(),
        traces: Vec::new(),
        eligibility: CapabilityEligibility::default(),
        detailed_models: Vec::new(),
        provider_std_settings: serde_json::json!({ "instances": [] }),
        demo_mcp_registry: Vec::new(),
        demo_skills_search: Vec::new(),
        demo_sample_skill_review: None,
        local_plugins: LocalPluginsSnapshot::default(),
        remote_catalog: RemoteCatalogSnapshot::default(),
        sample_approval: None,
        demo_plugin_ui: BTreeMap::new(),
        peers: Vec::new(),
        api_keys: Vec::new(),
        admin_keys: Vec::new(),
        zone_profiles: Vec::new(),
        log_files: Vec::new(),
        logs: Vec::new(),
        storage: None,
        network_config: NetworkConfigDto::default(),
        sync_status: SyncStatus::default(),
        demo_sync_ssh_pubkey: None,
        demo_sync_snapshot_json: String::new(),
        demo_drift_paths: BTreeMap::new(),
    }
}

/// 构建单条目边界数据集（验证“1 项”单复数、单行列表与单节点天体仪）。
pub(super) fn build_single_item_dataset() -> DemoDataset {
    let now_ms = DEMO_REFERENCE_NOW_MS;
    let agent = DemoAgent {
        agent_id: "claude".into(),
        plugin_id: "agent-claude".into(),
        name: "Claude Code".into(),
        version: "0.4.5".into(),
        active: true,
        last_snapshot: Some("snap-single-01".into()),
        rules_support: AgentRulesSupport {
            global_path: Some("~/.claude/CLAUDE.md".into()),
            workspace_path: Some("$WORKSPACE/CLAUDE.md".into()),
        },
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            default_model: Some("claude-sonnet-4-6".into()),
            ..AgentSyncPolicy::default()
        },
        config_path: Some("~/.claude.json".into()),
        pending_sync: false,
    };
    let pool = PoolStatus {
        plugin: "provider-std".into(),
        pool: "anthropic".into(),
        strategy: "failover".into(),
        keys: vec![PoolKeyStatus {
            id: 1,
            label: "primary".into(),
            masked: "sk-a••••9f2a".into(),
            health: "healthy".into(),
            cooldown_secs: None,
            weight: 1,
            priority: 0,
        }],
    };
    let mut key_meta = BTreeMap::new();
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 1,
            latency_ms: Some(184),
            last_error: None,
            is_primary_active: true,
        },
    );
    let server = McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "context7".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.example.com/mcp".into(),
        auth_pool: None,
        auth_headers: Vec::new(),
        source: Some(serde_json::json!({"kind": "manual"})),
    };
    let assignment = Assignment {
        id: "context7".into(),
        label: "Context7".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["claude".into()],
        },
        load_mode: LoadMode::Static,
    };
    let trace = RequestTrace {
        request_id: "req_single_01".into(),
        instance_id: "inst_single".into(),
        started_at_ms: now_ms - 5_000,
        kind: "inference".into(),
        agent: Some("claude".into()),
        key_id: Some("key_claude".into()),
        model: Some("claude-sonnet-4-6".into()),
        protocol: Some("anthropic".into()),
        status: 200,
        total_ms: 1_250,
        ttft_ms: Some(250),
        input_tokens: Some(1_024),
        output_tokens: Some(120),
        actual_model: Some("claude-sonnet-4-6".into()),
        served_model: Some("claude-sonnet-4-6-20260901".into()),
        stop_reason: Some("end_turn".into()),
        hops: vec![TraceHop {
            target: "provider".into(),
            plugin: Some("provider-std".into()),
            provider: Some("anthropic".into()),
            model: Some("claude-sonnet-4-6".into()),
            status: Some(200),
            latency_ms: 250,
            outcome: "ok".into(),
            ..TraceHop::default()
        }],
        ..RequestTrace::default()
    };

    DemoDataset {
        mode: DemoMode::Single,
        now_ms,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_single".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 60,
            safe_mode: false,
            revision: 1,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents: vec![agent],
        providers: vec![ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(false),
            protocols: vec!["anthropic".into()],
            ..ProviderCapabilityInfo::default()
        }],
        provider_models: ProviderModelsResponse {
            ttl_secs: 1800,
            updated_at: now_ms / 1000,
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                pool: "anthropic".into(),
                protocols: vec!["anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4-6".into(),
                    name: "Claude Sonnet 4.6".into(),
                    protocols: vec!["anthropic".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(200_000),
                        output: Some(64_000),
                    }),
                    enabled: true,
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_ms / 1000,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            }],
            routes_added: Vec::new(),
        },
        keypools: vec![pool],
        key_meta,
        provider_quotas: ProviderQuotaResponse {
            fetched_at: now_ms / 1000,
            entries: vec![ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    label: Some("Anthropic".into()),
                    unit: Some("Requests".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "当前周期".into(),
                        used: Some(1.0),
                        limit: Some(100.0),
                        usage_percent: Some(1.0),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 140,
                ..ProviderQuotaEntry::default()
            }],
        },
        mcp_servers: vec![server.clone()],
        mcp_config: McpConfigDto {
            enabled: true,
            servers: vec![server],
            assignments: vec![assignment.clone()],
            search: SearchConfigDto::default(),
        },
        skills: Vec::new(),
        matrix_rows: vec![MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment,
        }],
        pending_assignments: Vec::new(),
        previews: BTreeMap::new(),
        protocol_status: ProtocolStatus {
            active_plugin: Some("protocol-core".into()),
            generation: Some(1),
            config: ProtocolConfig::default(),
            max_instances: 32,
            translations_ok: 1,
            ..ProtocolStatus::default()
        },
        model_policy: ModelPolicyDto::default(),
        router_config: RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "claude-sonnet-4-6".into(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-std".into()),
                    provider: Some("anthropic".into()),
                    pool: Some("anthropic".into()),
                    model: "claude-sonnet-4-6".into(),
                    protocol: Some("anthropic".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::new(),
            default_route: Some("claude-sonnet-4-6".into()),
        },
        traces: vec![trace],
        eligibility: CapabilityEligibility::default(),
        detailed_models: Vec::new(),
        provider_std_settings: serde_json::json!({ "instances": [] }),
        demo_mcp_registry: Vec::new(),
        demo_skills_search: Vec::new(),
        demo_sample_skill_review: None,
        local_plugins: LocalPluginsSnapshot::default(),
        remote_catalog: RemoteCatalogSnapshot::default(),
        sample_approval: None,
        demo_plugin_ui: BTreeMap::new(),
        peers: Vec::new(),
        api_keys: Vec::new(),
        admin_keys: Vec::new(),
        zone_profiles: Vec::new(),
        log_files: Vec::new(),
        logs: Vec::new(),
        storage: None,
        network_config: NetworkConfigDto::default(),
        sync_status: SyncStatus::default(),
        demo_sync_ssh_pubkey: None,
        demo_sync_snapshot_json: String::new(),
        demo_drift_paths: BTreeMap::new(),
    }
}
