//! 「已添加与分配」全宽二维 AI 工具激活矩阵顶栏与列头容器（`ui/matrix/app_grid.rs`）。
//!
//! - 顶栏：窗口作用域搜索框（支持识别粘贴配置一键跳转导入）+ 状态筛选胶囊（`全部 | 连接异常 | 未分配工具`）+ 技能批量加载方式栏
//! - 表头：与下方行严格对齐的已检测 AI 工具列头（`GRID_HEADER_PX = 24 + 14 + 1 = 39px`，实时计数 `已启用/总数` + 列悬停高亮 + 点击弹出当前筛选范围内的 `全部开启 / 全部关闭`）
//! - 单行渲染位于 `ui/matrix/grid_rows.rs`。

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode};

use super::skill_meta::cached_skill_meta;
use super::{MatrixPageTab, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::paste::looks_like_paste_shortcut;
use crate::matrix::{
    Capability, MatrixFilter, MatrixRow, PEER_PREFIX, apply_column_bulk_toggle,
    assignment_is_unassigned, friendly_tool_plugin_label, is_agent_enabled_on_assignment,
    merge_tool_assignments, reflected_tool_plugin_id, reflected_tool_summary, tool_plugin_id,
    unified_tool_assignment_id,
};
use crate::pages::Status;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    c, empty_state_card, hairline_h, label, pointer_on_hover, scroll_column, state_layer_hover,
    tonal_section, weight,
};
use crate::ui::motion::overlay_shadow;

pub(super) const AGENT_COL_W: f32 = 82.0;
pub(super) const RIGHT_ACTIONS_W: f32 = 178.0;
pub(super) const GRID_PAGE_PX: f32 = 24.0;
pub(super) const GRID_ROW_CARD_PX: f32 = 14.0;
pub(super) const GRID_ROW_CARD_BORDER_PX: f32 = 1.0;
/// 2D 矩阵表头水平缩进必须严格等于 `外层边距 + 行卡片内边距 + 1px 边框`（`24 + 14 + 1 = 39px`）。
pub(super) const GRID_HEADER_PX: f32 = GRID_PAGE_PX + GRID_ROW_CARD_PX + GRID_ROW_CARD_BORDER_PX;

#[derive(Clone)]
pub(super) struct DisplayGridRow {
    pub(super) row_id: String,
    pub(super) underlying_rows: Vec<MatrixRow>,
    pub(super) icon: IconName,
    pub(super) title: String,
    pub(super) source_chip: String,
    pub(super) source_is_accent: bool,
    pub(super) summary_line: String,
    pub(super) health_status: Status,
    pub(super) health_label: String,
    pub(super) is_unhealthy: bool,
    pub(super) is_unassigned: bool,
    pub(super) enabled: bool,
    pub(super) load_mode: LoadMode,
}

fn matches_terms(query: &str, fields: &[&str]) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }
    let hay = fields.join(" ").to_lowercase();
    terms.iter().all(|t| hay.contains(t))
}

fn mcp_server_chip(server: Option<&McpServerInfo>) -> (&'static str, bool) {
    let is_curated = server
        .and_then(|s| s.source.as_ref())
        .and_then(|src| src.get("registry").or_else(|| src.get("source")))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|v| v.eq_ignore_ascii_case("curated"));
    if is_curated {
        ("官方精选", true)
    } else if server.is_some_and(|s| s.command.is_some()) {
        ("stdio", false)
    } else {
        ("HTTP", false)
    }
}

fn reflected_tool_visuals(tool: Option<&ReflectedToolInfo>) -> (IconName, String, bool) {
    let Some(t) = tool else {
        return (IconName::Wrench, "工具插件".to_string(), false);
    };
    let cat = t
        .category
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match cat.as_str() {
        "search" => (IconName::Globe, "联网搜索".to_string(), true),
        "media" => (IconName::Wrench, "媒体生成".to_string(), true),
        _ => {
            let chip = if !t.plugin_name.trim().is_empty() {
                t.plugin_name.trim().to_string()
            } else {
                "工具插件".to_string()
            };
            (IconName::Wrench, chip, true)
        }
    }
}

