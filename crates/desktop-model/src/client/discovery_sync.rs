use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, AgentPoliciesDto, AgentRulesDto, ApplyUpdateResult, ClearCacheResult,
    ClearLogsResult, InstallRemoteSkillRequest, ObserverFlushResult, PeerInfo, PipelineConfig,
    PipelineStatus, PluginCatalogResponse, PluginSyncRequest, PluginSyncResponse, PluginUpdateDiff,
    PluginUpdateStatus, ProtocolConfig, ProtocolStatus, RemoteSkillMarkdownResponse,
    RemoteSkillsResponse, RollbackResult, RouterStatus, SourceInfo, SourcesList, StorageStats,
    SyncConfigDto, SyncConfigUpdateResponse, SyncGatewaySnapshot, SyncImportResult,
    SyncPullRequest, SyncPullResult, SyncPushRequest, SyncPushResult, SyncResolutionChoice,
    SyncResolveRequest, SyncStatus, SyncTestRequest, SyncTestResult, UpdatePeerRequest,
    UpdateRemoteSkillAssignmentsRequest, ZoneProfile, paths,
};

use super::{AdminClient, ClientError, push_opt_param, query_path};

impl AdminClient {
    rest_get!(
        router_status => paths::ROUTER_STATUS => RouterStatus,
        zone_profiles => paths::ZONE_PROFILES => Vec<ZoneProfile>,
        pipeline => paths::PIPELINE => PipelineStatus,
        protocol => paths::PROTOCOL => ProtocolStatus,
        sources => paths::SOURCES => SourcesList,
        plugin_updates => paths::PLUGIN_UPDATES => Vec<PluginUpdateStatus>,
        storage_stats => paths::STORAGE => StorageStats,
        peers => paths::PEERS => Vec<PeerInfo>,
        sync_status => paths::SYNC_STATUS => SyncStatus,
        agent_rules => paths::AGENT_RULES => AgentRulesDto,
        agent_policies => paths::AGENT_POLICIES => AgentPoliciesDto,
        remote_skills => paths::SKILLS => RemoteSkillsResponse,
    );

    rest_post!(
        add_zone_profile(profile: &ZoneProfile) => paths::ZONE_PROFILES => ZoneProfile,
        sync_plugins(req: &PluginSyncRequest) => paths::PLUGIN_SYNC => PluginSyncResponse,
        add_peer(req: &AddPeerRequest) => paths::PEERS => PeerInfo,
        sync_test(req: &SyncTestRequest) => paths::SYNC_TEST => SyncTestResult,
        sync_import(snapshot: &SyncGatewaySnapshot) => paths::SYNC_IMPORT => SyncImportResult,
        install_remote_skill(req: &InstallRemoteSkillRequest) => paths::SKILLS_INSTALL => RemoteSkillsResponse,
    );

    rest_put!(
        put_pipeline(cfg: &PipelineConfig) => paths::PIPELINE => PipelineStatus,
        put_protocol(cfg: &ProtocolConfig) => paths::PROTOCOL => ProtocolStatus,
        put_sync_config(cfg: &SyncConfigDto) => paths::SYNC_CONFIG => SyncConfigUpdateResponse,
        put_agent_policies(policies: &AgentPoliciesDto) => paths::AGENT_POLICIES => AgentPoliciesDto,
    );

    rest_action!(
        shutdown => paths::SHUTDOWN => Value,
        clear_cache => paths::STORAGE_CLEAR_CACHE => ClearCacheResult,
        clear_logs => paths::LOGS_CLEAR => ClearLogsResult,
        sync_fetch => paths::SYNC_FETCH => SyncStatus,
    );

