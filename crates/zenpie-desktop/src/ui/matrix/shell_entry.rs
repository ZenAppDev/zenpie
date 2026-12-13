//! `ShellView::live_matrix` 入口路由、AI 工具列构建与缺失核心组件引导卡片。

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;

use super::{AgentColumnSpec, MatrixSideEffect, WorkbenchProps};
use crate::agent_labels::snapshot_registry;
use crate::agent_sync::AgentOwnershipMode;
use crate::matrix::{Capability, MatrixRow, canonical_agent_id};
use crate::session::{Command, LiveAgentRow};
use crate::shell::{CapabilityPlugin, PageId, PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{empty_state_card, hairline_h, label, padded_page, tonal_section};
use crate::ui::state::{LiveMatrix, row_key};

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

pub(super) fn build_agent_columns(
    capability: Capability,
    agents: &[String],
    agent_rows: &[LiveAgentRow],
    rows: &[MatrixRow],
) -> Vec<AgentColumnSpec> {
    let mut registry = snapshot_registry();
    registry.register_live_agent_rows(agent_rows);

    let mut out: Vec<AgentColumnSpec> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    if !agent_rows.is_empty() {
        for ar in agent_rows.iter().filter(|r| r.active && r.detected) {
            let norm = canonical_agent_id(&ar.plugin_id);
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            let display = registry.resolve_label_with_fallback(&ar.plugin_id, &ar.name);
            let short = registry.resolve_short_label_with_fallback(&ar.plugin_id, &ar.name);
            let incompatible_reason = if ar.policy.mode == AgentOwnershipMode::Private {
                Some(format!(
                    "{display} 当前设为「仅保留本地」，请在「AI 工具」页切换为「合并同步」"
                ))
            } else if capability == Capability::Mcp && !ar.policy.sync_mcp {
                Some(format!(
                    "{display} 已关闭 MCPs 同步，请在「AI 工具」页开启 MCPs 同步开关"
                ))
            } else if capability == Capability::Skills && !ar.policy.sync_skills {
                Some(format!(
                    "{display} 已关闭技能同步，请在「AI 工具」页开启技能同步开关"
                ))
            } else {
                None
            };
            out.push(AgentColumnSpec {
                label: display,
                short_label: short,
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
                label: registry.resolve_label(&norm),
                short_label: registry.resolve_short_label(&norm),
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
                    label: format!("{}（未安装）", registry.resolve_label(&norm)),
                    short_label: registry.resolve_short_label(&norm),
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
    /// Live `MCP 服务` / `技能库` workbench (and `zenpie-decl 1.1` 3rd-party capability fallback).
    pub(in crate::ui) fn live_matrix(&mut self, ui: &mut Ui<'_>, plugin: &str) {
        let p = *self.palette();
        let Some(live) = self.live.as_ref() else {
            padded_page(ui).children(|ui| {
                tonal_section(ui, &p).p(20.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        };

        let capability =
            slot_for_plugin_in_live(&self.capabilities, live, plugin).or(match &self.page {
                PageId::Mcp => Some(Capability::Mcp),
                PageId::Skills => Some(Capability::Skills),
                _ => None,
            });

        if capability.is_none() && !live.rows.iter().any(|r| r.plugin_id == plugin) {
            self.live_third_party_capability(ui, plugin);
            return;
        }

        let Some(cap) = capability else {
            self.live_third_party_capability(ui, plugin);
            return;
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
        let plugin_id = active_slot_plugin.unwrap_or(plugin).to_string();
        let hub_active = match cap {
            Capability::Mcp => live.mcp_enabled || active_slot_plugin.is_some(),
            Capability::Skills => live.skills_enabled || active_slot_plugin.is_some(),
        };

        if !hub_active {
            let is_skills = cap == Capability::Skills;
            let mut open_marketplace = false;
            self.matrix_search.workbench.close_paste_sheet(ui);
            if !is_skills {
                self.matrix_search.workbench.close_mcp_sources_drawer();
                self.models_ui.key_sheets.close_mcp_edit(ui);
            }
            ui.column().fill().children(|ui| {
                ui.row().w_fill().px(24.0).py(16.0).children(|ui| {
                    label(ui, type_scale::H1, p.text_primary, cap.page_title());
                });
                hairline_h(ui, &p);
                padded_page(ui).children(|ui| {
                    empty_state_card(
                        ui,
                        &p,
                        if is_skills {
                            IconName::FileText
                        } else {
                            IconName::Server
                        },
                        if is_skills {
                            "尚未启用技能库核心组件"
                        } else {
                            "尚未启用 MCPs 核心组件"
                        },
                        if is_skills {
                            "在「插件管理 · 插件市场」一键安装官方「技能库」核心组件后，即可浏览精选技能市场并按需分配给各款 AI 工具。"
                        } else {
                            "在「插件管理 · 插件市场」一键安装官方「MCPs」核心组件后，即可浏览市场、接入远程或本机 MCPs，并按 AI 工具统一分配扩展工具。"
                        },
                        |ui| {
                            if ui
                                .button("前往插件管理安装")
                                .icon(IconName::Plus)
                                .primary()
                                .clicked()
                            {
                                open_marketplace = true;
                            }
                        },
                    );
                });
            });
            if open_marketplace {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: false,
                        mark_seen: false,
                    });
                }
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
            }
            return;
        }

        live.ensure_plugin_ui_loaded(&plugin_id);
        match cap {
            Capability::Mcp => live.ensure_mcp_curated_meta_loaded(&plugin_id),
            Capability::Skills => live.ensure_skills_curated_meta_loaded(&plugin_id),
        }
        let plugin_ui = live.plugin_describe(&plugin_id).cloned();
        let plugin_ui_loading = live.plugin_ui_loading.contains(&plugin_id);
        let plugin_ui_error = live.plugin_ui_errors.get(&plugin_id).cloned();

        let effective_rows: Vec<MatrixRow> = live
            .rows
            .iter()
            .filter(|r| r.plugin_id == plugin_id)
            .map(|r| {
                let key = row_key(r);
                live.drafts.get(&key).unwrap_or(r).clone()
            })
            .collect();
        let agent_columns =
            build_agent_columns(cap, &live.agents, &live.agent_rows, &effective_rows);
        let current_entry_id = live
            .selected
            .get(&plugin_id)
            .cloned()
            .or_else(|| effective_rows.first().map(|r| r.assignment.id.clone()));
        let tx = live.tx.clone();

        let props = WorkbenchProps {
            palette: p,
            reduce_motion: self.reduce_motion(),
            key_sheet_open: self.models_ui.key_sheets.has_open_sheet(),
            hide_accounts: self.hide_accounts(),
            workspace_is_local: live.active_workspace.is_local(),
            capability: cap,
            plugin_id,
            plugin_ui,
            plugin_ui_loading,
            plugin_ui_error,
            tx: tx.clone(),
            rows: effective_rows,
            agent_columns,
            mcp_servers: live.mcp_servers.clone(),
            reflected_tools: live.reflected_tools.clone(),
            mcp_test_results: live.mcp_test_results.clone(),
            keypools: live.keypools.clone(),
            peers: live.peers.clone(),
            skills_checked: live.skills_checked.clone(),
            external_skills: self.external_skills.clone(),
            external_skills_loading: self.external_skills_loading,
            current_entry_id,
            live_status: live.status,
            live_message: live.message.clone(),
            mcp_curated_meta: live.mcp_curated_meta.clone(),
            skills_curated_meta: live.skills_curated_meta.clone(),
        };

        let effects = self.matrix_search.workbench.render(ui, &props);
        for effect in effects {
            self.apply_matrix_side_effect(ui, effect);
        }
    }

    fn apply_matrix_side_effect(&mut self, _ui: &mut Ui<'_>, effect: MatrixSideEffect) {
        match effect {
            MatrixSideEffect::MutateRows { cell_key, batch } => {
                if batch.is_empty() {
                    return;
                }
                let mut send_ok = false;
                if let Some(live) = &mut self.live {
                    for updated in &batch {
                        live.selected
                            .insert(updated.plugin_id.clone(), updated.assignment.id.clone());
                        let rk = row_key(updated);
                        live.drafts.remove(&rk);
                        if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == rk) {
                            *saved = updated.clone();
                        }
                    }
                    send_ok = if batch.len() == 1 {
                        live.tx.send(Command::SaveMatrix(batch[0].clone())).is_ok()
                    } else {
                        live.tx
                            .send(Command::SaveMatrixBatch(batch.clone()))
                            .is_ok()
                    };
                }
                self.matrix_search
                    .workbench
                    .record_cell_dispatch(cell_key, &batch, send_ok);
            }
            MatrixSideEffect::OpenAddKey {
                plugin,
                pool,
                title,
            } => {
                self.open_secret_add_sheet(plugin, pool, title);
            }
            MatrixSideEffect::OpenEditKey { plugin, pool, key } => {
                self.open_secret_edit_sheet(plugin, pool, key);
            }
            MatrixSideEffect::OpenEditMcpServer(server) => {
                self.open_mcp_server_editor(server);
            }
            MatrixSideEffect::OpenPluginConfig { plugin_id } => {
                self.matrix_search.workbench.close_inspector();
                let is_installed = self
                    .live
                    .as_ref()
                    .and_then(|live| live.local_plugins.as_ref())
                    .is_some_and(|snap| snap.installed.iter().any(|r| r.id == plugin_id));
                if is_installed {
                    self.open_plugins(PluginSection::Installed, PluginCategory::All);
                    self.open_plugin_inspector(plugin_id);
                } else {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SyncPlugins {
                            force: false,
                            mark_seen: false,
                        });
                    }
                    self.open_plugins(PluginSection::Marketplace, PluginCategory::Tools);
                    self.push_toast(
                        format!("插件 {plugin_id} 尚未安装，已跳转至插件市场"),
                        false,
                    );
                }
            }
        }
    }
}