pub(super) fn tools_for_plugin<'a>(
    reflected_tools: &'a [ReflectedToolInfo],
    plugin_id: &str,
) -> Vec<&'a ReflectedToolInfo> {
    reflected_tools
        .iter()
        .filter(|t| reflected_tool_plugin_id(t) == plugin_id)
        .collect()
}

pub(super) fn compute_display_rows(
    props: &WorkbenchProps,
    failed_row_ids: &[String],
) -> Vec<DisplayGridRow> {
    let col_ids: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();
    let mut seen_tool_plugins: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();

    for row in &props.rows {
        let id = row.assignment.id.as_str();
        let title = if row.assignment.label.trim().is_empty() {
            row.assignment.id.clone()
        } else {
            row.assignment.label.clone()
        };
        let has_cell_err = failed_row_ids.iter().any(|fid| fid == id);
        let is_unassigned = assignment_is_unassigned(&row.assignment, &col_ids);

        match props.capability {
            Capability::Mcp => {
                if let Some(t_pid) = tool_plugin_id(id) {
                    if !seen_tool_plugins.insert(t_pid.to_string()) {
                        continue;
                    }
                    let sibling_rows: Vec<&MatrixRow> = props
                        .rows
                        .iter()
                        .filter(|r| tool_plugin_id(&r.assignment.id) == Some(t_pid))
                        .collect();
                    let plugin_tools = tools_for_plugin(&props.reflected_tools, t_pid);
                    let plugin_name = plugin_tools
                        .iter()
                        .find_map(|t| {
                            (!t.plugin_name.trim().is_empty()).then_some(t.plugin_name.trim())
                        })
                        .unwrap_or("");
                    let friendly_title =
                        friendly_tool_plugin_label(t_pid, plugin_name, &plugin_tools);
                    let candidate_assignments: Vec<&Assignment> =
                        sibling_rows.iter().map(|r| &r.assignment).collect();
                    let canonical_id = if plugin_tools.is_empty() && sibling_rows.len() == 1 {
                        sibling_rows[0].assignment.id.clone()
                    } else {
                        unified_tool_assignment_id(t_pid)
                    };
                    let merged = merge_tool_assignments(
                        &canonical_id,
                        &friendly_title,
                        &candidate_assignments,
                        plugin_tools.len() > 1 || sibling_rows.len() > 1 || plugin_tools.is_empty(),
                    );
                    let normalized_underlying = vec![MatrixRow {
                        capability: row.capability,
                        plugin_id: row.plugin_id.clone(),
                        assignment: merged.clone(),
                    }];
                    let any_cell_err = sibling_rows
                        .iter()
                        .any(|r| failed_row_ids.iter().any(|fid| fid == &r.assignment.id))
                        || failed_row_ids.iter().any(|fid| fid == &canonical_id);
                    let (icon, source_chip, source_is_accent) =
                        reflected_tool_visuals(plugin_tools.first().copied());
                    let (health_status, health_label, is_unhealthy) = if any_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if plugin_tools.is_empty() {
                        (Status::Warn, "插件未启用".into(), true)
                    } else if !merged.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else {
                        (Status::Ok, "正常".into(), false)
                    };
                    let summary_line = reflected_tool_summary(t_pid, &plugin_tools);
                    let merged_unassigned = assignment_is_unassigned(&merged, &col_ids);
                    out.push(DisplayGridRow {
                        row_id: canonical_id,
                        underlying_rows: normalized_underlying,
                        icon,
                        title: merged.label,
                        source_chip,
                        source_is_accent,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned: merged_unassigned,
                        enabled: merged.enabled,
                        load_mode: merged.load_mode,
                    });
                } else if let Some(peer_id) = id.strip_prefix(PEER_PREFIX) {
                    let detached = title.contains("（已移除）");
                    let peer_info = props.peers.iter().find(|p| p.id == peer_id);
                    let (health_status, health_label, is_unhealthy) = if has_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if detached {
                        (Status::Error, "已移除".into(), true)
                    } else if !row.assignment.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else {
                        (Status::Ok, "已连接".into(), false)
                    };
                    let summary_line = match peer_info {
                        Some(p) => p.inference_url.clone(),
                        None if detached => format!("远程服务器 {peer_id} 已从列表移除"),
                        None => format!("远程服务器工具转发（{peer_id}）"),
                    };
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        icon: IconName::Globe,
                        title,
                        source_chip: "远程服务器".to_string(),
                        source_is_accent: false,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned,
                        enabled: row.assignment.enabled,
                        load_mode: row.assignment.load_mode,
                    });
                } else {
                    let srv = props.mcp_servers.iter().find(|s| s.id == id);
                    let (source_chip, source_is_accent) = mcp_server_chip(srv);
                    let test_res = props.mcp_test_results.get(id);
                    let missing_keys = srv.is_some_and(|s| {
                        s.auth_headers
                            .iter()
                            .any(|h| h.keys.is_empty() || h.keys.iter().all(|k| k.health == "dead"))
                            || s.env.iter().any(|e| {
                                e.keys.is_empty() || e.keys.iter().all(|k| k.health == "dead")
                            })
                    });
                    let (health_status, health_label, is_unhealthy) = if has_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if test_res.is_some_and(|r| !r.ok) {
                        (Status::Error, "连接异常".into(), true)
                    } else if missing_keys {
                        (Status::Warn, "待填密钥".into(), true)
                    } else if !row.assignment.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else if let Some(res) = test_res {
                        let lbl = match res.tool_count {
                            Some(n) => format!("{n} 个工具"),
                            None => "正常".into(),
                        };
                        (Status::Ok, lbl, false)
                    } else {
                        (Status::Ok, "正常".into(), false)
                    };
                    let summary_line = srv
                        .map(zenpie_api::McpServerInfo::endpoint)
                        .unwrap_or_else(|| row.assignment.id.clone());
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        icon: IconName::Server,
                        title,
                        source_chip: source_chip.to_string(),
                        source_is_accent,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned,
                        enabled: row.assignment.enabled,
                        load_mode: row.assignment.load_mode,
                    });
                }
            }
            Capability::Skills => {
                let meta = cached_skill_meta(&props.plugin_id, id);
                let source_chip = meta.source_chip_label().to_string();
                let source_is_accent = meta.is_remote();
                let mut parts = vec![meta.display_path.clone()];
                if let Some(short_sha) = meta.commit_short() {
                    parts.push(format!("@{short_sha}"));
                }
                if !meta.summary.is_empty() {
                    parts.push(meta.summary.clone());
                }
                let summary_line = parts.join(" · ");
                let (health_status, health_label, is_unhealthy) = if has_cell_err {
                    (Status::Error, "同步失败".into(), true)
                } else if !row.assignment.enabled {
                    (Status::Idle, "已停用".into(), false)
                } else {
                    (Status::Ok, "已就绪".into(), false)
                };
                out.push(DisplayGridRow {
                    row_id: row.assignment.id.clone(),
                    underlying_rows: vec![row.clone()],
                    icon: IconName::FileText,
                    title,
                    source_chip,
                    source_is_accent,
                    summary_line,
                    health_status,
                    health_label,
                    is_unhealthy,
                    is_unassigned,
                    enabled: row.assignment.enabled,
                    load_mode: row.assignment.load_mode,
                });
            }
        }
    }
    out
}

