//! Phase 0 CPUI compile stub for Live AI Tools (`AI 工具`).
//!
//! Keeps pure [`model_picker`] untouched and exercises its resolution helpers cleanly.
//! Phase 1 (`cpui-agents`) will restore the full 1:1 UI from
//! `git show main:crates/zenpie-desktop/src/ui/agents.rs`.

mod drawer;
mod model_picker;
mod row;
mod sheets;
#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;

use model_picker::{
    apply_agent_model_choice, build_model_picker_entries_with_keypools, resolve_model_entry,
};
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, padded_page, page_header_bar, tonal_section};

pub(super) fn canonical_agent_id(plugin_id: &str) -> String {
    plugin_id
        .strip_prefix("agent-")
        .unwrap_or(plugin_id)
        .to_string()
}

impl ShellView {
    /// Render the AI Tools page with live detected tools, model picker summary, and global rules.
    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let mut refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                "AI 工具",
                Some("管理本机 AI 编程工具的网关接入、模型选择与全局规则"),
                |ui| {
                    if ui.button("刷新").icon(IconName::Refresh).clicked() {
                        refresh = true;
                    }
                },
            );

            let Some(live) = self.live.as_ref() else {
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地网关…");
                });
                return;
            };

            let focus_hint = live.pending_focus_agent.as_deref().unwrap_or("");
            let rules_status = if live.global_rules.exists {
                format!("AGENTS.md 已存在（{} 字节）", live.global_rules.bytes)
            } else {
                "AGENTS.md 尚未创建".to_string()
            };
            let open_md = live.pending_open_agents_md;

            tonal_section(ui, &p).children(|ui| {
                label(
                    ui,
                    type_scale::GROUP,
                    p.text_primary,
                    format!("已探测 {} 个 AI 工具", live.agent_rows.len()),
                );
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    format!("{rules_status} · 待聚焦：{focus_hint} · 规则抽屉：{open_md}"),
                );
                if let Some((agent_id, preview)) = &live.agent_preview {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("同步预览：{agent_id}（{} 项变更）", preview.changes.len()),
                    );
                }

                for row in &live.agent_rows {
                    let picker_entries = build_model_picker_entries_with_keypools(
                        &live.detailed_models,
                        &live.provider_models,
                        &live.router_settings,
                        &live.model_policy,
                        &row.plugin_id,
                        Some(&live.keypools),
                    );
                    let current = row.policy.default_model.as_deref().unwrap_or("");
                    let resolved = resolve_model_entry(current, &picker_entries);
                    let display = resolved.map_or_else(
                        || {
                            if current.is_empty() {
                                "未指定模型".to_string()
                            } else {
                                current.to_string()
                            }
                        },
                        |e| {
                            let _ = (
                                &e.id,
                                &e.provider_id,
                                e.native_context,
                                e.effective_context,
                                e.context_capped,
                                &e.reasoning_efforts,
                                e.matches_model_id(current),
                            );
                            e.inline_label()
                        },
                    );
                    let _ = (&row.version, &row.rules_support, &row.private_state);
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "{} ({}) · {}",
                            row.name,
                            canonical_agent_id(&row.plugin_id),
                            display
                        ),
                    );
                    if let Some(first) = picker_entries.first() {
                        let _ = apply_agent_model_choice(
                            &row.plugin_id,
                            &row.policy,
                            &live.model_policy,
                            None,
                            &picker_entries,
                            Some(first.id.clone()),
                        );
                    }
                }
            });
        });

        if refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RefreshWorkspaceServers);
        }
    }
}
