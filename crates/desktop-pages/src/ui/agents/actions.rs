use std::hash::{Hash, Hasher};

use super::sheets::{clear_agent_sheet_states, open_agent_model_sheet_state};
use super::{AgentUiAction, canonical_agent_id, format_context_tokens, with_agents_ui};
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::plugins::PluginHost;
use crate::session::{Command, LiveAgentRow};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::models::route_catalog::normalize_policy_dto;
use crate::ui::state::{LiveMatrix, row_key};

impl ShellView {
    pub(super) fn handle_agent_action(&mut self, action: AgentUiAction) {
        match action {
            AgentUiAction::Redetect => {
                with_agents_ui(|s| s.pending_probed.clear());
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.clear();
                    let _ = live.tx.send(Command::RedetectAgents);
                    live.message = Some("正在重新检测本机 AI 工具…".into());
                }
            }
            AgentUiAction::GotoDefaults => {
                self.goto(PageId::AgentDefaults);
            }
            AgentUiAction::GotoTools => {
                self.goto(PageId::Agents);
            }
            AgentUiAction::OpenPluginsMarketplace => {
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Agent);
            }
            AgentUiAction::OpenCorePlugins => {
                self.open_plugins(PluginSection::Installed, PluginCategory::Core);
            }
            AgentUiAction::EnablePlugin(pid) => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SetPluginEnabled {
                        id: pid,
                        host: PluginHost::Local,
                        enabled: true,
                    });
                    live.message = Some("正在启用工具接入…".into());
                }
            }
            AgentUiAction::OpenModelSheet {
                plugin_id,
                agent_name,
                policy,
                model_policy,
                gateway_default,
                entries,
            } => {
                open_agent_model_sheet_state(
                    plugin_id,
                    agent_name,
                    policy,
                    model_policy,
                    gateway_default,
                    entries,
                );
                if let Some(live) = &mut self.live {
                    live.agent_preview = None;
                }
            }
            AgentUiAction::SaveEffort {
                plugin_id,
                agent_id,
                current_policy,
                current_model_policy,
                effort,
            } => {
                self.save_agent_reasoning_effort(
                    &plugin_id,
                    &agent_id,
                    &current_policy,
                    &current_model_policy,
                    effort,
                );
            }
            AgentUiAction::SaveContextCap {
                plugin_id,
                display_name,
                current_model_policy,
                cap,
            } => {
                self.save_agent_context_cap(&plugin_id, &display_name, &current_model_policy, cap);
            }
            AgentUiAction::SaveGlobalContextCap {
                current_model_policy,
                cap,
            } => {
                let mut next = current_model_policy;
                next.global_max_context_tokens = cap;
                let normalized = normalize_policy_dto(&next);
                if let Some(live) = &mut self.live {
                    live.model_policy = normalized.clone();
                    let _ = live.tx.send(Command::SaveModelPolicy(normalized));
                }
                let toast = match cap {
                    Some(v) => format!("已更新全局上下文上限为 {}", format_context_tokens(v)),
                    None => "已取消全局上下文上限限制".to_string(),
                };
                self.push_toast(toast, false);
            }
            AgentUiAction::SetWebSearchMode(mode) => {
                if let Some(live) = &mut self.live {
                    live.web_search_policy.mode = mode;
                    let _ = live.tx.send(Command::SetWebSearchMode(mode));
                }
            }
            AgentUiAction::ApplyPolicy { plugin_id, policy } => {
                self.apply_agent_policy(&plugin_id, policy);
            }
            AgentUiAction::ApplyModelChoice {
                plugin_id,
                policy,
                model_policy,
            } => {
                self.apply_agent_policy(&plugin_id, policy);
                if let Some(next_mp) = model_policy
                    && let Some(live) = &mut self.live
                {
                    live.model_policy = next_mp.clone();
                    let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
                }
            }
            AgentUiAction::SaveMatrixRows(batch) => {
                if batch.is_empty() {
                    return;
                }
                if let Some(live) = &mut self.live {
                    for updated in &batch {
                        let rk = row_key(updated);
                        live.drafts.remove(&rk);
                        if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == rk) {
                            *saved = updated.clone();
                        }
                    }
                    if batch.len() == 1 {
                        let _ = live.tx.send(Command::SaveMatrix(batch[0].clone()));
                    } else {
                        let _ = live.tx.send(Command::SaveMatrixBatch(batch));
                    }
                }
            }
            AgentUiAction::ApplyGlobalDefaults {
                mode,
                sync_models,
                sync_mcp,
                sync_skills,
                sync_rules,
            } => {
                let updates: Vec<(String, AgentSyncPolicy)> = self
                    .live
                    .as_ref()
                    .map(|l| {
                        l.agent_rows
                            .iter()
                            .filter(|r| r.active && r.detected)
                            .map(|r| {
                                let mut next = r.policy.clone();
                                if next.mode != AgentOwnershipMode::Private {
                                    next.mode = mode;
                                }
                                next.sync_models = sync_models;
                                next.sync_mcp = sync_mcp;
                                next.sync_skills = sync_skills;
                                if r.rules_support.global_path.is_some() {
                                    next.sync_rules = sync_rules;
                                }
                                (r.plugin_id.clone(), next)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let count = updates.len();
                let draft_mode = match mode {
                    AgentOwnershipMode::FullTakeover => AgentOwnershipMode::FullTakeover,
                    _ => AgentOwnershipMode::Merge,
                };
                with_agents_ui(|s| {
                    for (pid, pol) in &updates {
                        if pol.mode == AgentOwnershipMode::Private {
                            s.draft_takeover_modes.insert(pid.clone(), draft_mode);
                        }
                    }
                });
                for (pid, pol) in updates {
                    self.apply_agent_policy(&pid, pol);
                }
                if count > 0 {
                    self.push_toast(format!("已将默认接入策略应用到 {count} 个 AI 工具"), false);
                }
            }
            AgentUiAction::PlanSync { plugin_id, policy } => {
                clear_agent_sheet_states();
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentSync { plugin_id, policy });
                    live.message = Some("正在生成变更预览…".into());
                }
            }
            AgentUiAction::SwitchPreviewMode { plugin_id, mode } => {
                let effective = match mode {
                    AgentOwnershipMode::FullTakeover => AgentOwnershipMode::FullTakeover,
                    _ => AgentOwnershipMode::Merge,
                };
                with_agents_ui(|s| {
                    s.draft_takeover_modes.insert(plugin_id.clone(), effective);
                });
                if let Some(live) = &mut self.live
                    && let Some(st) = live
                        .agent_preview
                        .as_mut()
                        .filter(|st| st.plugin_id == plugin_id)
                {
                    let next_policy = match &mut st.intent {
                        crate::session::AgentPreviewIntent::StartTakeover { policy }
                        | crate::session::AgentPreviewIntent::SyncUpdate { policy } => {
                            policy.mode = effective;
                            Some(policy.clone())
                        }
                        crate::session::AgentPreviewIntent::StopTakeover => None,
                    };
                    if let Some(policy) = next_policy {
                        st.reloading = true;
                        let _ = live.tx.send(Command::PlanAgentSync { plugin_id, policy });
                    }
                }
            }
            AgentUiAction::ProbePending {
                plugin_id,
                policy,
                fingerprint,
            } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::ProbeAgentPending {
                        plugin_id,
                        policy,
                        fingerprint,
                    });
                }
            }
            AgentUiAction::PlanUnsync { plugin_id } => {
                clear_agent_sheet_states();
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentUnsync { plugin_id });
                    live.message = Some("正在生成停止接管预览…".into());
                }
            }
            AgentUiAction::ApplySync { plugin_id } => {
                with_agents_ui(|s| {
                    s.pending_probed.remove(&plugin_id);
                });
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.remove(&plugin_id);
                    if let Some(st) = live
                        .agent_preview
                        .as_ref()
                        .filter(|st| st.plugin_id == plugin_id)
                    {
                        let _ = live.tx.send(Command::ApplyAgentSync {
                            plugin_id,
                            preview: (*st.preview).clone(),
                            intent: st.intent.clone(),
                        });
                    }
                }
            }
            AgentUiAction::TogglePreviewSkill(key) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                {
                    st.toggle_skill(&key);
                }
            }
            AgentUiAction::SetAllPreviewSkillsExpanded(expanded) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                {
                    st.set_all_skills_expanded(expanded);
                }
            }
            AgentUiAction::TogglePreviewSkillFile(path) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                    && let Some((digest, change)) = st.toggle_skill_file(&path)
                {
                    let _ = live
                        .tx
                        .send(Command::LoadAgentPreviewFileDiff { digest, change });
                }
            }
            AgentUiAction::RetryPreviewFileDiff(path) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                    && let Some((digest, change)) = st.retry_file_diff(&path)
                {
                    let _ = live
                        .tx
                        .send(Command::LoadAgentPreviewFileDiff { digest, change });
                }
            }
            AgentUiAction::RequestPreviewConfigDiff(path) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                    && let Some((digest, change)) = st.request_config_file_diff(&path)
                {
                    let _ = live
                        .tx
                        .send(Command::LoadAgentPreviewFileDiff { digest, change });
                }
            }
            AgentUiAction::TogglePreviewFullDiff(path) => {
                if let Some(live) = &mut self.live
                    && let Some(st) = &mut live.agent_preview
                {
                    st.toggle_full_diff(&path);
                }
            }
            AgentUiAction::RollbackSync {
                plugin_id,
                snapshot,
                close_preview,
            } => {
                with_agents_ui(|s| {
                    s.pending_probed.remove(&plugin_id);
                });
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.remove(&plugin_id);
                    let _ = live.tx.send(Command::RollbackAgentSync {
                        plugin_id,
                        snapshot,
                    });
                    if close_preview {
                        live.agent_preview = None;
                    }
                }
            }
            AgentUiAction::CopyLaunchCommand {
                plugin_id,
                effective_model,
            } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::CopyAgentLaunchCmd {
                        plugin_id,
                        effective_model,
                    });
                }
            }
            AgentUiAction::ClosePreview => {
                if let Some(live) = &mut self.live {
                    live.agent_preview = None;
                }
            }
        }
    }
}