impl MatrixWorkbenchState {
    pub(super) fn render_app_grid(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        self.render_app_grid_with_rows(ui, props, effects, None, true);
    }

    pub(super) fn render_app_grid_with_rows(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
        precomputed_rows: Option<Vec<DisplayGridRow>>,
        render_toolbar: bool,
    ) {
        let p = &props.palette;
        let cap = props.capability;
        let filter = self.active_filter(cap);

        let all_display_rows = precomputed_rows.unwrap_or_else(|| {
            let failed_row_ids: Vec<String> = self
                .failed_cells
                .keys()
                .map(|(rid, _)| rid.clone())
                .collect();
            compute_display_rows(props, &failed_row_ids)
        });
        let unhealthy_total = all_display_rows.iter().filter(|r| r.is_unhealthy).count();
        let unassigned_total = all_display_rows.iter().filter(|r| r.is_unassigned).count();

        let current_query = self.active_query_mut(cap).clone();
        let filtered_rows: Vec<DisplayGridRow> = all_display_rows
            .iter()
            .filter(|r| match filter {
                MatrixFilter::All => true,
                MatrixFilter::Unhealthy => r.is_unhealthy,
                MatrixFilter::Unassigned => r.is_unassigned,
            })
            .filter(|r| {
                matches_terms(
                    &current_query,
                    &[&r.row_id, &r.title, &r.source_chip, &r.summary_line],
                )
            })
            .cloned()
            .collect();

        let pasted_import_candidate =
            props.plugin_ui.is_some() && looks_like_paste_shortcut(&current_query, cap);

        let mut open_paste_prefill: Option<Option<String>> = None;
        let mut switch_to_directory = false;
        let mut inspect_entry_id: Option<String> = None;

        let thumb_spec = p.shadow_thumb_spec()[0];
        let thumb_shadow = cpui::Color::hex(0x000000).alpha(thumb_spec.alpha);

        if render_toolbar {
            // Toolbar: search box + status filter pills + paste-jump button + status hint / skills bulk load mode
            ui.row()
                .w_fill()
                .px(GRID_PAGE_PX)
                .py(12.0)
                .bg(c(p.surface_container_low))
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            let placeholder = match cap {
                                Capability::Mcp => "搜索已添加的 MCPs、名称或地址…",
                                Capability::Skills => "搜索已添加的技能名称、路径或来源…",
                            };
                            ui.row().w(296.0).items_center().gap(4.0).children(|ui| {
                                ui.text_input(self.active_query_mut(cap))
                                    .placeholder(placeholder)
                                    .icon(IconName::Search)
                                    .clearable()
                                    .w_fill();
                            });

                            // Filter pills
                            ui.row().items_center().gap(6.0).children(|ui| {
                                for f in MatrixFilter::ALL {
                                    let active = filter == f;
                                    let count = match f {
                                        MatrixFilter::All => all_display_rows.len(),
                                        MatrixFilter::Unhealthy => unhealthy_total,
                                        MatrixFilter::Unassigned => unassigned_total,
                                    };
                                    let hover_bg = state_layer_hover(p, false);
                                    let (_, resp) = ui
                                        .row()
                                        .h(32.0)
                                        .px(12.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .bg(c(if active {
                                            p.segment_thumb
                                        } else {
                                            p.surface_container
                                        }))
                                        .border(
                                            1.0,
                                            c(if active { p.border_strong } else { p.hairline }),
                                        )
                                        .when(active, |r| {
                                            r.shadow(
                                                thumb_spec.blur,
                                                thumb_spec.offset_y,
                                                thumb_shadow,
                                            )
                                        })
                                        .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                                        .items_center()
                                        .gap(5.0)
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if active {
                                                    p.text_primary
                                                } else {
                                                    p.text_secondary
                                                },
                                                format!("{} ({count})", f.label()),
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        self.set_active_filter(cap, f);
                                    }
                                }
                            });

                            if pasted_import_candidate
                                && ui.button("识别到可导入地址 · 立即导入").primary().clicked()
                            {
                                let prefill = self.active_query_mut(cap).clone();
                                self.active_query_mut(cap).clear();
                                open_paste_prefill = Some(Some(prefill));
                            }
                        });

