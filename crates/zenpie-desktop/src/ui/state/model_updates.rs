//! `DesktopModel` Live 模式 `Update` 与 `HubOutcome` 归约器。

use super::{
    DesktopModel, IntakeDraftState, LastAppliedSyncNotice, OAuthFlowStage, OAuthFlowState,
    StoreEvent, SyncDiffSession,
};
use crate::demo::normalize_agent_id;
use crate::session::Update;
use crate::ui::components::StatusTone;

impl DesktopModel {
    // ---------------------------------------------------------------- Live 模式 `Update` 归约

    /// 将后台 `session` 推送的一条 [`Update`] 归约进 [`DesktopModel`]，并返回需派发的语义事件。
    pub(crate) fn apply_update(&mut self, update: Update) -> Vec<StoreEvent> {
        let mut events = Vec::new();
        match update {
            Update::Snapshot(caps, rows, local_agents) => {
                self.capability_plugins = caps;
                self.local_agent_ids = local_agents;
                self.matrix_rows = rows;
                self.seed_missing_synced_baselines();
                self.recompute_pending_assignments();
            }
            Update::Overview(overview) => {
                self.gateway_status = Some(overview.status);
            }
            Update::KeyPools(pools) => {
                self.keypools = pools;
            }
            Update::Providers(descriptors) => {
                self.provider_descriptors = descriptors;
            }
            Update::ProviderCapabilities(caps) => {
                self.provider_capabilities = caps;
            }
            Update::ProviderModels(models) => {
                self.provider_models = models;
                self.provider_models_refreshing = false;
                self.mark_event_lit("models");
            }
            Update::ProviderModelsRefreshing(refreshing) => {
                self.provider_models_refreshing = refreshing;
            }
            Update::McpServers(servers) => {
                self.mcp_servers = servers;
            }
            Update::McpSettings(val) => {
                self.mcp_settings = val;
            }
            Update::McpConfig(cfg) => {
                self.mcp_search = cfg.search.clone();
                self.mcp_config = cfg;
            }
            Update::McpSearch(search) => {
                self.mcp_search = search.clone();
                self.mcp_config.search = search;
            }
            Update::WebSearchPolicy(policy) => {
                if let Some(status) = self.gateway_status.as_mut() {
                    status.web_search_mode = policy.mode;
                }
                self.web_search_policy = policy;
            }
            Update::McpServerTested(result) => {
                let id = result.id.clone();
                self.probing.remove(&format!("mcp:{id}"));
                let toast_msg = if result.ok {
                    format!("{} 连接正常（{}ms）", id, result.latency_ms)
                } else {
                    result
                        .message
                        .clone()
                        .unwrap_or_else(|| format!("{id} 连接失败"))
                };
                let tone = if result.ok {
                    StatusTone::Live
                } else {
                    StatusTone::Err
                };
                self.mcp_test_results.insert(id.clone(), result);
                self.mark_event_lit(format!("mcp:{id}"));
                let toast = self.show_toast(toast_msg, tone);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::RouterSettings(val) => {
                self.router_settings = val;
            }
            Update::RouterConfig(cfg) => {
                self.router_config = cfg;
            }
            Update::ProviderStdSettings(val) => {
                self.provider_std_settings = val;
            }
            Update::ModelPolicy(policy) => {
                self.model_policy = policy;
            }
            Update::DetailedModels(models) => {
                self.detailed_models = models;
            }
            Update::NetworkConfig(cfg) => {
                self.network_config = cfg;
            }
            Update::NetworkTesting(testing) => {
                self.network_testing = testing;
            }
            Update::NetworkTestResult(result) => {
                self.network_testing = false;
                let (msg, tone) = match &result {
                    Ok(ok) => (
                        format!("代理连接正常（HTTP {}，{}ms）", ok.status, ok.latency_ms),
                        StatusTone::Live,
                    ),
                    Err(err) => (format!("代理连接失败：{err}"), StatusTone::Err),
                };
                self.network_test_result = Some(result);
                self.mark_event_lit("network:proxy");
                let toast = self.show_toast(msg, tone);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::LogFiles(files) => {
                self.log_files = files;
            }
            Update::LogTailLoading(loading) => {
                self.log_tail_loading = loading;
            }
            Update::LogTail { file, content } => {
                self.log_tail_loading = false;
                self.log_tail = Some((file, content));
            }
            Update::PluginUiLoading { plugin_id, loading } => {
                let entry = self.plugin_ui_cache.entry(plugin_id).or_default();
                entry.loading = loading;
            }
            Update::PluginUiLoaded {
                plugin_id,
                describe,
                status_view,
                error,
            } => {
                let entry = self.plugin_ui_cache.entry(plugin_id).or_default();
                entry.loading = false;
                entry.describe = describe;
                entry.status_view = status_view;
                entry.error = error;
            }
            Update::InstallInfo(info) => {
                self.install_info = Some(info);
            }
            Update::Peers(peers) => {
                self.probing.retain(|key| !key.starts_with("peer:"));
                self.peers = peers;
            }
            Update::ApiKeys(keys) => {
                self.api_keys = keys;
            }
            Update::AdminKeys(keys) => {
                self.admin_keys = keys;
            }
            Update::ZoneProfiles(profiles) => {
                self.zone_profiles = profiles;
            }
            Update::IssuedKey(banner) => {
                self.issued_key_banner = Some(banner);
            }
            Update::Logs(logs) => {
                self.logs = logs;
            }
            Update::Traces(rows) => {
                let new_routes = self.ingest_live_trace_rows(rows);
                if !new_routes.is_empty() {
                    self.pending_orrery_routes.extend(new_routes.clone());
                    events.push(StoreEvent::RoutesObserved(new_routes));
                }
            }
            Update::ProviderQuotas(quotas) => {
                self.provider_quotas_loading = false;
                let ids: Vec<String> = quotas
                    .entries
                    .iter()
                    .map(|e| e.provider_id.clone())
                    .collect();
                self.provider_quotas = quotas;
                self.mark_event_lit("quotas");
                for id in ids {
                    self.mark_event_lit(format!("quota:{id}"));
                }
            }
            Update::ProviderQuotasLoading(loading) => {
                self.provider_quotas_loading = loading;
            }
            Update::Pipeline(status) => {
                self.pipeline_status = Some(status);
            }
            Update::Protocol(status) => {
                self.protocol_status = status;
            }
            Update::Autostart(enabled) => {
                self.autostart = enabled;
            }
            Update::Ota(snapshot) => {
                self.ota = Some(snapshot);
            }
            Update::QuitApp => {
                self.quit_requested = true;
                events.push(StoreEvent::QuitRequested);
            }
            Update::Saved(row) => {
                self.upsert_matrix_row(row);
                self.recompute_pending_assignments();
            }
            Update::SavedBatch(rows) => {
                for row in rows {
                    self.upsert_matrix_row(row);
                }
                self.recompute_pending_assignments();
            }
            Update::LocalPlugins(snapshot) => {
                self.local_plugins = snapshot;
                self.local_plugins_loaded = true;
            }
            Update::RemoteCatalog(catalog) => {
                self.remote_catalog = catalog;
                self.catalog_syncing = false;
            }
            Update::PluginSources(sources) => {
                self.plugin_sources = sources;
            }
            Update::CatalogSyncing(syncing) => {
                self.catalog_syncing = syncing;
            }
            Update::Storage(stats) => {
                self.storage = Some(stats);
            }
            Update::Sync(status) => {
                self.sync_status = status;
            }
            Update::GeneratedSyncKey(key) => {
                self.generated_sync_key = Some(key);
            }
            Update::DesktopPrefs(prefs) => {
                self.prefs = prefs;
                self.apply_prefs_agent_order();
            }
            Update::Approval(model) => {
                self.invalidate_install_preview();
                self.pending_approval = Some(model);
            }
            Update::InstallPreviewReady { request_id, dialog } => {
                if self.install_preview_loading.is_some()
                    && request_id == self.install_preview_request_id
                {
                    self.install_preview_loading = None;
                    self.pending_approval = Some(dialog);
                }
            }
            Update::InstallPreviewFailed { request_id, error } => {
                if self.install_preview_loading.is_some()
                    && request_id == self.install_preview_request_id
                {
                    self.install_preview_loading = None;
                    self.last_error = Some(error.clone());
                    let toast = self.show_toast(error.clone(), StatusTone::Err);
                    events.push(StoreEvent::ErrorOccurred(error));
                    events.push(StoreEvent::ToastShown(toast));
                }
            }
            Update::AgentAutoSynced {
                agent_id,
                last_snapshot,
            } => {
                self.mark_agent_synced_baseline(&agent_id, last_snapshot);
                self.recompute_pending_assignments();
            }
            Update::RemoteNodeSkillDeleted { node_id, skill_id } => {
                let full_id = crate::matrix::remote_skill_matrix_id(&node_id, &skill_id);
                self.matrix_rows.retain(|r| r.assignment.id != full_id);
                self.capabilities_selected_ids.retain(|s| s != &full_id);
                if self.capabilities_selected_ids.is_empty() {
                    self.capabilities_drawer_open = false;
                }
                self.pending_danger_confirm = None;
            }
            Update::Agents(rows) => {
                self.ingest_live_agents(rows);
            }
            Update::GlobalRules(rules) => {
                if self.synced_global_rules_content.is_empty() && !self.global_rules.exists {
                    self.synced_global_rules_content = rules.content.clone();
                    for agent in &self.agents {
                        self.synced_rules_by_agent
                            .entry(agent.agent_id.clone())
                            .or_insert_with(|| rules.content.clone());
                    }
                }
                self.global_rules = rules;
            }
            Update::AgentPreview { plugin_id, preview } => {
                self.sync_drift_path = None;
                self.receive_agent_preview(&plugin_id, preview);
            }
            Update::AgentSyncDrift {
                plugin_id,
                path,
                message,
            } => {
                self.sync_drift_path = Some(path.clone());
                let (agent_id, agent_name, is_unsync) = match self.find_agent(&plugin_id) {
                    Some(a) => (
                        a.agent_id.clone(),
                        a.name.clone(),
                        self.sync_diff_modal
                            .as_ref()
                            .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
                    ),
                    None => (normalize_agent_id(&plugin_id), plugin_id.clone(), false),
                };
                let modal = self.sync_diff_modal.get_or_insert_with(|| {
                    SyncDiffSession::loading(agent_id, plugin_id, agent_name, is_unsync)
                });
                modal.loading = false;
                modal.applying = false;
                modal.drift_path = Some(path);
                modal.error = Some(message.clone());
                let toast = self.show_toast(message, StatusTone::Warn);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::HubOutcome { tag, done, result } => {
                self.apply_hub_outcome(&tag, done, result, &mut events);
            }
            Update::SyncSnapshotExported(res) => match res {
                Ok(json) => {
                    self.sync_snapshot_export = Some(json);
                    let toast = self.show_toast("已导出跨设备配置快照", StatusTone::Live);
                    events.push(StoreEvent::ToastShown(toast));
                }
                Err(err) => {
                    self.last_error = Some(err.clone());
                    let toast = self.show_toast(format!("导出快照失败：{err}"), StatusTone::Err);
                    events.push(StoreEvent::ErrorOccurred(err));
                    events.push(StoreEvent::ToastShown(toast));
                }
            },
            Update::SyncSnapshotImported(res) => {
                self.sync_snapshot_import_status = Some(res.clone());
                match res {
                    Ok(msg) => {
                        let toast = self.show_toast(msg, StatusTone::Live);
                        events.push(StoreEvent::ToastShown(toast));
                    }
                    Err(err) => {
                        self.last_error = Some(err.clone());
                        let toast =
                            self.show_toast(format!("导入快照失败：{err}"), StatusTone::Err);
                        events.push(StoreEvent::ErrorOccurred(err));
                        events.push(StoreEvent::ToastShown(toast));
                    }
                }
            }
            Update::AgentSynced {
                plugin_id,
                snapshot,
            } => {
                let norm = normalize_agent_id(&plugin_id);
                let agent_name = self
                    .find_agent(&norm)
                    .map_or_else(|| plugin_id.clone(), |a| a.name.clone());
                let was_unsync = self.sync_diff_modal.as_ref().is_some_and(|m| {
                    (m.plugin_id == plugin_id || m.agent_id == norm) && m.is_unsync
                });
                self.mark_agent_synced_baseline(&norm, Some(snapshot.clone()));
                if self
                    .sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id || m.agent_id == norm)
                {
                    self.sync_diff_modal = None;
                }
                self.recompute_pending_assignments();
                if self.dirty_agents_summary().is_empty() {
                    self.synced_global_rules_content = self.global_rules.content.clone();
                }
                self.last_applied_sync = Some(LastAppliedSyncNotice {
                    agent_id: norm.clone(),
                    plugin_id,
                    agent_name: agent_name.clone(),
                    snapshot_id: snapshot.clone(),
                    is_unsync: was_unsync,
                    applied_at_ms: self.now_ms(),
                });
                self.mark_event_lit(format!("agent:{norm}"));
                let toast = self.show_toast(
                    format!("已写入 {agent_name} 配置（快照 {snapshot}）"),
                    StatusTone::Live,
                );
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::ZedCredentials(_) => {}
            Update::SseConnected(connected) => {
                self.sse_connected = connected;
            }
            Update::Notice(message) => {
                let toast = self.show_toast(message, StatusTone::Neutral);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::Error(message) => {
                self.last_error = Some(message.clone());
                if let Some(modal) = self.sync_diff_modal.as_mut()
                    && (modal.loading || modal.applying)
                {
                    modal.loading = false;
                    modal.applying = false;
                    modal.error = Some(message.clone());
                }
                let toast = self.show_toast(message.clone(), StatusTone::Err);
                events.push(StoreEvent::ErrorOccurred(message));
                events.push(StoreEvent::ToastShown(toast));
            }
        }
        events
    }

    pub(in crate::ui) fn apply_hub_outcome(
        &mut self,
        tag: &str,
        done: bool,
        result: Result<crate::hub::Response, String>,
        events: &mut Vec<StoreEvent>,
    ) {
        match result {
            Ok(crate::hub::Response::McpPage(page)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.mcp_search_results = page.items;
                if done {
                    draft.loading = false;
                }
                draft.error = None;
            }
            Ok(crate::hub::Response::McpPreview(preview)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.mcp_preview = Some(preview);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::McpServerSaved(info)) => {
                if let Some(existing) = self.mcp_servers.iter_mut().find(|s| s.id == info.id) {
                    *existing = info.clone();
                } else {
                    self.mcp_servers.push(info.clone());
                }
                self.intake_drawer = None;
                self.newly_added_highlight_id = Some(info.id);
            }
            Ok(crate::hub::Response::ProviderAuthorized(val)) => {
                let flow = self.oauth_flow.get_or_insert_with(OAuthFlowState::default);
                flow.stage = OAuthFlowStage::AwaitingUser;
                flow.verification_uri = val
                    .get("verification_uri")
                    .or_else(|| val.get("url"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.user_code = val
                    .get("user_code")
                    .or_else(|| val.get("code"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.state_token = val
                    .get("auth_id")
                    .or_else(|| val.get("auth-id"))
                    .or_else(|| val.get("state"))
                    .or_else(|| val.get("device_code"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.expires_in_secs = val.get("expires_in").and_then(serde_json::Value::as_u64);
                flow.error = None;
            }
            Ok(crate::hub::Response::SkillsPage(page)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_search_results = page.map(|p| p.data).unwrap_or_default();
                if done {
                    draft.loading = false;
                }
                draft.error = None;
            }
            Ok(crate::hub::Response::SkillsCandidates(repo)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_candidates = Some(repo);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::SkillsReview(review)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_review = Some(review);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::ExternalSkillsScanned(items)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.selected_external_paths = items
                    .iter()
                    .filter(|item| {
                        matches!(item.status, zenpie_agent::ExternalSkillStatus::Unmanaged)
                    })
                    .map(|item| item.primary_path.clone())
                    .collect();
                draft.external_skills = items;
                draft.external_skills_scanned = true;
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::ExternalSkillsAdopted(results)) => {
                let first_id = results.first().map(|r| r.id.clone());
                self.intake_drawer = None;
                if let Some(id) = first_id {
                    self.newly_added_highlight_id = Some(id);
                }
            }
            Ok(crate::hub::Response::Added(message)) => {
                if tag.starts_with("oauth")
                    && let Some(flow) = self.oauth_flow.as_mut()
                {
                    flow.stage = OAuthFlowStage::Succeeded;
                    flow.error = None;
                }
                if tag.starts_with("provider_std") {
                    let saved_id = self
                        .custom_provider_drawer
                        .as_ref()
                        .map(|d| d.id.trim().to_string())
                        .filter(|s| !s.is_empty());
                    self.custom_provider_drawer = None;
                    if saved_id.is_some() {
                        self.newly_added_highlight_id = saved_id;
                    }
                }
                if tag.starts_with("mcp") || tag.starts_with("skill") || tag.starts_with("intake") {
                    let highlight_id = self
                        .intake_drawer
                        .as_ref()
                        .and_then(|d| {
                            d.skill_review
                                .as_ref()
                                .map(|r| r.name().to_owned())
                                .or_else(|| d.mcp_preview.as_ref().map(|p| p.listing.name.clone()))
                        })
                        .or_else(|| {
                            message
                                .strip_suffix(" 已加入本机技能库")
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        });
                    self.intake_drawer = None;
                    if highlight_id.is_some() {
                        self.newly_added_highlight_id = highlight_id;
                    }
                }
            }
            Err(err) => {
                if tag.starts_with("oauth")
                    && let Some(flow) = self.oauth_flow.as_mut()
                {
                    flow.stage = OAuthFlowStage::Failed;
                    flow.error = Some(err.clone());
                } else if tag.starts_with("provider_std")
                    && let Some(draft) = self.custom_provider_drawer.as_mut()
                {
                    draft.saving = false;
                    draft.error = Some(err.clone());
                } else if (tag.starts_with("mcp")
                    || tag.starts_with("skill")
                    || tag.starts_with("intake"))
                    && let Some(draft) = self.intake_drawer.as_mut()
                {
                    draft.loading = false;
                    draft.error = Some(err.clone());
                }
                self.last_error = Some(err.clone());
                let toast = self.show_toast(err.clone(), StatusTone::Err);
                events.push(StoreEvent::ErrorOccurred(err));
                events.push(StoreEvent::ToastShown(toast));
            }
        }
    }
}
