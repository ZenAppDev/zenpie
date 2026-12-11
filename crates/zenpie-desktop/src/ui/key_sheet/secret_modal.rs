//! Phase 0 CPUI compile stub for `ui/key_sheet/secret_modal.rs`.
//!
//! Also hosts a zero-cost Phase-0 contract anchor exercising the `session::Command` and
//! `hub::{Request, Response}` variants owned by Phase 1 pages so pure `session.rs` and `hub.rs`
//! stay 100% untouched under `dead_code = "deny"` without any `#[allow]` attributes.
//! Phase 1 (`cpui-models` / `cpui-matrix` / `cpui-plugins` / `cpui-settings-remote`) will
//! progressively replace this file with the interactive secret/key sheet.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use zenpie_agent::{AdoptExternalSkillRequest, Preview, skills_discovery as skills};
use zenpie_api::{
    AddMcpServerRequest, AddPeerRequest, AddPoolKeyRequest, ModelPolicyDto, NetworkConfigDto,
    NewKeyRequest, PipelineConfig, ProtocolConfig, ProviderFinishRequest, RouterConfigDto,
    SyncConfigDto, SyncResolutionChoice, UpdateMcpServerRequest, UpdatePeerRequest,
    UpdatePoolKeyRequest, UpdateProviderModelsSelectionRequest, WebSearchMode, ZoneProfile,
    mcp_registry as mcp,
};
use zenpie_x::ota::ReleaseOffer;

