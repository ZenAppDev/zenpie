//! 路由状态、安全域、执行管线、协议槽位、插件索引发现、联邦节点与跨设备同步端点。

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
    /// 查询当前独占路由插件的动态决策窗口、熔断器与会话亲和统计。
    pub async fn router_status(&self) -> Result<RouterStatus, ClientError> {
        self.get(paths::ROUTER_STATUS).await
    }

    /// 列出安全域 Profile。
    pub async fn zone_profiles(&self) -> Result<Vec<ZoneProfile>, ClientError> {
        self.get(paths::ZONE_PROFILES).await
    }

    /// 新建安全域 Profile。
    pub async fn add_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.post(paths::ZONE_PROFILES, profile).await
    }

    /// 修改安全域 Profile（绑定它的全部 API Key 立即按新规则收窄）。
    pub async fn update_zone_profile(
        &self,
        profile: &ZoneProfile,
    ) -> Result<ZoneProfile, ClientError> {
        self.put(&paths::zone_profile(&profile.id), profile).await
    }

    /// 删除安全域 Profile（仍被 API Key 绑定时网关拒绝）。
    pub async fn remove_zone_profile(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::zone_profile(id)).await
    }

    /// 读取中间件与观察者执行管线配置及运行态（10-middleware-and-observer.md）。
    pub async fn pipeline(&self) -> Result<PipelineStatus, ClientError> {
        self.get(paths::PIPELINE).await
    }

    /// 原子更新中间件编排与观察者订阅配置（10-middleware-and-observer.md）。
    pub async fn put_pipeline(&self, cfg: &PipelineConfig) -> Result<PipelineStatus, ClientError> {
        self.put(paths::PIPELINE, cfg).await
    }

    /// 读取独占 `protocol` 协议转换槽位配置与运行态（12-protocol-translation.md）。
    pub async fn protocol(&self) -> Result<ProtocolStatus, ClientError> {
        self.get(paths::PROTOCOL).await
    }

    /// 原子更新协议转换配置（`lossy_mode` / `expose_warning_header` / `max_instances`，12-protocol-translation.md）。
    pub async fn put_protocol(&self, cfg: &ProtocolConfig) -> Result<ProtocolStatus, ClientError> {
        self.put(paths::PROTOCOL, cfg).await
    }

    /// 手动触发指定观察者的 `flush()`（10-middleware-and-observer.md）。
    pub async fn flush_observer(&self, id: &str) -> Result<ObserverFlushResult, ClientError> {
        self.post(&paths::observer_flush(id), &json!({})).await
    }

    /// 请求网关排空退出。
    pub async fn shutdown(&self) -> Result<Value, ClientError> {
        self.post(paths::SHUTDOWN, &json!({})).await
    }

    /// 订阅源清单。
    pub async fn sources(&self) -> Result<SourcesList, ClientError> {
        self.get(paths::SOURCES).await
    }

    /// 添加订阅源。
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

    /// 删除订阅源。
    pub async fn remove_source(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&format!("{}/{id}", paths::SOURCES)).await
    }

    /// 纯本地只读索引目录（零外网请求，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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

    /// 纯本地只读更新比对（基于本地缓存索引，零外网请求，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
    pub async fn plugin_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.get(paths::PLUGIN_UPDATES).await
    }

    /// 显式异步同步插件索引（Fresh TTL + Single-Flight + ETag，09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
    pub async fn sync_plugins(
        &self,
        req: &PluginSyncRequest,
    ) -> Result<PluginSyncResponse, ClientError> {
        self.post(paths::PLUGIN_SYNC, req).await
    }

    /// 刷新索引自发现目录（绝不自动安装）。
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

    /// 按指定缓存模式读取或刷新索引自发现目录（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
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

    /// 检查已安装插件更新。
    pub async fn check_updates(&self) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({})).await
    }

    /// 按指定缓存模式检查已安装插件更新（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
    pub async fn check_updates_with_mode(
        &self,
        cache_mode: CacheMode,
    ) -> Result<Vec<PluginUpdateStatus>, ClientError> {
        self.post(paths::CHECK_UPDATES, &json!({"cache_mode": cache_mode}))
            .await
    }

    /// 查询存储目录与缓存占用统计（09-persistence-and-caching.md 的「目录分工」一节）。
    pub async fn storage_stats(&self) -> Result<StorageStats, ClientError> {
        self.get(paths::STORAGE).await
    }

    /// 清理可重建缓存（仅清空 `cache/`，09-persistence-and-caching.md 的「目录分工」一节）。
    pub async fn clear_cache(&self) -> Result<ClearCacheResult, ClientError> {
        self.post(paths::STORAGE_CLEAR_CACHE, &json!({})).await
    }

    /// 清空网关实时日志缓冲并清理 `logs/` 目录下的历史日志文件（活跃句柄文件原地截断）。
    pub async fn clear_logs(&self) -> Result<ClearLogsResult, ClientError> {
        self.post(paths::LOGS_CLEAR, &json!({})).await
    }

    /// 从索引暂存安装并返回 Stage 0 权限 Diff。
    pub async fn install_preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<PluginUpdateDiff, ClientError> {
        self.post(paths::INSTALL, &json!({"id": id, "source": source}))
            .await
    }

    /// 从无 `registry.json` 的社区单插件仓库直接暂存安装并返回 Stage 0 权限 Diff。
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

    /// 原子切换独占槽位到指定插件（停用同槽位旧插件并激活新插件）。
    pub async fn activate_exclusive(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "activate-exclusive"), &json!({}))
            .await
    }

    /// 列出已关联的对等联邦节点。
    pub async fn peers(&self) -> Result<Vec<PeerInfo>, ClientError> {
        self.get(paths::PEERS).await
    }

    /// 添加一个对等联邦节点（推理 API Key 立即加密落盘）。
    pub async fn add_peer(&self, req: &AddPeerRequest) -> Result<PeerInfo, ClientError> {
        self.post(paths::PEERS, req).await
    }

    /// 更新对等联邦节点配置。
    pub async fn update_peer(
        &self,
        id: &str,
        req: &UpdatePeerRequest,
    ) -> Result<PeerInfo, ClientError> {
        self.put(&paths::peer(id), req).await
    }

    /// 移除对等联邦节点。
    pub async fn remove_peer(&self, id: &str) -> Result<Value, ClientError> {
        self.delete(&paths::peer(id)).await
    }

    /// 立即探活对等联邦节点并刷新对方自有能力目录。
    pub async fn probe_peer(&self, id: &str) -> Result<PeerInfo, ClientError> {
        self.post(&paths::peer_probe(id), &json!({})).await
    }

    /// 暂存已安装网关插件的更新并返回 Stage 0 权限 Diff。
    pub async fn update_preview(&self, id: &str) -> Result<PluginUpdateDiff, ClientError> {
        self.post(&paths::plugin(id, "update/preview"), &json!({}))
            .await
    }

    /// 携带用户确认的联合 SHA-256 应用更新并热重载。
    pub async fn update_apply(
        &self,
        id: &str,
        expected_combined_sha256: &str,
    ) -> Result<ApplyUpdateResult, ClientError> {
        self.update_apply_with_enable(id, expected_combined_sha256, None)
            .await
    }

    /// 确认并应用插件更新或首次安装，可选指定安装后的启用状态 `enable`。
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

    /// 回退插件到上一版本快照。
    pub async fn rollback_plugin(&self, id: &str) -> Result<RollbackResult, ClientError> {
        self.post(&paths::plugin(id, "rollback"), &json!({})).await
    }

    /// 锁定插件版本。
    pub async fn pin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "pin"), &json!({})).await
    }

    /// 解除插件版本锁定。
    pub async fn unpin_plugin(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&paths::plugin(id, "unpin"), &json!({})).await
    }

    /// 读取跨设备同步状态（11-cross-device-sync.md 的「规则」一节）。
    pub async fn sync_status(&self) -> Result<SyncStatus, ClientError> {
        self.get(paths::SYNC_STATUS).await
    }

    /// 更新跨设备同步配置（可同时录入或生成 `SyncKey` 以及保存 GitHub 上传 Token）。
    pub async fn put_sync_config(
        &self,
        cfg: &SyncConfigDto,
    ) -> Result<SyncConfigUpdateResponse, ClientError> {
        self.put(paths::SYNC_CONFIG, cfg).await
    }

    /// 测试远程同步私有仓库与上传 Token 连通性。
    pub async fn sync_test(&self, req: &SyncTestRequest) -> Result<SyncTestResult, ClientError> {
        self.post(paths::SYNC_TEST, req).await
    }

    /// 从网关导出规范 `gateway/*` 快照（单写者边界）。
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

    /// 向网关导入规范 `gateway/*` 快照（单写者边界，由 `zenpie` 原子写盘并用本机 `MasterKey` 重加密凭据）。
    pub async fn sync_import(
        &self,
        snapshot: &SyncGatewaySnapshot,
    ) -> Result<SyncImportResult, ClientError> {
        self.post(paths::SYNC_IMPORT, snapshot).await
    }

    /// 仅执行只读 `git fetch` 并计算三方哈希差异，不修改本地配置。
    pub async fn sync_fetch(&self) -> Result<SyncStatus, ClientError> {
        self.post(paths::SYNC_FETCH, &json!({})).await
    }

    /// 预览或应用无冲突的远端同步变更。
    pub async fn sync_pull(&self, apply: bool) -> Result<SyncPullResult, ClientError> {
        self.post(paths::SYNC_PULL, &SyncPullRequest { apply })
            .await
    }

    /// 规范导出并提交推送本地配置变更（遇远端非快进且修改不同文件时自动无冲突合并）。
    pub async fn sync_push(&self, message: Option<&str>) -> Result<SyncPushResult, ClientError> {
        self.post(
            paths::SYNC_PUSH,
            &SyncPushRequest {
                message: message.map(str::to_string),
            },
        )
        .await
    }

    /// 逐项裁决三方并发冲突。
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

    /// 读取远程实例受管全局指令规则（`<config>/AGENTS.md`）。
    pub async fn agent_rules(&self) -> Result<AgentRulesDto, ClientError> {
        self.get(paths::AGENT_RULES).await
    }

    /// 更新远程实例受管全局指令规则（`<config>/AGENTS.md`）。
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

    /// 读取远程实例 Agent 同步策略集合（`<config>/agent-sync-policies.json`）。
    pub async fn agent_policies(&self) -> Result<AgentPoliciesDto, ClientError> {
        self.get(paths::AGENT_POLICIES).await
    }

    /// 更新远程实例 Agent 同步策略集合（`<config>/agent-sync-policies.json`）。
    pub async fn put_agent_policies(
        &self,
        policies: &AgentPoliciesDto,
    ) -> Result<AgentPoliciesDto, ClientError> {
        self.put(paths::AGENT_POLICIES, policies).await
    }

    /// 列出远程实例受管技能库与分配列表。
    pub async fn remote_skills(&self) -> Result<RemoteSkillsResponse, ClientError> {
        self.get(paths::SKILLS).await
    }

    /// 更新远程实例技能分配矩阵。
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

    /// 推送并安装技能文件包到远程实例 `<data>/skills/local/<id>/`。
    pub async fn install_remote_skill(
        &self,
        req: &InstallRemoteSkillRequest,
    ) -> Result<RemoteSkillsResponse, ClientError> {
        self.post(paths::SKILLS_INSTALL, req).await
    }

    /// 删除远程实例指定技能。
    pub async fn delete_remote_skill(&self, id: &str) -> Result<RemoteSkillsResponse, ClientError> {
        self.delete(&paths::skill(id)).await
    }

    /// 读取远程实例指定技能的 `SKILL.md` 正文（旧版本服务器返回 404 时平滑降级为 `Ok(None)`）。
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
