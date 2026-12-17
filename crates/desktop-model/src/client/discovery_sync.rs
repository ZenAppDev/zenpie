

use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, AgentPoliciesDto, AgentRulesDto, ApplyUpdateResult, CacheMode,
    ClearCacheResult, ClearLogsResult, DiscoverResponse, InstallRemoteSkillRequest,
    ObserverFlushResult, PeerInfo, PipelineConfig, PipelineStatus, PluginCatalogResponse,
    PluginSyncRequest, PluginSyncResponse, PluginUpdateDiff, PluginUpdateStatus, ProtocolConfig,
    ProtocolStatus, RemoteSkillMarkdownResponse, RemoteSkillsResponse, RollbackResult,
    RouterStatus, SourceInfo, SourcesList, StorageStats, SyncConfigDto, SyncConfigUpdateResponse,
    SyncGatewaySnapshot, SyncImportResult, SyncPullRequest, SyncPullResult, SyncPushRequest,
    SyncPushResult, SyncResolutionChoice, SyncResolveRequest, SyncStatus, SyncTestRequest,
    SyncTestResult, UpdatePeerRequest, UpdateRemoteSkillAssignmentsRequest, ZoneProfile, paths,
};

use super::{AdminClient, ClientError, encode_query};

impl AdminClient {
    
    pub async fn router_status(&self) -> Result<RouterStatus, ClientError> {
        self.get(paths::ROUTER_STATUS).await
    }

    
    pub async fn zone_profiles(&self) -> Result<Vec<ZoneProfile>, ClientError> {
        self.get(paths::ZONE_PROFILES).await
    }

    
    pub async fn add_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.post(paths::ZONE_PROFILES, profile).await
    }

    
    pub async fn update_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.put(&paths::zone_profile(&profile.id), profile).await
    }

    
    pub async fn remove_zone_profile(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::zone_profile(id)).await
    }

    
    pub async fn pipeline(&self) -> Result<PipelineStatus, ClientError> {
        self.get(paths::PIPELINE).await
    }

    
    pub async fn put_pipeline(&self, cfg: &PipelineConfig) -> Result<PipelineStatus, ClientError> {
        self.put(paths::PIPELINE, cfg).await
    }

    
    pub async fn protocol(&self) -> Result<ProtocolStatus, ClientError> {
        self.get(paths::PROTOCOL).await
    }

    
    pub async fn put_protocol(&self, cfg: &ProtocolConfig) -> Result<ProtocolStatus, ClientError> {
        self.put(paths::PROTOCOL, cfg).await
    }

    
    pub async fn flush_observer(&self, id: &str) -> Result<ObserverFlushResult, ClientError> {
        self.post(&paths::observer_flush(id), &json!({})).await
    }

    
    pub async fn shutdown(&self) -> Result<Value, ClientError> {
        self.post(paths::SHUTDOWN, &json!({})).await
    }

    
    pub async fn sources(&self) -> Result<SourcesList, ClientError> {
        self.get(paths::SOURCES).await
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
        if let Some(src) = source {
            qs.push(format!("source={}", encode_query(src)));
        }
        if mark_seen {
            qs.push("mark_seen=true".into());
        }
        let path = if qs.is_empty() {
            paths::PLUGIN_CATALOG.to_string()
        } else {
            format!("{}?{}", paths::PLUGIN_CATALOG, qs.join("&"))
        };
        self.get(&path).await
    }

    
    pub async fn plugin_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.get(paths::PLUGIN_UPDATES).await
    }

    
    pub async fn sync_plugins(
        &self,
        req: &PluginSyncRequest,
    ) -> Result<PluginSyncResponse, ClientError> {
        self.post(paths::PLUGIN_SYNC, req).await
    }

    
    pub async fn discover(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<DiscoverResponse, ClientError> {
        self.post(
            paths::DISCOVER,
            &json!({"source": source, "mark_seen": mark_seen}),
        )
        .await
    }

    
    pub async fn discover_with_mode(
        &self,
        source: Option<&str>,
        mark_seen: bool,
        cache_mode: CacheMode,
    ) -> Result<DiscoverResponse, ClientError> {
        self.post(
            paths::DISCOVER,
            &json!({"source": source, "mark_seen": mark_seen, "cache_mode": cache_mode}),
        )
        .await
    }

    
    pub async fn check_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({})).await
    }

    
    pub async fn check_updates_with_mode(
        &self,
        cache_mode: CacheMode,
    ) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({"cache_mode": cache_mode}))
            .await
    }

    
    pub async fn storage_stats(&self) -> Result<StorageStats, ClientError> {
        self.get(paths::STORAGE).await
    }

    
    pub async fn clear_cache(&self) -> Result<ClearCacheResult, ClientError> {
        self.post(paths::STORAGE_CLEAR_CACHE, &json!({})).await
    }

    
    pub async fn clear_logs(&self) -> Result<ClearLogsResult, ClientError> {
        self.post(paths::LOGS_CLEAR, &json!({})).await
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

    
    pub async fn peers(&self) -> Result<Vec<PeerInfo>, ClientError> {
        self.get(paths::PEERS).await
    }

    
    pub async fn add_peer(&self, req: &AddPeerRequest) -> Result<PeerInfo, ClientError> {
        self.post(paths::PEERS, req).await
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

    
    pub async fn sync_status(&self) -> Result<SyncStatus, ClientError> {
        self.get(paths::SYNC_STATUS).await
    }

    
    pub async fn put_sync_config(
        &self,
        cfg: &SyncConfigDto,
    ) -> Result<SyncConfigUpdateResponse, ClientError> {
        self.put(paths::SYNC_CONFIG, cfg).await
    }

    
    pub async fn sync_test(&self, req: &SyncTestRequest) -> Result<SyncTestResult, ClientError> {
        self.post(paths::SYNC_TEST, req).await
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

    
    pub async fn sync_import(
        &self,
        snapshot: &SyncGatewaySnapshot,
    ) -> Result<SyncImportResult, ClientError> {
        self.post(paths::SYNC_IMPORT, snapshot).await
    }

    
    pub async fn sync_fetch(&self) -> Result<SyncStatus, ClientError> {
        self.post(paths::SYNC_FETCH, &json!({})).await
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

    
    pub async fn agent_rules(&self) -> Result<AgentRulesDto, ClientError> {
        self.get(paths::AGENT_RULES).await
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

    
    pub async fn agent_policies(&self) -> Result<AgentPoliciesDto, ClientError> {
        self.get(paths::AGENT_POLICIES).await
    }

    
    pub async fn put_agent_policies(
        &self,
        policies: &AgentPoliciesDto,
    ) -> Result<AgentPoliciesDto, ClientError> {
        self.put(paths::AGENT_POLICIES, policies).await
    }

    
    pub async fn remote_skills(&self) -> Result<RemoteSkillsResponse, ClientError> {
        self.get(paths::SKILLS).await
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

    
    pub async fn install_remote_skill(
        &self,
        req: &InstallRemoteSkillRequest,
    ) -> Result<RemoteSkillsResponse, ClientError> {
        self.post(paths::SKILLS_INSTALL, req).await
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