use crate::agent_sync::AgentSyncPolicy;
use crate::hub::{Reply, Request, Response, SearchSourceDraft};
use crate::matrix::MatrixRow;
use crate::plugins::{ApprovalDialogModel, PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::prefs::DesktopPrefs;
use crate::session::{Command, ConnectRemoteRequest};
use crate::updater::UpdatePreferences;

/// Summarize a [`Response`] received from `crate::hub` (keeps all `Response` payload fields read).
pub(in crate::ui) fn describe_hub_response(resp: &Response) -> String {
    match resp {
        Response::McpPage(page) => format!("mcp-page:{page:p}"),
        Response::McpPreview(preview) => format!("mcp-preview:{}", preview.sha256),
        Response::McpServerSaved(info) => format!("mcp-saved:{}", info.id),
        Response::ProviderAuthorized(val) => format!("auth:{val}"),
        Response::SkillsPage(page) => format!("skills-page:{}", page.is_some()),
        Response::SkillsCandidates(repo) => format!("skills-repo:{:p}", Arc::as_ptr(repo)),
        Response::SkillsReview(rev) => format!("skills-review:{:p}", Arc::as_ptr(rev)),
        Response::Added(msg) => msg.clone(),
    }
}

type InitialApiKeyTuple = (String, String, String);
type SearchSourcesPayload = (String, Vec<SearchSourceDraft>, Option<InitialApiKeyTuple>);
type PluginDrawerReply = tokio::sync::oneshot::Sender<Result<PluginDrawerResponse, String>>;
type PluginActionPayload = (Box<PluginDrawerRequest>, PluginDrawerReply);

/// Optional payload carrier for Phase 1 `hub::Request` construction anchor.
#[derive(Default)]
pub(in crate::ui) struct HubRequestCarrier {
    pub mcp_search: Option<mcp::Search>,
    pub mcp_preview: Option<mcp::PreviewRequest>,
    pub mcp_confirm: Option<mcp::Confirm>,
    pub mcp_add: Option<AddMcpServerRequest>,
    pub mcp_batch: Option<Vec<AddMcpServerRequest>>,
    pub mcp_update: Option<(String, UpdateMcpServerRequest)>,
    pub mcp_delete: Option<String>,
    pub add_key: Option<(String, String, AddPoolKeyRequest)>,
    pub update_key: Option<(String, String, u64, UpdatePoolKeyRequest)>,
    pub auth_start: Option<(String, String, String)>,
    pub auth_finish: Option<(String, String, ProviderFinishRequest)>,
    pub search_sources: Option<SearchSourcesPayload>,
    pub std_save: Option<(String, String, String, String, String)>,
    pub std_del: Option<(String, String)>,
    pub router_val: Option<Value>,
    pub skills_search: Option<(String, bool)>,
    pub skills_discover: Option<(String, Option<String>)>,
    pub skills_review: Option<(Arc<skills::RepositorySkills>, String)>,
    pub skills_confirm: Option<(String, Arc<skills::Review>, Vec<String>)>,
}

/// Build the first populated [`Request`] from `carrier` (zero-cost Phase 0 contract anchor).
pub(in crate::ui) fn build_hub_request_anchor(carrier: HubRequestCarrier) -> Option<Request> {
    if let Some(v) = carrier.mcp_search {
        return Some(Request::McpSearch(v));
    }
    if let Some(v) = carrier.mcp_preview {
        return Some(Request::McpPreview(v));
    }
    if let Some(v) = carrier.mcp_confirm {
        return Some(Request::McpConfirm(v));
    }
    if let Some(v) = carrier.mcp_add {
        return Some(Request::McpAddManual(v));
    }
    if let Some(v) = carrier.mcp_batch {
        return Some(Request::McpImportBatch(v));
    }
    if let Some((id, req)) = carrier.mcp_update {
        return Some(Request::McpUpdateServer { id, req });
    }
    if let Some(id) = carrier.mcp_delete {
        return Some(Request::McpDeleteServer { id });
    }
    if let Some((plugin, pool, req)) = carrier.add_key {
        return Some(Request::AddPoolKey { plugin, pool, req });
    }
    if let Some((plugin, pool, key_id, req)) = carrier.update_key {
        return Some(Request::UpdatePoolKey {
            plugin,
            pool,
            key_id,
            req,
        });
    }
    if let Some((plugin, provider, method)) = carrier.auth_start {
        return Some(Request::ProviderAuthorize {
            plugin,
            provider,
            method,
        });
    }
    if let Some((plugin, provider, req)) = carrier.auth_finish {
        return Some(Request::ProviderFinish {
            plugin,
            provider,
            req,
        });
    }
    if let Some((plugin_id, sources, initial_api_key)) = carrier.search_sources {
        return Some(Request::SaveSearchSources {
            plugin_id,
            sources,
            initial_api_key,
        });
    }
    if let Some((plugin_id, id, label, protocol, base_url)) = carrier.std_save {
        return Some(Request::SaveProviderStdInstance {
            plugin_id,
            id,
            label,
            protocol,
            base_url,
        });
    }
    if let Some((plugin_id, id)) = carrier.std_del {
        return Some(Request::DeleteProviderStdInstance { plugin_id, id });
    }
    if let Some(v) = carrier.router_val {
        return Some(Request::SaveRouterSettings(v));
    }
    if let Some((query, force)) = carrier.skills_search {
        return Some(Request::SkillsSearch { query, force });
    }
    if let Some((repository, skill)) = carrier.skills_discover {
        return Some(Request::SkillsDiscover { repository, skill });
    }
    if let Some((repository, path)) = carrier.skills_review {
        return Some(Request::SkillsReview { repository, path });
    }
    if let Some((plugin, review, agents)) = carrier.skills_confirm {
        return Some(Request::SkillsConfirm {
            plugin,
            review,
            agents,
        });
    }
    None
}

/// Optional payload carrier for Phase 1 `session::Command` construction anchor.
#[derive(Default)]
pub(in crate::ui) struct SessionCommandCarrier {
    pub connect_remote: Option<ConnectRemoteRequest>,
    pub hub: Option<(Box<Request>, Reply)>,
    pub save_matrix: Option<MatrixRow>,
    pub save_matrix_batch: Option<Vec<MatrixRow>>,
    pub delete_remote_skill: Option<String>,
    pub apply_safe_updates: bool,
    pub save_prefs: Option<DesktopPrefs>,
    pub clear_cache: bool,
    pub preview_update: Option<(String, PluginHost)>,
    pub preview_install: Option<(String, Option<String>, PluginHost)>,
    pub confirm_apply: Option<(ApprovalDialogModel, String)>,
    pub rollback: Option<(String, PluginHost)>,
    pub remove_plugin: Option<(String, PluginHost)>,
    pub set_plugin_enabled: Option<(String, PluginHost, bool)>,
    pub switch_exclusive: Option<(String, String, PluginHost)>,
    pub set_plugin_pinned: Option<(String, PluginHost, bool)>,
    pub switch_registry: Option<(String, PluginHost)>,
    pub reload_plugin: Option<(String, PluginHost)>,
    pub confirm_plugin: Option<(String, PluginHost, String)>,
    pub plugin_action: Option<PluginActionPayload>,
    pub probe_peer: Option<String>,
    pub add_peer: Option<AddPeerRequest>,
    pub update_peer: Option<(String, UpdatePeerRequest)>,
    pub remove_peer: Option<String>,
    pub create_api_key: Option<NewKeyRequest>,
    pub remove_api_key: Option<String>,
    pub create_admin_key: Option<String>,
    pub remove_admin_key: Option<String>,
    pub add_zone: Option<ZoneProfile>,
    pub update_zone: Option<ZoneProfile>,
    pub remove_zone: Option<String>,
    pub restart_daemon: bool,
    pub shutdown_daemon: bool,
    pub set_pool_strategy: Option<(String, String, String)>,
    pub remove_pool_key: Option<(String, String, u64)>,
    pub refresh_models: Option<(Option<String>, Option<String>, bool)>,
    pub test_mcp: Option<String>,
    pub delete_mcp: Option<String>,
    pub save_router_val: Option<Value>,
    pub save_pipeline: Option<PipelineConfig>,
    pub save_protocol: Option<ProtocolConfig>,
    pub flush_observer: Option<String>,
    pub save_global_rules: Option<String>,
    pub save_agent_policy: Option<(String, AgentSyncPolicy)>,
    pub plan_agent_sync: Option<(String, AgentSyncPolicy)>,
    pub plan_agent_unsync: Option<String>,
    pub apply_agent_sync: Option<(String, Preview)>,
    pub rollback_agent_sync: Option<(String, String)>,
    pub redetect_agents: bool,
    pub set_autostart: Option<bool>,
    pub set_update_prefs: Option<UpdatePreferences>,
    pub ota_check: bool,
    pub ota_download: Option<ReleaseOffer>,
    pub ota_restart: bool,
    pub sync_fetch: bool,
    pub sync_pull: Option<bool>,
    pub sync_push: Option<Option<String>>,
    pub sync_resolve: Option<(String, SyncResolutionChoice)>,
    pub sync_config: Option<SyncConfigDto>,
    pub sync_export: Option<(bool, tokio::sync::oneshot::Sender<Result<String, String>>)>,
    pub sync_import: Option<(String, tokio::sync::oneshot::Sender<Result<String, String>>)>,
    pub save_router_cfg: Option<RouterConfigDto>,
    pub update_models_sel: Option<UpdateProviderModelsSelectionRequest>,
    pub save_model_policy: Option<ModelPolicyDto>,
    pub set_web_search_mode: Option<WebSearchMode>,
    pub load_network: bool,
    pub save_network: Option<NetworkConfigDto>,
    pub test_network: Option<(Option<NetworkConfigDto>, Option<String>)>,
    pub open_logs_dir: bool,
    pub invoke_action: Option<(String, String, Value)>,
    pub scan_ext_skills: bool,
    pub adopt_ext_skill: Option<AdoptExternalSkillRequest>,
    pub remove_broken_link: Option<PathBuf>,
    pub remove_invalid_skill: Option<PathBuf>,
    #[cfg(target_os = "windows")]
    pub recreate_shortcuts: bool,
}

/// Build the first populated [`Command`] from `c` (zero-cost Phase 0 contract anchor).
pub(in crate::ui) fn build_session_command_anchor(c: SessionCommandCarrier) -> Option<Command> {
    if let Some(v) = c.connect_remote {
        return Some(Command::ConnectRemoteServer(v));
    }
    if let Some((request, reply)) = c.hub {
        return Some(Command::Hub { request, reply });
    }
    if let Some(v) = c.save_matrix {
        return Some(Command::SaveMatrix(v));
    }
    if let Some(v) = c.save_matrix_batch {
        return Some(Command::SaveMatrixBatch(v));
    }
    if let Some(id) = c.delete_remote_skill {
        return Some(Command::DeleteRemoteSkill { id });
    }
    if c.apply_safe_updates {
        return Some(Command::ApplySafePluginUpdates);
    }
    if let Some(v) = c.save_prefs {
        return Some(Command::SaveDesktopPrefs(v));
    }
    if c.clear_cache {
        return Some(Command::ClearCache);
    }
    if let Some((id, host)) = c.preview_update {
        return Some(Command::PreviewUpdate { id, host });
    }
    if let Some((id, source, host)) = c.preview_install {
        return Some(Command::PreviewInstall { id, source, host });
    }
    if let Some((dialog, confirmed_sha256)) = c.confirm_apply {
        return Some(Command::ConfirmApply {
            dialog,
            confirmed_sha256,
        });
    }
    if let Some((id, host)) = c.rollback {
        return Some(Command::Rollback { id, host });
    }
    if let Some((id, host)) = c.remove_plugin {
        return Some(Command::RemovePlugin { id, host });
    }
    if let Some((id, host, enabled)) = c.set_plugin_enabled {
        return Some(Command::SetPluginEnabled { id, host, enabled });
    }
    if let Some((id, slot, host)) = c.switch_exclusive {
        return Some(Command::SwitchExclusive { id, slot, host });
    }
    if let Some((id, host, pinned)) = c.set_plugin_pinned {
        return Some(Command::SetPluginPinned { id, host, pinned });
    }
    if let Some((id, host)) = c.switch_registry {
        return Some(Command::SwitchPluginToRegistrySource { id, host });
    }
    if let Some((id, host)) = c.reload_plugin {
        return Some(Command::ReloadPlugin { id, host });
    }
    if let Some((id, host, expected_sha256)) = c.confirm_plugin {
        return Some(Command::ConfirmPlugin {
            id,
            host,
            expected_sha256,
        });
    }
    if let Some((request, reply)) = c.plugin_action {
        return Some(Command::PluginAction { request, reply });
    }
    if let Some(id) = c.probe_peer {
        return Some(Command::ProbePeer { id });
    }
    if let Some(v) = c.add_peer {
        return Some(Command::AddPeer(v));
    }
    if let Some((id, req)) = c.update_peer {
        return Some(Command::UpdatePeer { id, req });
    }
    if let Some(id) = c.remove_peer {
        return Some(Command::RemovePeer { id });
    }
    if let Some(v) = c.create_api_key {
        return Some(Command::CreateApiKey(v));
    }
    if let Some(id) = c.remove_api_key {
        return Some(Command::RemoveApiKey { id });
    }
    if let Some(label) = c.create_admin_key {
        return Some(Command::CreateAdminKey { label });
    }
    if let Some(id) = c.remove_admin_key {
        return Some(Command::RemoveAdminKey { id });
    }
    if let Some(v) = c.add_zone {
        return Some(Command::AddZoneProfile(v));
    }
    if let Some(v) = c.update_zone {
        return Some(Command::UpdateZoneProfile(v));
    }
    if let Some(id) = c.remove_zone {
        return Some(Command::RemoveZoneProfile { id });
    }
    if c.restart_daemon {
        return Some(Command::RestartDaemon);
    }
    if c.shutdown_daemon {
        return Some(Command::ShutdownDaemon);
    }
    if let Some((plugin, pool, strategy)) = c.set_pool_strategy {
        return Some(Command::SetPoolStrategy {
            plugin,
            pool,
            strategy,
        });
    }
    if let Some((plugin, pool, key_id)) = c.remove_pool_key {
        return Some(Command::RemovePoolKey {
            plugin,
            pool,
            key_id,
        });
    }
    if let Some((plugin_id, provider_id, sync_routes)) = c.refresh_models {
        return Some(Command::RefreshProviderModels {
            plugin_id,
            provider_id,
            sync_routes,
        });
    }
    if let Some(id) = c.test_mcp {
        return Some(Command::TestMcpServer { id });
    }
    if let Some(id) = c.delete_mcp {
        return Some(Command::DeleteMcpServer { id });
    }
    if let Some(v) = c.save_router_val {
        return Some(Command::SaveRouterSettings(v));
    }
    if let Some(v) = c.save_pipeline {
        return Some(Command::SavePipeline(v));
    }
    if let Some(v) = c.save_protocol {
        return Some(Command::SaveProtocol(v));
    }
    if let Some(id) = c.flush_observer {
        return Some(Command::FlushObserver { id });
    }
    if let Some(content) = c.save_global_rules {
        return Some(Command::SaveGlobalRules { content });
    }
    if let Some((plugin_id, policy)) = c.save_agent_policy {
        return Some(Command::SaveAgentSyncPolicy { plugin_id, policy });
    }
    if let Some((plugin_id, policy)) = c.plan_agent_sync {
        return Some(Command::PlanAgentSync { plugin_id, policy });
    }
    if let Some(plugin_id) = c.plan_agent_unsync {
        return Some(Command::PlanAgentUnsync { plugin_id });
    }
    if let Some((plugin_id, preview)) = c.apply_agent_sync {
        return Some(Command::ApplyAgentSync { plugin_id, preview });
    }
    if let Some((plugin_id, snapshot)) = c.rollback_agent_sync {
        return Some(Command::RollbackAgentSync {
            plugin_id,
            snapshot,
        });
    }
    if c.redetect_agents {
        return Some(Command::RedetectAgents);
    }
    if let Some(v) = c.set_autostart {
        return Some(Command::SetAutostart(v));
    }
    if let Some(v) = c.set_update_prefs {
        return Some(Command::SetUpdatePrefs(v));
    }
    if c.ota_check {
        return Some(Command::OtaCheck);
    }
    if let Some(v) = c.ota_download {
        return Some(Command::OtaDownload(v));
    }
    if c.ota_restart {
        return Some(Command::OtaRestartAndApply);
    }
    if c.sync_fetch {
        return Some(Command::SyncFetch);
    }
    if let Some(apply) = c.sync_pull {
        return Some(Command::SyncPull { apply });
    }
    if let Some(message) = c.sync_push {
        return Some(Command::SyncPush { message });
    }
    if let Some((path, choice)) = c.sync_resolve {
        return Some(Command::SyncResolve { path, choice });
    }
    if let Some(v) = c.sync_config {
        return Some(Command::SyncUpdateConfig(v));
    }
    if let Some((include_secrets, reply)) = c.sync_export {
        return Some(Command::SyncExportSnapshot {
            include_secrets,
            reply,
        });
    }
    if let Some((json, reply)) = c.sync_import {
        return Some(Command::SyncImportSnapshot { json, reply });
    }
    if let Some(v) = c.save_router_cfg {
        return Some(Command::SaveRouterConfig(v));
    }
    if let Some(v) = c.update_models_sel {
        return Some(Command::UpdateProviderModelsSelection(v));
    }
    if let Some(v) = c.save_model_policy {
        return Some(Command::SaveModelPolicy(v));
    }
    if let Some(v) = c.set_web_search_mode {
        return Some(Command::SetWebSearchMode(v));
    }
    if c.load_network {
        return Some(Command::LoadNetworkConfig);
    }
    if let Some(v) = c.save_network {
        return Some(Command::SaveNetworkConfig(v));
    }
    if let Some((config, test_url)) = c.test_network {
        return Some(Command::TestNetworkProxy { config, test_url });
    }
    if c.open_logs_dir {
        return Some(Command::OpenLogsDir);
    }
    if let Some((plugin_id, action_id, payload)) = c.invoke_action {
        return Some(Command::InvokePluginAction {
            plugin_id,
            action_id,
            payload,
        });
    }
    if c.scan_ext_skills {
        return Some(Command::ScanExternalSkills);
    }
    if let Some(v) = c.adopt_ext_skill {
        return Some(Command::AdoptExternalSkill(v));
    }
    if let Some(v) = c.remove_broken_link {
        return Some(Command::RemoveBrokenExternalLink(v));
    }
    if let Some(v) = c.remove_invalid_skill {
        return Some(Command::RemoveInvalidLocalSkill(v));
    }
    #[cfg(target_os = "windows")]
    if c.recreate_shortcuts {
        return Some(Command::RecreateWindowsShortcuts);
    }
    None
}
