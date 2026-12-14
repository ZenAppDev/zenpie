//! Shared inline choice pill and per-agent policy persistence helpers for `AI 工具`.

use cpui::Ui;
use zenpie_api::ModelPolicyDto;

use super::{canonical_agent_id, format_context_tokens, with_agents_ui};
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, c_alpha, label, pointer_on_hover, state_layer_hover, weight};

/// Compact rounded choice pill used for inline thinking-effort and context-cap selection.
pub(super) fn inline_choice_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    selected: bool,
    tabular: bool,
) -> bool {
    let hover = state_layer_hover(p, selected);
    let (_, resp) = ui
        .row()
        .min_h(32.0)
        .px(14.0)
        .py(4.0)
        .rounded_full()
        .bg(c(if selected {
            p.primary_container()
        } else {
            p.surface_container_high()
        }))
        .border(
            1.0,
            if selected {
                c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.35 })
            } else {
                c_alpha(p.hairline, 0.7)
            },
        )
        .hover(|s| s.bg(hover))
        .items_center()
        .children_with_response(|ui| {
            let txt = label(
                ui,
                type_scale::SUB,
                if selected {
                    p.accent_text()
                } else {
                    p.text_primary
                },
                text,
            )
            .font_weight(weight(if selected { 600 } else { 500 }));
            if tabular {
                let _ = txt.tabular_nums(true);
            }
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl ShellView {
    pub(super) fn save_agent_context_cap(
        &mut self,
        plugin_id: &str,
        display_name: &str,
        current_model_policy: &ModelPolicyDto,
        cap: Option<u64>,
        synced: bool,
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
        with_agents_ui(|s| {
            s.context_resync_hint_agent = synced.then(|| plugin_id.to_string());
        });
    }

    pub(super) fn apply_agent_policy(&mut self, plugin_id: &str, policy: AgentSyncPolicy) {
        let mut rollback_snapshot: Option<String> = None;
        if let Some(live) = &mut self.live {
            let is_local = live.active_workspace.is_local();
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                let leaving_takeover = row.policy.mode == AgentOwnershipMode::FullTakeover
                    && policy.mode == AgentOwnershipMode::Private;
                if leaving_takeover && is_local {
                    rollback_snapshot = row.last_snapshot.clone();
                }
                row.policy = policy.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy,
            });
            if let Some(snapshot) = rollback_snapshot {
                live.agent_pending_changes.remove(plugin_id);
                let _ = live.tx.send(Command::RollbackAgentSync {
                    plugin_id: plugin_id.to_string(),
                    snapshot,
                });
                live.message = Some("已取消完全接管，正在从备份快照恢复原有配置…".into());
            }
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
