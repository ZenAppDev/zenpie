use serde_json::{Value, json};
use zenpie_api::{
    AdoptExternalSkillRequest, AdoptExternalSkillResult, AgentContextCapRequest, AgentLabelEntry,
    AgentLaunchCmdResponse, AgentProbePendingRequest, AgentProbePendingResponse,
    AgentRollbackRequest, AgentRollbackResponse, AgentRowDto, AgentSyncPolicy,
    CatalogIconsResponse, CliInstallInfoDto, ConnectWorkspaceNodeRequest, ExternalSkill,
    ExternalSkillCleanupRequest, HubMcpPrepareAddRequest, HubMcpPrepareUpdateRequest,
    HubProviderStdDeleteRequest, HubProviderStdSaveRequest, HubRouterSaveRequest,
    InferenceModelItem, InstallRecommendedRequest, LocalImportProbeRequest, MatrixCapability,
    MatrixRowDto, MatrixSnapshotDto, McpServerInfo, OAuthLoopbackPollResponse,
    OAuthLoopbackStartRequest, OAuthLoopbackStartResponse, OtaApplyRequest, OtaCheckResponse,
    OtaDownloadRequest, OtaPreferencesDto, OtaSnapshotDto, ProbedLocalImport,
    ProviderFinishLocalImportRequest, RemoteProbeReportDto, RemoteProbeRequest,
    RepositorySkillsDto, SafeBatchUpdateResult, SaveAgentPolicyResponse, SaveMatrixBatchRequest,
    SearchPage, SetAutostartRequest, SkillReviewDto, SkillsBatchInstallRequest,
    SkillsBatchInstallResponse, SkillsConfirmRequest, SkillsDiscoverRequest, SkillsReviewRequest,
    SkillsSearchRequest, SystemInfoDto, UpdateWorkspaceNodeRequest, WorkspaceNodeDto,
    WorkspaceNodeProbeResult, paths,
};

use super::{AdminClient, ClientError, encode_query};

impl AdminClient {
    pub async fn catalog_icons(&self) -> Result<CatalogIconsResponse, ClientError> {
        self.get(paths::PLUGINS_CATALOG_ICONS).await
    }

    pub async fn update_safe_plugins(&self) -> Result<SafeBatchUpdateResult, ClientError> {
        self.post(paths::PLUGINS_UPDATE_SAFE, &json!({})).await
    }

    pub async fn install_recommended_plugins(
        &self,
        req: &InstallRecommendedRequest,
    ) -> Result<Value, ClientError> {
        self.post(paths::PLUGINS_INSTALL_RECOMMENDED, req).await
    }

