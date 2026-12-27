use super::attribution::open_agent_attribution_sheet_state;
use super::model_list::open_agent_model_list_sheet_state;
use super::sheets::open_agent_model_sheet_state;
use super::tier_models::open_agent_tier_sheet_state;
use super::{AgentUiAction, format_context_tokens, with_agents_ui};
use crate::ui::ShellView;
use crate::ui::models::route_catalog::normalize_policy_dto;
use crate::ui::state::row_key;
use desktop_model::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use desktop_model::plugins::PluginHost;
use desktop_model::session::Command;
use desktop_model::shell::{PageId, PluginCategory, PluginSection};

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
            AgentUiAction::CloseDetail => {
                with_agents_ui(|s| s.modal_agent = None);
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
                    live.message = Some("正在启用 AI 工具接入…".into());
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
            AgentUiAction::OpenModelListSheet {
                plugin_id,
                agent_name,
                policy,
                gateway_default,
                entries,
            } => {
                open_agent_model_list_sheet_state(
                    plugin_id,
                    agent_name,
                    policy,
                    gateway_default,
                    entries,
                );
            }
            AgentUiAction::ApplyModelList { plugin_id, policy } => {
                self.apply_agent_policy(&plugin_id, policy);
            }
            AgentUiAction::OpenTierSheet {
                plugin_id,
                agent_name,
                policy,
                entries,
            } => {
                open_agent_tier_sheet_state(plugin_id, agent_name, policy, entries);
            }
            AgentUiAction::OpenAttributionSheet {
                plugin_id,
                agent_name,
                policy,
            } => {
                open_agent_attribution_sheet_state(plugin_id, agent_name, policy);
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
                                if r.capabilities.supports_model_sync() {
                                    next.sync_models = sync_models;
                                }
                                if r.capabilities.supports_mcp {
                                    next.sync_mcp = sync_mcp;
                                }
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
                    self.push_toast(format!("已把这套设置应用到 {count} 个 AI 工具"), false);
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
            AgentUiAction::RollbackSync {
                plugin_id,
                snapshot,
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
                }
            }
            AgentUiAction::CopyLaunchCommand { plugin_id } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::CopyAgentLaunchCmd { plugin_id });
                }
            }
        }
    }
}

pub use desktop_model::viewmodels::agents_sync_diff::{
    agent_sync_fingerprint, resolve_agent_has_pending_changes,
};