pub(super) fn agent_sync_fingerprint(live: &LiveMatrix, row: &LiveAgentRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let aid = canonical_agent_id(&row.plugin_id);

    row.plugin_id.hash(&mut h);
    row.active.hash(&mut h);
    row.detected.hash(&mut h);
    row.last_snapshot.hash(&mut h);

    match row.policy.mode {
        AgentOwnershipMode::Private => 0u8,
        AgentOwnershipMode::Merge => 1u8,
        AgentOwnershipMode::FullTakeover => 2u8,
    }
    .hash(&mut h);
    row.policy.default_model.hash(&mut h);
    row.policy.reasoning_effort.hash(&mut h);
    row.policy.sync_models.hash(&mut h);
    row.policy.sync_mcp.hash(&mut h);
    row.policy.sync_skills.hash(&mut h);
    row.policy.sync_rules.hash(&mut h);

    row.private_state.has_private_rules.hash(&mut h);
    row.private_state.has_managed_rules.hash(&mut h);
    row.private_state.private_mcp_names.hash(&mut h);
    row.private_state.private_skill_names.hash(&mut h);
    row.private_state.managed_skill_names.hash(&mut h);
    if let Some(launch) = &row.launch_status {
        launch.launcher_active.hash(&mut h);
        launch.capability_granted.hash(&mut h);
        launch.has_api_key.hash(&mut h);
        launch.installed_profiles.hash(&mut h);
        launch.drifted_profiles.hash(&mut h);
    }

    live.model_policy.global_max_context_tokens.hash(&mut h);
    live.model_policy
        .per_agent_max_context_tokens
        .get(&aid)
        .hash(&mut h);
    live.model_policy
        .per_agent_reasoning_effort
        .get(&aid)
        .hash(&mut h);

    live.global_rules.exists.hash(&mut h);
    live.global_rules.bytes.hash(&mut h);
    live.global_rules.content.hash(&mut h);

    for base in &live.rows {
        let eff = live.drafts.get(&row_key(base)).unwrap_or(base);
        eff.plugin_id.hash(&mut h);
        eff.assignment.id.hash(&mut h);
        eff.assignment.enabled.hash(&mut h);
        match &eff.assignment.targets {
            zenpie_decl::Targets::Global => 0u8.hash(&mut h),
            zenpie_decl::Targets::Specific { agents } => {
                1u8.hash(&mut h);
                agents.hash(&mut h);
            }
            _ => 2u8.hash(&mut h),
        }
    }
    for srv in &live.mcp_servers {
        srv.id.hash(&mut h);
        srv.url.hash(&mut h);
        srv.command.hash(&mut h);
        srv.args.hash(&mut h);
        srv.label.hash(&mut h);
        srv.auth_pool.hash(&mut h);
    }
    live.detailed_models.len().hash(&mut h);
    for m in &live.detailed_models {
        m.id.hash(&mut h);
        m.owned_by.hash(&mut h);
        m.reasoning_efforts.hash(&mut h);
    }
    live.provider_models.updated_at.hash(&mut h);
    if let Ok(router_json) = serde_json::to_string(&live.router_settings) {
        router_json.hash(&mut h);
    }

    h.finish()
}

pub(super) fn resolve_agent_has_pending_changes(live: &LiveMatrix, row: &LiveAgentRow) -> bool {
    if row.policy.mode == AgentOwnershipMode::Private {
        return false;
    }
    if let Some(&(_, has_changes)) = live.agent_pending_changes.get(&row.plugin_id) {
        return has_changes;
    }

    let sel_synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();
    !sel_synced
}