    pub async fn plugin_curated_meta(
        &self,
        id: &str,
        kind: &str,
        base_url: Option<&str>,
    ) -> Result<Value, ClientError> {
        let base = paths::plugin_curated_meta(&encode_query(id), &encode_query(kind));
        let path = match base_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(url) => format!("{base}?base_url={}", encode_query(url)),
            None => base,
        };
        self.get(&path).await
    }

    pub async fn models_detailed(&self) -> Result<Vec<InferenceModelItem>, ClientError> {
        self.get(paths::MODELS_DETAILED).await
    }

    pub async fn agents(&self) -> Result<Vec<AgentRowDto>, ClientError> {
        self.get(paths::AGENTS).await
    }

    pub async fn redetect_agents(&self) -> Result<Vec<AgentRowDto>, ClientError> {
        self.post(paths::AGENTS_REDETECT, &json!({})).await
    }

    pub async fn agent_labels(&self) -> Result<Vec<AgentLabelEntry>, ClientError> {
        self.get(paths::AGENTS_LABELS).await
    }

    pub async fn save_agent_policy(
        &self,
        plugin_id: &str,
        policy: &AgentSyncPolicy,
    ) -> Result<SaveAgentPolicyResponse, ClientError> {
        self.put(&paths::agent_policy(&encode_query(plugin_id)), policy)
            .await
    }

    pub async fn probe_agent_pending(
        &self,
        plugin_id: &str,
        req: &AgentProbePendingRequest,
    ) -> Result<AgentProbePendingResponse, ClientError> {
        self.post(&paths::agent_probe_pending(&encode_query(plugin_id)), req)
            .await
    }

    pub async fn rollback_agent(
        &self,
        plugin_id: &str,
        req: &AgentRollbackRequest,
    ) -> Result<AgentRollbackResponse, ClientError> {
        self.post(&paths::agent_rollback(&encode_query(plugin_id)), req)
            .await
    }

    pub async fn agent_launch_cmd(
        &self,
        plugin_id: &str,
    ) -> Result<AgentLaunchCmdResponse, ClientError> {
        self.get(&paths::agent_launch_cmd(&encode_query(plugin_id)))
            .await
    }

    pub async fn set_agent_context_cap(
        &self,
        agent_id: &str,
        cap: Option<u64>,
    ) -> Result<Value, ClientError> {
        self.put(
            &paths::agent_context_cap(&encode_query(agent_id)),
            &AgentContextCapRequest { cap },
        )
        .await
    }

    pub async fn matrix_snapshot(&self) -> Result<MatrixSnapshotDto, ClientError> {
        self.get(paths::MATRIX).await
    }

    pub async fn save_matrix_row(&self, row: &MatrixRowDto) -> Result<MatrixRowDto, ClientError> {
        self.put(paths::MATRIX_ROWS, row).await
    }

    pub async fn save_matrix_batch(
        &self,
        rows: Vec<MatrixRowDto>,
    ) -> Result<Vec<MatrixRowDto>, ClientError> {
        self.put(paths::MATRIX_ROWS_BATCH, &SaveMatrixBatchRequest { rows })
            .await
    }

    pub async fn delete_matrix_entry(
        &self,
        capability: MatrixCapability,
        entry_id: &str,
    ) -> Result<Value, ClientError> {
        let cap = match capability {
            MatrixCapability::Mcp => "mcp",
            MatrixCapability::Skills => "skills",
        };
        self.delete(&paths::matrix_entry(cap, &encode_query(entry_id)))
            .await
    }

    pub async fn external_skills(&self) -> Result<Vec<ExternalSkill>, ClientError> {
        self.get(paths::SKILLS_EXTERNAL).await
    }

    pub async fn adopt_external_skill(
        &self,
        req: &AdoptExternalSkillRequest,
    ) -> Result<AdoptExternalSkillResult, ClientError> {
        self.post(paths::SKILLS_EXTERNAL_ADOPT, req).await
    }

    pub async fn cleanup_external_skill(
        &self,
        req: &ExternalSkillCleanupRequest,
    ) -> Result<Value, ClientError> {
        self.post(paths::SKILLS_EXTERNAL_CLEANUP, req).await
    }

    pub async fn skills_search(
        &self,
        req: &SkillsSearchRequest,
    ) -> Result<Option<SearchPage>, ClientError> {
        self.post(paths::SKILLS_SEARCH, req).await
    }

    pub async fn skills_discover(
        &self,
        req: &SkillsDiscoverRequest,
    ) -> Result<RepositorySkillsDto, ClientError> {
        self.post(paths::SKILLS_DISCOVER, req).await
    }

    pub async fn skills_review(
        &self,
        req: &SkillsReviewRequest,
    ) -> Result<SkillReviewDto, ClientError> {
        self.post(paths::SKILLS_REVIEW, req).await
    }

    pub async fn skills_confirm(&self, req: &SkillsConfirmRequest) -> Result<Value, ClientError> {
        self.post(paths::SKILLS_CONFIRM, req).await
    }

    pub async fn skills_batch_install(
        &self,
        req: &SkillsBatchInstallRequest,
    ) -> Result<SkillsBatchInstallResponse, ClientError> {
        self.post(paths::SKILLS_BATCH_INSTALL, req).await
    }

    pub async fn local_import_probe(
        &self,
        req: &LocalImportProbeRequest,
    ) -> Result<Option<ProbedLocalImport>, ClientError> {
        self.post(paths::LOCAL_IMPORT_PROBE, req).await
    }

    pub async fn provider_finish_local_import(
        &self,
        plugin: &str,
        provider: &str,
        req: &ProviderFinishLocalImportRequest,
    ) -> Result<Value, ClientError> {
        self.post(
            &paths::provider_finish_local_import(&encode_query(plugin), &encode_query(provider)),
            req,
        )
        .await
    }

    pub async fn oauth_loopback_start(
        &self,
        req: &OAuthLoopbackStartRequest,
    ) -> Result<OAuthLoopbackStartResponse, ClientError> {
        self.post(paths::OAUTH_LOOPBACK_START, req).await
    }

    pub async fn oauth_loopback_poll(
        &self,
        session_id: &str,
    ) -> Result<OAuthLoopbackPollResponse, ClientError> {
        self.get(&paths::oauth_loopback(&encode_query(session_id)))
            .await
    }

    pub async fn oauth_loopback_cancel(&self, session_id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::oauth_loopback(&encode_query(session_id)))
            .await
    }

    pub async fn hub_mcp_prepare_add(
        &self,
        req: &HubMcpPrepareAddRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.post(paths::HUB_MCP_PREPARE_ADD, req).await
    }

    pub async fn hub_mcp_prepare_update(
        &self,
        req: &HubMcpPrepareUpdateRequest,
    ) -> Result<McpServerInfo, ClientError> {
        self.post(paths::HUB_MCP_PREPARE_UPDATE, req).await
    }

    pub async fn hub_provider_std_save(
        &self,
        req: &HubProviderStdSaveRequest,
    ) -> Result<Value, ClientError> {
        self.post(paths::HUB_PROVIDER_STD_SAVE, req).await
    }

    pub async fn hub_provider_std_delete(
        &self,
        req: &HubProviderStdDeleteRequest,
    ) -> Result<Value, ClientError> {
        self.post(paths::HUB_PROVIDER_STD_DELETE, req).await
    }

    pub async fn hub_router_save(&self, req: &HubRouterSaveRequest) -> Result<Value, ClientError> {
        self.post(paths::HUB_ROUTER_SAVE, req).await
    }

    pub async fn ota_status(&self) -> Result<OtaSnapshotDto, ClientError> {
        self.get(paths::OTA_STATUS).await
    }

    pub async fn ota_set_prefs(
        &self,
        prefs: &OtaPreferencesDto,
    ) -> Result<OtaSnapshotDto, ClientError> {
        self.put(paths::OTA_PREFS, prefs).await
    }

    pub async fn ota_check(&self) -> Result<OtaCheckResponse, ClientError> {
        self.post(paths::OTA_CHECK, &json!({})).await
    }

    pub async fn ota_download(
        &self,
        req: &OtaDownloadRequest,
    ) -> Result<OtaSnapshotDto, ClientError> {
        self.post(paths::OTA_DOWNLOAD, req).await
    }

    pub async fn ota_apply(&self, req: &OtaApplyRequest) -> Result<Value, ClientError> {
        self.post(paths::OTA_APPLY, req).await
    }

    pub async fn get_prefs(&self) -> Result<Value, ClientError> {
        self.get(paths::PREFS).await
    }

    pub async fn put_prefs(&self, prefs: &Value) -> Result<Value, ClientError> {
        self.put(paths::PREFS, prefs).await
    }

    pub async fn workspace_nodes(&self) -> Result<Vec<WorkspaceNodeDto>, ClientError> {
        self.get(paths::WORKSPACE_NODES).await
    }

    pub async fn connect_workspace_node(
        &self,
        req: &ConnectWorkspaceNodeRequest,
    ) -> Result<Vec<WorkspaceNodeDto>, ClientError> {
        self.post(paths::WORKSPACE_NODES, req).await
    }

    pub async fn update_workspace_node(
        &self,
        id: &str,
        req: &UpdateWorkspaceNodeRequest,
    ) -> Result<Vec<WorkspaceNodeDto>, ClientError> {
        self.put(&paths::workspace_node(&encode_query(id)), req)
            .await
    }

    pub async fn remove_workspace_node(
        &self,
        id: &str,
    ) -> Result<Vec<WorkspaceNodeDto>, ClientError> {
        self.delete(&paths::workspace_node(&encode_query(id))).await
    }

    pub async fn probe_workspace_node(
        &self,
        id: &str,
    ) -> Result<WorkspaceNodeProbeResult, ClientError> {
        self.post(&paths::workspace_node_probe(&encode_query(id)), &json!({}))
            .await
    }

    pub async fn probe_remote_node(
        &self,
        req: &RemoteProbeRequest,
    ) -> Result<RemoteProbeReportDto, ClientError> {
        self.post(paths::WORKSPACE_NODES_PROBE, req).await
    }

    pub async fn system_info(&self) -> Result<SystemInfoDto, ClientError> {
        self.get(paths::SYSTEM_INFO).await
    }

    pub async fn set_autostart(&self, enabled: bool) -> Result<Value, ClientError> {
        self.put(paths::SYSTEM_AUTOSTART, &SetAutostartRequest { enabled })
            .await
    }

    pub async fn install_cli(&self) -> Result<CliInstallInfoDto, ClientError> {
        self.post(paths::SYSTEM_CLI_INSTALL, &json!({})).await
    }

    pub async fn uninstall_cli(&self) -> Result<CliInstallInfoDto, ClientError> {
        self.post(paths::SYSTEM_CLI_UNINSTALL, &json!({})).await
    }

    pub async fn open_logs_dir(&self) -> Result<Value, ClientError> {
        self.post(paths::SYSTEM_LOGS_OPEN, &json!({})).await
    }
}
