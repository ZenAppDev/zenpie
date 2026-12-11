//! Phase 0 CPUI compile stub for MCP & Skills Capability Matrix (`工具与技能`).
//!
//! Keeps pure [`skill_meta`] 100% untouched.
//! Phase 1 (`cpui-matrix`) will restore the full 1:1 matrix & directory views from
//! `git show main:crates/zenpie-desktop/src/ui/matrix.rs`.

mod app_grid;
mod external_skills;
mod grid_rows;
mod inspector;
mod inspector_search;
mod mcp_directory;
mod mcp_guided_sheet;
mod paste_import;
mod paste_skill_steps;
mod shell_entry;
mod skill_meta;
mod skills_directory;
mod skills_repo_sheet;
#[cfg(test)]
mod tests;
mod third_party;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::LoadMode;

use crate::hub::{
    SEARCH_KIND_SPECS, already_added_single_instance_names, canonical_mcp_slug,
    default_add_search_kind_index, default_search_base_url, default_search_pool_for,
    find_installed_mcp_server, is_search_kind_added, next_unique_search_source_id,
    normalize_mcp_url, prepare_search_source_with_initial_key, search_kind_spec,
    selectable_search_kinds, validate_and_build_search_source,
};
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, padded_page, page_header_bar, tonal_section};
use skill_meta::{
    WEBSEARCH_FETCH_ID, WEBSEARCH_PRIMARY_ID, cached_skill_meta,
    effective_search_sources_from_json, friendly_tool_label, invalidate_skill_meta_cache,
    is_builtin_search_id, load_mode_label, load_mode_short_label, parse_skills_metadata_from_json,
    send_save_search_sources, short_tool_column_label, visible_matrix_entry_count,
    websearch_group_summary,
};

/// Window-scoped search/filter store for the Capability Matrix views.
#[derive(Debug, Default)]
pub(super) struct MatrixSearchStore {
    pub(super) query: String,
}

impl ShellView {
    /// Render the MCP & Skills Capability Matrix page for `plugin_id`.
    pub(super) fn live_matrix(&mut self, ui: &mut Ui<'_>, plugin_id: &str) {
        let p = self.palette;
        let mut refresh = false;
        let mut save_default_search = false;
        let ext_count = self.external_skills.len();
        let ext_loading = self.external_skills_loading;
        let query = self.matrix_search.query.clone();

        padded_page(ui).children(|ui| {
            let title = if plugin_id == "mcp-hub" {
                "工具（MCP）"
            } else if plugin_id == "skills-hub" {
                "技能（Skills）"
            } else {
                plugin_id
            };
            page_header_bar(
                ui,
                &p,
                title,
                Some("集中管理 MCP 工具服务器、内置联网搜索与 AI 技能分配"),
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

            let plugin_rows: Vec<&_> = live
                .rows
                .iter()
                .filter(|r| r.plugin_id == plugin_id)
                .collect();
            let cap_kind = plugin_rows.first().map(|r| r.capability);
            let visible_count = visible_matrix_entry_count(cap_kind, &plugin_rows);
            let sources = effective_search_sources_from_json(&live.mcp_settings);
            let search_row = live
                .rows
                .iter()
                .find(|r| r.plugin_id == "mcp-hub" && r.assignment.id == WEBSEARCH_PRIMARY_ID)
                .map(|r| &r.assignment);
            let fetch_row = live
                .rows
                .iter()
                .find(|r| r.plugin_id == "mcp-hub" && r.assignment.id == WEBSEARCH_FETCH_ID)
                .map(|r| &r.assignment);
            let search_summary = websearch_group_summary(search_row, fetch_row, &sources);
            let first_kind = SEARCH_KIND_SPECS
                .first()
                .map_or("tavily", |spec| spec.kind);
            let built_source = validate_and_build_search_source(
                &sources, None, first_kind, "", "", "", true,
            );
            let _ = (
                is_builtin_search_id(WEBSEARCH_PRIMARY_ID),
                is_builtin_search_id(WEBSEARCH_FETCH_ID),
                load_mode_label(LoadMode::Static),
                load_mode_short_label(LoadMode::Static),
                parse_skills_metadata_from_json(None, Some(&live.mcp_settings), plugin_id),
                already_added_single_instance_names(&sources, None),
                default_add_search_kind_index(&sources, None),
                default_search_base_url(first_kind),
                default_search_pool_for(first_kind, "default"),
                is_search_kind_added(&sources, first_kind, None),
                next_unique_search_source_id(&sources, first_kind),
                search_kind_spec(first_kind).map(|s| s.supports_extract),
                sources.first().map(|s| s.supports_extract()),
                normalize_mcp_url("https://example.com/mcp/"),
                canonical_mcp_slug("demo"),
                find_installed_mcp_server(
                    &live.mcp_servers,
                    Some("demo"),
                    Some("https://example.com"),
                    None,
                    None,
                ),
                selectable_search_kinds(&sources, None),
                built_source.map(|draft| prepare_search_source_with_initial_key(draft, true, None)),
                &live.selected,
                &live.drafts,
                &live.skills_checked,
                &live.mcp_test_results,
                &live.pending_delete_mcp,
                &query,
            );

            tonal_section(ui, &p).children(|ui| {
                label(
                    ui,
                    type_scale::GROUP,
                    p.text_primary,
                    format!(
                        "{title} · 共 {visible_count} 项能力 · {ext_count} 个外部技能（加载中：{ext_loading}）"
                    ),
                );
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "联网搜索：{search_summary} · 已接入 {} 台 MCP 服务器 · {} 个 AI 工具列",
                        live.mcp_servers.len(),
                        live.agents.len()
                    ),
                );
                if ui
                    .button("同步默认搜索源")
                    .icon(IconName::Search)
                    .ghost()
                    .clicked()
                {
                    save_default_search = true;
                }

                for agent in live.agents.iter().take(6) {
                    let full = friendly_tool_label(agent);
                    let short = short_tool_column_label(agent);
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("工具列：{full} ({short})"),
                    );
                }

                for row in live
                    .rows
                    .iter()
                    .filter(|r| r.plugin_id == plugin_id)
                    .take(10)
                {
                    let meta = cached_skill_meta(&row.plugin_id, &row.assignment.id);
                    let origin = meta.source_chip_label();
                    let _ = (meta.is_remote(), meta.commit_short());
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "{} ({origin}) · {}",
                            row.assignment.id,
                            load_mode_short_label(row.assignment.load_mode)
                        ),
                    );
                }
            });
        });

        if refresh {
            invalidate_skill_meta_cache();
            if let Some(live) = &self.live {
                let _ = live.tx.send(Command::RefreshWorkspaceServers);
            }
        }
        if save_default_search && let Some(live) = &mut self.live {
            let sources = effective_search_sources_from_json(&live.mcp_settings);
            send_save_search_sources(live, plugin_id, sources);
        }
    }
}