    pub async fn update_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.put(&paths::zone_profile(&profile.id), profile).await
    }

    pub async fn remove_zone_profile(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::zone_profile(id)).await
    }

    pub async fn flush_observer(&self, id: &str) -> Result<ObserverFlushResult, ClientError> {
        self.post(&paths::observer_flush(id), &json!({})).await
    }

    pub async fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<SourceInfo, ClientError> {
        self.post(
            paths::SOURCES,
            &json!({"id": id, "repository": repository, "index_url": index_url}),
        )
        .await
    }

    pub async fn remove_source(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::SOURCES)).await
    }

    pub async fn plugin_catalog(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<PluginCatalogResponse, ClientError> {
        let mut qs = Vec::new();
        push_opt_param(&mut qs, "source", source);
        if mark_seen {
            qs.push("mark_seen=true".into());
        }
        self.get(&query_path(paths::PLUGIN_CATALOG, qs)).await
    }

    pub async fn install_preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<PluginUpdateDiff, ClientError> {
        self.post(paths::INSTALL, &json!({"id": id, "source": source}))
            .await
    }

    pub async fn install_repo_preview(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<PluginUpdateDiff, ClientError> {
        self.post(
            paths::INSTALL,
            &json!({"repository": repository, "release_api_url": release_api_url}),
        )
        .await
    }

    pub async fn activate_exclusive(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "activate-exclusive"), &json!({}))
            .await
    }

    pub async fn update_peer(
        &self,
        id: &str,
        req: &UpdatePeerRequest,
    ) -> Result<PeerInfo, ClientError> {
        self.put(&paths::peer(id), req).await
    }

    pub async fn remove_peer(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::peer(id)).await
    }

    pub async fn probe_peer(&self, id: &str) -> Result<PeerInfo, ClientError> {
        self.post(&paths::peer_probe(id), &json!({})).await
    }

    pub async fn update_preview(&self, id: &str) -> Result<PluginUpdateDiff, ClientError> {
        self.post(&paths::plugin(id, "update/preview"), &json!({}))
            .await
    }

    pub async fn update_apply(
        &self,
        id: &str,
        expected_combined_sha256: &str,
    ) -> Result<ApplyUpdateResult, ClientError> {
        self.update_apply_with_enable(id, expected_combined_sha256, None)
            .await
    }

    pub async fn update_apply_with_enable(
        &self,
        id: &str,
        expected_combined_sha256: &str,
        enable: Option<bool>,
    ) -> Result<ApplyUpdateResult, ClientError> {
        let mut body = json!({"expected_combined_sha256": expected_combined_sha256});
        if let Some(flag) = enable {
            body["enable"] = json!(flag);
        }
        self.post(&paths::plugin(id, "update/apply"), &body).await
    }

    pub async fn rollback_plugin(&self, id: &str) -> Result<RollbackResult, ClientError> {
        self.post(&paths::plugin(id, "rollback"), &json!({})).await
    }

    pub async fn pin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "pin"), &json!({})).await
    }

    pub async fn unpin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "unpin"), &json!({})).await
    }

    pub async fn sync_export(
        &self,
        include_secrets: bool,
    ) -> Result<SyncGatewaySnapshot, ClientError> {
        let path = if include_secrets {
            format!("{}?include_secrets=true", paths::SYNC_EXPORT)
        } else {
            paths::SYNC_EXPORT.to_string()
        };
        self.get(&path).await
    }

    pub async fn sync_pull(&self, apply: bool) -> Result<SyncPullResult, ClientError> {
        self.post(paths::SYNC_PULL, &SyncPullRequest { apply })
            .await
    }

    pub async fn sync_push(&self, message: Option<&str>) -> Result<SyncPushResult, ClientError> {
        self.post(
            paths::SYNC_PUSH,
            &SyncPushRequest {
                message: message.map(str::to_string),
            },
        )
        .await
    }

    pub async fn sync_resolve(
        &self,
        path: &str,
        choice: SyncResolutionChoice,
    ) -> Result<SyncStatus, ClientError> {
        self.post(
            paths::SYNC_RESOLVE,
            &SyncResolveRequest {
                path: path.to_string(),
                choice,
            },
        )
        .await
    }

    pub async fn put_agent_rules(&self, content: &str) -> Result<AgentRulesDto, ClientError> {
        self.put(
            paths::AGENT_RULES,
            &AgentRulesDto {
                exists: true,
                content: content.to_string(),
            },
        )
        .await
    }

    pub async fn put_remote_skill_assignments(
        &self,
        assignments: Vec<zenpie_api::Assignment>,
    ) -> Result<RemoteSkillsResponse, ClientError> {
        self.put(
            paths::SKILLS_ASSIGNMENTS,
            &UpdateRemoteSkillAssignmentsRequest { assignments },
        )
        .await
    }

    pub async fn delete_remote_skill(&self, id: &str) -> Result<RemoteSkillsResponse, ClientError> {
        self.delete(&paths::skill(id)).await
    }

    pub async fn remote_skill_markdown(&self, id: &str) -> Result<Option<String>, ClientError> {
        match self
            .get::<RemoteSkillMarkdownResponse>(&paths::skill_markdown(id))
            .await
        {
            Ok(resp) => Ok(Some(resp.content)),
            Err(ClientError::Api { status: 404, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
