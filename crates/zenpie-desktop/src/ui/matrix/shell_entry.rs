//! `ShellView::live_matrix` 入口路由、AI 工具列构建与缺失核心组件引导卡片。

use std::collections::BTreeSet;

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;

use super::{
    AgentColumnSpec, MatrixWorkbenchView, WorkbenchProps, friendly_tool_label,
    short_tool_column_label,
};
use crate::agent_sync::AgentOwnershipMode;
use crate::matrix::{Capability, MatrixRow, canonical_agent_id};
use crate::session::{Command, LiveAgentRow};
use crate::shell::{CapabilityPlugin, PageId, PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{c, empty_state_card, text};
use crate::ui::state::{ExternalSkillsState, LiveMatrix, row_key};

fn slot_for_plugin_in_live(
    capabilities: &[CapabilityPlugin],
    live: &LiveMatrix,
    plugin_id: &str,
) -> Option<Capability> {
    if let Some(entry) = capabilities.iter().find(|e| e.plugin_id == plugin_id) {
        return match entry.slot.as_str() {
            "mcp" => Some(Capability::Mcp),
            "skills" => Some(Capability::Skills),
            _ => None,
        };
    }
    if let Some(snap) = &live.local_plugins
        && let Some(row) = snap.installed.iter().find(|r| r.id == plugin_id)
    {
        if row.slots.iter().any(|s| s == "mcp") {
            return Some(Capability::Mcp);
        }
        if row.slots.iter().any(|s| s == "skills") {
            return Some(Capability::Skills);
        }
    }
    live.rows
        .iter()
        .find(|r| r.plugin_id == plugin_id)
        .map(|r| r.capability)
}

fn build_agent_columns(
    capability: Capability,
    agents: &[String],
    agent_rows: &[LiveAgentRow],
    rows: &[MatrixRow],
) -> Vec<AgentColumnSpec> {
    let mut out: Vec<AgentColumnSpec> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    if !agent_rows.is_empty() {
        for ar in agent_rows.iter().filter(|r| r.active && r.detected) {
            let norm = canonical_agent_id(&ar.plugin_id);
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            let incompatible_reason = if ar.policy.mode == AgentOwnershipMode::Private {
                Some(format!(
                    "{} 当前设为「仅保留本地」，请在「AI 工具」页切换为「合并同步」",
                    friendly_tool_label(&norm)
                ))
            } else if capability == Capability::Mcp && !ar.policy.sync_mcp {
                Some(format!(
                    "{} 已关闭 MCP 同步，请在「AI 工具」页开启 MCP 同步开关",
                    friendly_tool_label(&norm)
                ))
            } else if capability == Capability::Skills && !ar.policy.sync_skills {
                Some(format!(
                    "{} 已关闭技能同步，请在「AI 工具」页开启技能同步开关",
                    friendly_tool_label(&norm)
                ))
            } else {
                None
            };
            out.push(AgentColumnSpec {
                label: friendly_tool_label(&norm),
                short_label: short_tool_column_label(&norm),
                id: norm,
                stale_uninstalled: false,
                incompatible_reason,
            });
        }
    } else {
        for raw in agents {
            let norm = canonical_agent_id(raw);
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            out.push(AgentColumnSpec {
                label: friendly_tool_label(&norm),
                short_label: short_tool_column_label(&norm),
                id: norm,
                stale_uninstalled: false,
                incompatible_reason: None,
            });
        }
    }

    for row in rows {
        if let zenpie_decl::Targets::Specific { agents: assigned } = &row.assignment.targets {
            for raw in assigned {
                let norm = canonical_agent_id(raw);
                if norm.is_empty() || !seen.insert(norm.clone()) {
                    continue;
                }
                out.push(AgentColumnSpec {
                    label: format!("{}（未安装）", friendly_tool_label(&norm)),
                    short_label: short_tool_column_label(&norm),
                    id: norm,
                    stale_uninstalled: true,
                    incompatible_reason: None,
                });
            }
        }
    }
    out
}

impl ShellView {
    pub(in crate::ui) fn matrix_search_query(&self, cap: Capability) -> String {
        let store = self.matrix_search.borrow();
        match cap {
            Capability::Mcp => store.mcp_query.clone(),
            Capability::Skills => store.skills_query.clone(),
        }
    }

    /// Live `MCP 服务` / `技能库` workbench (and `zenpie-decl 1.1` 3rd-party capability fallback).
    pub(in crate::ui) fn live_matrix(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let capability =
            slot_for_plugin_in_live(&self.capabilities, live, plugin).or(match &self.page {
                PageId::Mcp => Some(Capability::Mcp),
                PageId::Skills => Some(Capability::Skills),
                _ => None,
            });

        if capability.is_none() && !live.rows.iter().any(|r| r.plugin_id == plugin) {
            return self.live_third_party_capability(live, plugin, cx);
        }

        let Some(cap) = capability else {
            return self.live_third_party_capability(live, plugin, cx);
        };

        let active_slot_plugin = self
            .capabilities
            .iter()
            .find(|entry| entry.slot == cap.slot())
            .map(|entry| entry.plugin_id.as_str())
            .or_else(|| {
                live.local_plugins.as_ref().and_then(|snap| {
                    snap.installed
                        .iter()
                        .find(|r| r.enabled && r.active && r.slots.iter().any(|s| s == cap.slot()))
                        .map(|r| r.id.as_str())
                })
            });
        let plugin_id = active_slot_plugin.unwrap_or(plugin);
        let hub_active = match cap {
            Capability::Mcp => live.mcp_enabled || active_slot_plugin.is_some(),
            Capability::Skills => live.skills_enabled || active_slot_plugin.is_some(),
        };

        if !hub_active {
            let is_skills = cap == Capability::Skills;
            let cta_sel = match cap {
                Capability::Mcp => "install-mcp-hub-cta",
                Capability::Skills => "install-skills-hub-cta",
            };
            let install_cta = div().debug_selector(move || cta_sel.to_string()).child(
                Button::new(cta_sel)
                    .label("前往插件管理安装")
                    .icon(IconName::Plus)
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &this.live {
                            let _ = live.tx.send(Command::SyncPlugins {
                                force: false,
                                mark_seen: false,
                            });
                        }
                        this.open_plugins(PluginSection::Marketplace, PluginCategory::Core, cx);
                    })),
            );

            return div()
                .debug_selector(|| "matrix-missing-core-module".to_string())
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .px(px(24.))
                        .py(px(16.))
                        .border_b_1()
                        .border_color(c(p.hairline))
                        .child(text(type_scale::H1, p.text_primary, cap.page_title())),
                )
                .child(
                    self.padded().child(empty_state_card(
                        p,
                        if is_skills {
                            IconName::BookOpen
                        } else {
                            IconName::Network
                        },
                        if is_skills {
                            "尚未启用技能库核心组件"
                        } else {
                            "尚未启用 MCP 工具核心组件"
                        },
                        if is_skills {
                            "在「插件管理 · 插件市场」一键安装官方「技能库（skills-hub）」核心组件后，即可浏览精选技能黄页并按需分配给各款 AI 工具。"
                        } else {
                            "在「插件管理 · 插件市场」一键安装官方「MCP 工具与联网搜索（mcp-hub）」核心组件后，即可浏览在线黄页、接入远程 MCP 服务并开启内置网页搜索。"
                        },
                        Some(install_cta.into_any_element()),
                    )),
                )
                .into_any_element();
        }

        let effective_rows: Vec<MatrixRow> = live
            .rows
            .iter()
            .filter(|r| r.plugin_id == plugin_id)
            .map(|r| {
                if live.is_dirty(r) {
                    live.drafts.get(&row_key(r)).unwrap_or(r).clone()
                } else {
                    r.clone()
                }
            })
            .collect();
        let agent_columns =
            build_agent_columns(cap, &live.agents, &live.agent_rows, &effective_rows);

        let (external_skills, external_skills_loading) = cx
            .try_global::<ExternalSkillsState>()
            .map(|s| (s.external_skills.clone(), s.external_skills_loading))
            .unwrap_or_default();

        let props = WorkbenchProps {
            palette: *p,
            reduce_motion: self.reduce_motion(),
            hide_accounts: self.hide_accounts(),
            workspace_is_local: live.active_workspace.is_local(),
            capability: cap,
            plugin_id: plugin_id.to_string(),
            tx: live.tx.clone(),
            rows: effective_rows,
            agent_columns,
            raw_agents: live.agents.clone(),
            mcp_servers: live.mcp_servers.clone(),
            mcp_settings: live.mcp_settings.clone(),
            mcp_test_results: live.mcp_test_results.clone(),
            keypools: live.keypools.clone(),
            peers: live.peers.clone(),
            skills_checked: live.skills_checked.clone(),
            external_skills,
            external_skills_loading,
            current_entry_id: live.current(plugin_id).map(|r| r.assignment.id.clone()),
            live_status: live.status,
            live_message: live.message.clone(),
        };

        let workbench = {
            let existing = self.matrix_search.borrow().workbench.clone();
            if let Some(wb) = existing {
                wb
            } else {
                let shell_weak = cx.entity().downgrade();
                let init_mcp_q = self.matrix_search_query(Capability::Mcp);
                let init_sk_q = self.matrix_search_query(Capability::Skills);
                let created =
                    cx.new(|_| MatrixWorkbenchView::new(shell_weak, init_mcp_q, init_sk_q));
                self.matrix_search.borrow_mut().workbench = Some(created.clone());
                created
            }
        };
        workbench.update(cx, |view, cx| view.sync(props, cx));
        workbench.into_any_element()
    }
}
