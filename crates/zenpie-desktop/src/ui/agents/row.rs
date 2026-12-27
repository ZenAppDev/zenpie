use crate::ui::components::filter_chip;
use cpui::Ui;
use desktop_model::tokens::Palette;

pub fn inline_choice_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    selected: bool,
    _tabular: bool,
) -> bool {
    filter_chip(ui, p, text, selected).clicked()
}

use zenpie_api::ModelPolicyDto;

use super::{canonical_agent_id, format_context_tokens};
use crate::ui::ShellView;
use desktop_model::agent_sync::AgentSyncPolicy;
use desktop_model::session::Command;

impl ShellView {
    pub(super) fn save_agent_context_cap(
        &mut self,
        plugin_id: &str,
        display_name: &str,
        current_model_policy: &ModelPolicyDto,
        cap: Option<u64>,
    ) {
        let agent_id = canonical_agent_id(plugin_id);
        let mut next_mp = current_model_policy.clone();
        match cap {
            Some(tokens) => {
                next_mp
                    .per_agent_max_context_tokens
                    .insert(agent_id, tokens);
            }
            None => {
                next_mp.per_agent_max_context_tokens.remove(&agent_id);
            }
        }
        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
            let cap_label = cap
                .map(format_context_tokens)
                .unwrap_or_else(|| "跟随全局".to_string());
            let msg = format!("已将 {display_name} 上下文上限设为 {cap_label}");
            live.message = Some(msg.clone());
            self.push_toast(msg, false);
        }
    }

    pub(super) fn apply_agent_policy(&mut self, plugin_id: &str, policy: AgentSyncPolicy) {
        if let Some(live) = &mut self.live {
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = policy.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy,
            });
        }
    }

    pub(super) fn save_agent_reasoning_effort(
        &mut self,
        plugin_id: &str,
        agent_id: &str,
        current_policy: &AgentSyncPolicy,
        current_model_policy: &ModelPolicyDto,
        effort: Option<String>,
    ) {
        let mut next_mp = current_model_policy.clone();
        match effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                next_mp
                    .per_agent_reasoning_effort
                    .insert(agent_id.to_string(), val.to_string());
            }
            None => {
                next_mp.per_agent_reasoning_effort.remove(agent_id);
            }
        }
        let mut next_agent_pol = current_policy.clone();
        next_agent_pol.reasoning_effort = effort
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = next_agent_pol.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy: next_agent_pol,
            });
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
        }
    }
}