                    let show_skills_bulk = cap == Capability::Skills && !filtered_rows.is_empty();
                    if self.status_hint.is_some() || show_skills_bulk {
                        ui.row().items_center().gap(10.0).children(|ui| {
                            if let Some(hint) = &self.status_hint {
                                label(ui, type_scale::SUB, p.warn, hint);
                            }
                            if show_skills_bulk {
                                let use_checked = !props.skills_checked.is_empty();
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    label(ui, type_scale::SUB, p.text_tertiary, "批量加载：");
                                    if ui.button("全部常驻").outline().clicked() {
                                        let batch: Vec<MatrixRow> = filtered_rows
                                            .iter()
                                            .filter(|dr| {
                                                !use_checked
                                                    || props.skills_checked.contains(&dr.row_id)
                                            })
                                            .flat_map(|dr| dr.underlying_rows.iter().cloned())
                                            .filter(|r| r.assignment.load_mode != LoadMode::Static)
                                            .map(|mut r| {
                                                r.assignment.load_mode = LoadMode::Static;
                                                r
                                            })
                                            .collect();
                                        effects.push(MatrixSideEffect::MutateRows {
                                            cell_key: None,
                                            batch,
                                        });
                                    }
                                    if ui.button("全部按需").outline().clicked() {
                                        let batch: Vec<MatrixRow> = filtered_rows
                                            .iter()
                                            .filter(|dr| {
                                                !use_checked
                                                    || props.skills_checked.contains(&dr.row_id)
                                            })
                                            .flat_map(|dr| dr.underlying_rows.iter().cloned())
                                            .filter(|r| r.assignment.load_mode != LoadMode::Dynamic)
                                            .map(|mut r| {
                                                r.assignment.load_mode = LoadMode::Dynamic;
                                                r
                                            })
                                            .collect();
                                        effects.push(MatrixSideEffect::MutateRows {
                                            cell_key: None,
                                            batch,
                                        });
                                    }
                                });
                            }
                        });
                    }
                });
            hairline_h(ui, p);
        }

        let show_external_skills = cap == Capability::Skills
            && props.workspace_is_local
            && (!props.external_skills.is_empty() || props.external_skills_loading);

        if all_display_rows.is_empty() {
            if show_external_skills {
                scroll_column(ui)
                    .px(GRID_PAGE_PX)
                    .py(16.0)
                    .gap(14.0)
                    .children(|ui| {
                        self.render_external_skills_section(ui, p, props);
                        tonal_section(ui, p)
                            .p(16.0)
                            .border(1.0, c(p.hairline))
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(2.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                "还没有纳入 ZenPie 共管的技能",
                                            )
                                            .font_weight(weight(600));
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "可直接点击上方「挪入共管（推荐）」接管本机已有技能，或前往「技能市场」/ 粘贴 GitHub 仓库地址添加新技能。",
                                            );
                                        });
                                        ui.row().items_center().gap(8.0).children(|ui| {
                                            if ui.button("浏览市场").outline().clicked() {
                                                switch_to_directory = true;
                                            }
                                            if ui.button("+ 粘贴仓库导入").ghost().clicked() {
                                                open_paste_prefill = Some(None);
                                            }
                                        });
                                    });
                            });
                    });
            } else {
                ui.column().w_fill().p(GRID_PAGE_PX).children(|ui| {
                    empty_state_card(
                        ui,
                        p,
                        if cap == Capability::Skills {
                            IconName::FileText
                        } else {
                            IconName::Server
                        },
                        if cap == Capability::Skills {
                            "还没有添加任何技能"
                        } else {
                            "还没有添加任何 MCPs"
                        },
                        if cap == Capability::Skills {
                            "前往「技能市场」一键浏览精选开源技能与 skills.sh，或直接粘贴 owner/repo 仓库地址。"
                        } else {
                            "默认不预装任何 MCPs。可在「MCP市场」按需添加远程 MCPs、粘贴 HTTP/stdio mcpServers JSON 配置，或在「插件管理」安装工具插件（如联网搜索、媒体生成）自动反射到此矩阵。"
                        },
                        |ui| {
                            ui.row().items_center().gap(10.0).children(|ui| {
                                if ui.button("浏览市场").primary().clicked() {
                                    switch_to_directory = true;
                                }
                                if ui.button("+ 手动添加 / 粘贴导入").outline().clicked() {
                                    open_paste_prefill = Some(None);
                                }
                            });
                        },
                    );
                });
            }
            if switch_to_directory {
                self.set_active_tab(cap, MatrixPageTab::Directory);
            }
            if let Some(prefill) = open_paste_prefill {
                self.open_paste_sheet(ui, props, prefill);
            }
            return;
        }

        let filtered_underlying: Vec<MatrixRow> = filtered_rows
            .iter()
            .flat_map(|dr| dr.underlying_rows.iter().cloned())
            .collect();
        let all_col_ids: Vec<String> = props.agent_columns.iter().map(|c| c.id.clone()).collect();

        // Strictly aligned 2D grid header: horizontal indent = 24 + 14 + 1 = 39px (`GRID_HEADER_PX`)
        let mut next_hovered_col: Option<String> = None;
        let mut toggled_bulk_col: Option<String> = None;

        if !render_toolbar {
            hairline_h(ui, p);
        }

        ui.row()
            .w_fill()
            .px(GRID_HEADER_PX)
            .py(8.0)
            .bg(c(p.surface_container))
            .items_center()
            .gap(12.0)
            .children(|ui| {
                ui.row().w_fill().min_w(220.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        if cap == Capability::Skills {
                            "技能名称与来源路径"
                        } else {
                            "服务名称与接口地址"
                        },
                    );
                });

                if props.agent_columns.is_empty() {
                    ui.row().px(12.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_tertiary,
                            "本机暂未检测到 AI 工具（默认全局可用）",
                        );
                    });
                } else {
                    ui.row().items_center().children(|ui| {
                        for col in &props.agent_columns {
                            let is_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
                            let is_popover_open =
                                self.bulk_popover_col.as_deref() == Some(col.id.as_str());
                            let enabled_in_col = filtered_rows
                                .iter()
                                .filter(|dr| {
                                    dr.underlying_rows.iter().any(|r| {
                                        is_agent_enabled_on_assignment(&r.assignment, &col.id)
                                    })
                                })
                                .count();
                            let total_in_col = filtered_rows.len();
                            let hover_bg = state_layer_hover(p, is_popover_open);

                            let (_, hdr_resp) = ui
                                .column()
                                .w(AGENT_COL_W)
                                .py(6.0)
                                .px(4.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .when(is_hovered || is_popover_open, |d| {
                                    d.bg(c(p.surface_container_high))
                                })
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .gap(2.0)
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if col.stale_uninstalled {
                                            p.warn
                                        } else {
                                            p.text_primary
                                        },
                                        &col.short_label,
                                    )
                                    .font_weight(weight(600))
                                    .truncate();
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!("{enabled_in_col}/{total_in_col}"),
                                    );
                                });
                            #[cfg(test)]
                            {
                                let r = hdr_resp.rect();
                                self.test_probes
                                    .header_col_centers
                                    .insert(col.id.clone(), r.x + r.w * 0.5);
                            }
                            pointer_on_hover(ui, &hdr_resp);
                            if hdr_resp.hovered() {
                                next_hovered_col = Some(col.id.clone());
                            }
                            if hdr_resp.clicked() {
                                toggled_bulk_col = Some(col.id.clone());
                            }
                        }
                    });
                }

                ui.row()
                    .w(RIGHT_ACTIONS_W)
                    .justify_end()
                    .items_center()
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "加载 · 开关 · 详情");
                    });
            });
        hairline_h(ui, p);

        self.hovered_col = next_hovered_col;
        if let Some(col_id) = toggled_bulk_col {
            if self.bulk_popover_col.as_deref() == Some(col_id.as_str()) {
                self.bulk_popover_col = None;
            } else {
                self.bulk_popover_col = Some(col_id);
            }
        }

        // Column bulk action bar when a column header is selected
        if let Some(active_col_id) = self.bulk_popover_col.clone()
            && let Some(col_spec) = props.agent_columns.iter().find(|c| c.id == active_col_id)
        {
            let col_label = col_spec.label.clone();
            let (blur, oy, col) = overlay_shadow(p);
            ui.row()
                .w_fill()
                .mx(GRID_PAGE_PX)
                .mt(8.0)
                .px(14.0)
                .py(8.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .bg(c(p.elevated))
                .border(1.0, c(p.border_strong))
                .shadow(blur, oy, col)
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "批量分配「{col_label}」（作用于当前筛选的 {} 项）",
                            filtered_rows.len()
                        ),
                    );
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("全部开启").primary().clicked() {
                            let batch = apply_column_bulk_toggle(
                                &filtered_underlying,
                                &active_col_id,
                                &all_col_ids,
                                true,
                            );
                            self.bulk_popover_col = None;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }
                        if ui.button("全部关闭").outline().clicked() {
                            let batch = apply_column_bulk_toggle(
                                &filtered_underlying,
                                &active_col_id,
                                &all_col_ids,
                                false,
                            );
                            self.bulk_popover_col = None;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }
                        if ui.button("收起").ghost().clicked() {
                            self.bulk_popover_col = None;
                        }
                    });
                });
        }

        // Scrollable matrix rows
        scroll_column(ui)
            .px(GRID_PAGE_PX)
            .pt(10.0)
            .gap(6.0)
            .children(|ui| {
                if show_external_skills {
                    ui.column().w_fill().pb(6.0).children(|ui| {
                        self.render_external_skills_section(ui, p, props);
                    });
                }

                if filtered_rows.is_empty() {
                    tonal_section(ui, p)
                        .p(24.0)
                        .items_center()
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前筛选条件下没有匹配项，可切换上方筛选胶囊或清空搜索词。",
                            );
                        });
                } else {
                    for dr in &filtered_rows {
                        #[cfg(test)]
                        self.test_probes.row_ids_rendered.push(dr.row_id.clone());

                        ui.key(("matrix-row", dr.row_id.as_str()), |ui| {
                            if let Some(id) = self.render_single_grid_row(
                                ui,
                                p,
                                dr,
                                &props.agent_columns,
                                &all_col_ids,
                                effects,
                            ) {
                                inspect_entry_id = Some(id);
                            }
                        });
                    }
                }

                if cap == Capability::Mcp
                    && props.mcp_servers.is_empty()
                    && filter == MatrixFilter::All
                {
                    tonal_section(ui, p)
                        .mt(8.0)
                        .p(16.0)
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "还没有添加外部 MCPs",
                                        )
                                        .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "可在「MCP市场」一键接入 GitHub、Context7、Supabase、Figma 等 20+ 精选官方服务，或直接粘贴 mcpServers 配置导入。",
                                        );
                                    });
                                    if ui.button("去市场浏览").primary().clicked() {
                                        switch_to_directory = true;
                                    }
                                });
                        });
                }
            });

        if switch_to_directory {
            self.set_active_tab(cap, MatrixPageTab::Directory);
        }
        if let Some(prefill) = open_paste_prefill {
            self.open_paste_sheet(ui, props, prefill);
        }
        if let Some(id) = inspect_entry_id {
            self.open_inspector(ui, id);
        }
    }
}
