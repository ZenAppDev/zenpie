use super::app_grid::{AssignedEntryKind, DisplayGridRow};
use super::catalog_ui::{item_icon_tile, marketplace_section_header};
use super::skill_meta::load_mode_short_label;
use super::{AgentColumnSpec, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, c_alpha, empty_state_card, hairline_h, info_pill, label, pointer_on_hover, scroll_column,
    state_layer_hover, status_pill, subtle_pill, surface_card, tonal_section, weight,
};
use crate::ui::motion::overlay_shadow;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::matrix::{
    Capability, MatrixFilter, MatrixRow, apply_column_bulk_toggle, is_agent_enabled_on_assignment,
    toggle_agent_on_assignment,
};
use desktop_model::pages::Status;
use desktop_model::tokens::{Palette, size, type_scale};
use zenpie_api::McpServerInfo;
use zenpie_decl::{LoadMode, Targets};

fn kind_section_meta(kind: AssignedEntryKind) -> (IconName, &'static str, &'static str) {
    match kind {
        AssignedEntryKind::McpServer => (IconName::Server, "MCP 服务", "已接入的远程与本地服务"),
        AssignedEntryKind::ToolPlugin => (
            IconName::Wrench,
            "扩展工具插件",
            "由已安装工具插件提供的内置能力",
        ),
        AssignedEntryKind::RemotePeer => {
            (IconName::Cloud, "远程服务器转发", "来自远程节点的 MCP 能力")
        }
        AssignedEntryKind::Skill => (
            IconName::Sparkle,
            "已安装技能",
            "同步到 AI 工具的工作流规则",
        ),
    }
}

impl MatrixWorkbenchState {
    #[expect(
        clippy::too_many_arguments,
        reason = "Assigned library view forwards precomputed rows and deferred parent actions"
    )]
    pub fn render_unified_table(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
        filtered_rows: &[DisplayGridRow],
        filter: MatrixFilter,
        show_external_skills: bool,
        effects: &mut Vec<MatrixSideEffect>,
        inspect_entry_id: &mut Option<String>,
        switch_to_directory: &mut bool,
    ) {
        let mut next_hovered_col: Option<String> = None;
        let mut toggled_bulk_col: Option<String> = None;
        let mut reset_filter = false;
        let mut open_oauth_server: Option<McpServerInfo> = None;
        let remote_mcp_table = props.capability == Capability::Mcp && !props.workspace_is_local;

        scroll_column(ui).pt(4.0).gap(12.0).show(|ui| {
            if show_external_skills {
                self.render_external_skills_banner(ui, p, props);
            }

            if !remote_mcp_table && !filtered_rows.is_empty() {
                self.render_library_agent_bar(
                    ui,
                    p,
                    &props.agent_columns,
                    filtered_rows,
                    &mut next_hovered_col,
                    &mut toggled_bulk_col,
                );
                self.render_bulk_action_bar(ui, p, &props.agent_columns, filtered_rows, effects);
            }

            if filtered_rows.is_empty() {
                empty_state_card(
                    ui,
                    p,
                    IconName::Search,
                    "当前筛选条件下没有匹配项",
                    "可重置筛选条件或清空搜索关键词后查看全部条目。",
                    |ui| {
                        if ui.button("重置筛选").outline().clicked() {
                            reset_filter = true;
                        }
                    },
                );
            } else {
                let distinct_kinds: Vec<AssignedEntryKind> = [
                    AssignedEntryKind::McpServer,
                    AssignedEntryKind::ToolPlugin,
                    AssignedEntryKind::RemotePeer,
                    AssignedEntryKind::Skill,
                ]
                .into_iter()
                .filter(|k| filtered_rows.iter().any(|r| r.kind == *k))
                .collect();

                if props.capability == Capability::Mcp && distinct_kinds.len() > 1 {
                    for kind in distinct_kinds {
                        let group: Vec<&DisplayGridRow> =
                            filtered_rows.iter().filter(|r| r.kind == kind).collect();
                        let (icon, title, sub) = kind_section_meta(kind);
                        ui.column().w_fill().gap(10.0).show(|ui| {
                            marketplace_section_header(
                                ui,
                                p,
                                icon,
                                title,
                                group.len(),
                                Some(sub),
                                |_| {},
                            );
                            for dr in group {
                                ui.key(("matrix-card", dr.row_id.as_str()), |ui| {
                                    if let Some(id) = self.render_assigned_item_card(
                                        ui,
                                        p,
                                        props,
                                        dr,
                                        remote_mcp_table,
                                        effects,
                                        &mut open_oauth_server,
                                    ) {
                                        *inspect_entry_id = Some(id);
                                    }
                                });
                            }
                        });
                    }
                } else {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        for dr in filtered_rows {
                            ui.key(("matrix-card", dr.row_id.as_str()), |ui| {
                                if let Some(id) = self.render_assigned_item_card(
                                    ui,
                                    p,
                                    props,
                                    dr,
                                    remote_mcp_table,
                                    effects,
                                    &mut open_oauth_server,
                                ) {
                                    *inspect_entry_id = Some(id);
                                }
                            });
                        }
                    });
                }
            }

            if props.capability == Capability::Mcp
                && props.mcp_servers.is_empty()
                && filter == MatrixFilter::All
            {
                tonal_section(ui, p)
                    .p(16.0)
                    .border(1.0, c(p.hairline))
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .show(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(0.0)
                                    .items_center()
                                    .gap(10.0)
                                    .show(|ui| {
                                        item_icon_tile(ui, p, IconName::Sparkle, true);
                                        ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                "探索官方精选 MCP 市场",
                                            )
                                            .font_weight(weight(600));
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "一键接入 GitHub、Context7、Notion、Figma、Supabase 等 20+ 精选远程服务。",
                                            );
                                        });
                                    });
                                if ui
                                    .button("去精选市场")
                                    .icon(IconName::Sparkle)
                                    .primary()
                                    .clicked()
                                {
                                    *switch_to_directory = true;
                                }
                            });
                    });
            }
        });

        self.apply_header_col_interaction(next_hovered_col, toggled_bulk_col);
        if reset_filter {
            self.set_active_filter(props.capability, MatrixFilter::All);
            self.active_query_mut(props.capability).clear();
        }
        if let Some(srv) = open_oauth_server {
            self.open_mcp_oauth_sheet(srv);
        }
    }

    pub fn apply_header_col_interaction(
        &mut self,
        next_hovered_col: Option<String>,
        toggled_bulk_col: Option<String>,
    ) {
        self.hovered_col = next_hovered_col;
        if let Some(col_id) = toggled_bulk_col {
            if self.bulk_popover_col.as_deref() == Some(col_id.as_str()) {
                self.bulk_popover_col = None;
            } else {
                self.bulk_popover_col = Some(col_id);
            }
        }
    }

    fn render_library_agent_bar(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        columns: &[AgentColumnSpec],
        filtered_rows: &[DisplayGridRow],
        next_hovered_col: &mut Option<String>,
        toggled_bulk_col: &mut Option<String>,
    ) {
        let enabled_total = filtered_rows.iter().filter(|r| r.enabled).count();
        ui.row()
            .w_fill()
            .px(14.0)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .items_center()
            .gap(10.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .show(|ui| {
                        subtle_pill(
                            ui,
                            p,
                            format!("已启用 {enabled_total} / {}", filtered_rows.len()),
                        );
                        if columns.is_empty() {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "本机暂未检测到 AI 工具（启用后默认全局可用）",
                            );
                        } else {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "按工具批量分配：");
                            for col in columns {
                                let is_open =
                                    self.bulk_popover_col.as_deref() == Some(col.id.as_str());
                                let enabled_in_col = filtered_rows
                                    .iter()
                                    .filter(|dr| {
                                        dr.underlying_rows.iter().any(|r| {
                                            is_agent_enabled_on_assignment(&r.assignment, &col.id)
                                        })
                                    })
                                    .count();
                                let hover_bg = state_layer_hover(p, is_open);
                                let (_, resp) = ui
                                    .row()
                                    .h(26.0)
                                    .px(9.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .when(is_open, |r| {
                                        r.bg(c(p.primary_container))
                                            .border(1.0, c_alpha(p.accent, 0.35))
                                    })
                                    .when(!is_open, |r| {
                                        r.bg(c(p.elevated))
                                            .border(1.0, c(p.hairline))
                                            .hover(|s| s.bg(hover_bg))
                                    })
                                    .items_center()
                                    .gap(4.0)
                                    .show_with_response(|ui| {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            if is_open {
                                                p.on_primary_container
                                            } else {
                                                p.text_primary
                                            },
                                            &col.short_label,
                                        )
                                        .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            if is_open {
                                                p.on_primary_container
                                            } else {
                                                p.text_tertiary
                                            },
                                            format!("{enabled_in_col}"),
                                        );
                                    });
                                ui.tooltip(
                                    &resp,
                                    format!("点击批量开启或关闭「{}」的当前列表分配", col.label),
                                );
                                pointer_on_hover(ui, &resp);
                                if resp.hovered() {
                                    *next_hovered_col = Some(col.id.clone());
                                }
                                if resp.clicked() {
                                    *toggled_bulk_col = Some(col.id.clone());
                                }
                            }
                        }
                    });
            });
    }

    pub fn render_bulk_action_bar(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        columns: &[AgentColumnSpec],
        filtered_rows: &[DisplayGridRow],
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        if let Some(active_col_id) = self.bulk_popover_col.clone()
            && let Some(col_spec) = columns.iter().find(|c| c.id == active_col_id)
        {
            let col_label = col_spec.label.as_str();
            let (blur, oy, col) = overlay_shadow(p);
            let mut bulk_enable: Option<bool> = None;
            ui.row()
                .w_fill()
                .px(14.0)
                .py(9.0)
                .rounded(size::CARD_RADIUS)
                .bg(c(p.elevated))
                .border(1.0, c(p.border_strong))
                .shadow(blur, oy, col)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "批量分配「{col_label}」（作用于当前筛选的 {} 项）",
                            filtered_rows.len()
                        ),
                    )
                    .font_weight(weight(500));
                    ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                        if ui.button("全部开启").primary().clicked() {
                            bulk_enable = Some(true);
                        }
                        if ui.button("全部关闭").outline().clicked() {
                            bulk_enable = Some(false);
                        }
                        if ui.button("收起").ghost().clicked() {
                            self.bulk_popover_col = None;
                        }
                    });
                });
            if let Some(enable) = bulk_enable {
                let filtered_underlying: Vec<MatrixRow> = filtered_rows
                    .iter()
                    .flat_map(|dr| dr.underlying_rows.iter().cloned())
                    .collect();
                let all_col_ids: Vec<String> = columns.iter().map(|c| c.id.clone()).collect();
                let batch = apply_column_bulk_toggle(
                    &filtered_underlying,
                    &active_col_id,
                    &all_col_ids,
                    enable,
                );
                self.bulk_popover_col = None;
                effects.push(MatrixSideEffect::MutateRows {
                    cell_key: None,
                    batch,
                });
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Card renderer forwards props, layout flags, and deferred actions"
    )]
    fn render_assigned_item_card(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
        dr: &DisplayGridRow,
        remote_mcp_table: bool,
        effects: &mut Vec<MatrixSideEffect>,
        open_oauth_server: &mut Option<McpServerInfo>,
    ) -> Option<String> {
        let is_inspected = self.inspected_entry_id.as_deref() == Some(dr.row_id.as_str());
        let row_detached_peer = dr.is_detached_peer;
        let mut inspect_clicked = false;
        let sel_bg = c_alpha(p.primary_container, if p.is_dark() { 0.32 } else { 0.36 });

        surface_card(ui, p)
            .px(16.0)
            .py(14.0)
            .gap(10.0)
            .when(is_inspected, |card| {
                card.bg(sel_bg).border(1.0, c_alpha(p.accent, 0.45))
            })
            .hover(|s| s.border(1.0, c(p.border_strong)))
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .show(|ui| {
                        let (_, left_resp) = ui
                            .row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(12.0)
                            .show_with_response(|ui| {
                                item_icon_tile(ui, p, dr.icon, dr.enabled && !dr.is_unhealthy);
                                ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                                    ui.row().w_fill().flex_wrap().items_center().gap(7.0).show(
                                        |ui| {
                                            label(ui, type_scale::BODY, p.text_primary, &dr.title)
                                                .font_weight(weight(600));
                                            if dr.source_is_accent {
                                                info_pill(ui, p, &dr.source_chip);
                                            } else {
                                                subtle_pill(ui, p, &dr.source_chip);
                                            }
                                            if !(props.capability == Capability::Skills
                                                && dr.health_status == Status::Ok)
                                            {
                                                status_pill(
                                                    ui,
                                                    p,
                                                    dr.health_status,
                                                    &dr.health_label,
                                                );
                                            }
                                        },
                                    );
                                    label(ui, type_scale::SUB, p.text_secondary, &dr.summary_line)
                                        .w_fill()
                                        .line_clamp(2);
                                });
                            });
                        pointer_on_hover(ui, &left_resp);
                        if left_resp.clicked() {
                            inspect_clicked = true;
                        }

                        ui.row().items_center().justify_end().gap(8.0).show(|ui| {
                            if dr.oauth_needs_login
                                && let Some(srv) =
                                    props.mcp_servers.iter().find(|s| s.id == dr.row_id)
                                && ui.button("OAuth 登录").primary().clicked()
                            {
                                *open_oauth_server = Some(srv.clone());
                            } else if let Some(t_pid) = &dr.tool_plugin_id
                                && ui
                                    .button("插件设置")
                                    .icon(IconName::Settings)
                                    .ghost()
                                    .clicked()
                            {
                                effects.push(MatrixSideEffect::OpenPluginConfig {
                                    plugin_id: t_pid.clone(),
                                });
                            }

                            if !remote_mcp_table {
                                self.render_load_mode_control(ui, p, dr, effects);
                            }

                            if ui.button("详情").ghost().clicked() {
                                inspect_clicked = true;
                            }

                            self.render_enable_switch_control(ui, dr, remote_mcp_table, effects);
                        });
                    });

                if !remote_mcp_table && !props.agent_columns.is_empty() {
                    hairline_h(ui, p);
                    self.render_agent_assignment_strip(
                        ui,
                        p,
                        dr,
                        &props.agent_columns,
                        row_detached_peer,
                        effects,
                    );
                }
            });

        inspect_clicked.then(|| dr.row_id.clone())
    }

    fn render_agent_assignment_strip(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        columns: &[AgentColumnSpec],
        row_detached_peer: bool,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let enabled_cols = columns
            .iter()
            .filter(|col| {
                dr.underlying_rows
                    .iter()
                    .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id))
            })
            .count();

        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
                    .show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "生效工具");
                        for col in columns {
                            let col_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
                            let checked = dr
                                .underlying_rows
                                .iter()
                                .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id));
                            let busy_dimmed = self.cell_is_busy_dimmed(&dr.row_id, &col.id);
                            let failed_reason = self
                                .failed_cell(&dr.row_id, &col.id)
                                .map(|f| f.reason.clone());
                            let has_failed = failed_reason.is_some();
                            let incompatible: Option<&str> = if row_detached_peer && !checked {
                                Some("该远程服务器已移除，无法新增分配，可在详情中清理")
                            } else {
                                col.incompatible_reason.as_deref()
                            };
                            let hover_bg = state_layer_hover(p, checked);

                            let (_, chip_resp) = ui
                                .row()
                                .h(26.0)
                                .px(9.0)
                                .gap(4.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .when(has_failed, |r| {
                                    r.bg(c(p.error_soft)).border(1.0, c(p.error))
                                })
                                .when(!has_failed && incompatible.is_some() && !checked, |r| {
                                    r.bg(c(p.surface_container))
                                        .border(1.0, c(p.border_strong))
                                        .border_dashed()
                                })
                                .when(!has_failed && checked, |r| {
                                    r.bg(c(p.primary_container)).border(
                                        1.0,
                                        if col_hovered {
                                            c(p.accent)
                                        } else {
                                            c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.28 })
                                        },
                                    )
                                })
                                .when(!has_failed && incompatible.is_none() && !checked, |r| {
                                    r.bg(c(p.surface_container))
                                        .border(
                                            1.0,
                                            if col_hovered {
                                                c(p.accent)
                                            } else {
                                                c(p.hairline)
                                            },
                                        )
                                        .hover(|s| s.bg(hover_bg))
                                })
                                .when(busy_dimmed, |r| r.opacity(0.52))
                                .items_center()
                                .show_with_response(|ui| {
                                    if has_failed {
                                        ui.icon(IconName::Warning)
                                            .size(11.0)
                                            .text_color(c(p.error));
                                    } else if checked {
                                        ui.icon(IconName::Check)
                                            .size(11.0)
                                            .text_color(c(p.on_primary_container));
                                    }
                                    let fg = if has_failed {
                                        p.error
                                    } else if checked {
                                        p.on_primary_container
                                    } else if incompatible.is_some() {
                                        p.text_tertiary
                                    } else {
                                        p.text_secondary
                                    };
                                    label(ui, type_scale::CAPTION, fg, &col.short_label)
                                        .font_weight(weight(if checked { 600 } else { 500 }));
                                });

                            if let Some(reason) = &failed_reason {
                                ui.tooltip(&chip_resp, format!("同步失败：{reason}（点击重试）"));
                            } else if let Some(reason) = incompatible
                                && !checked
                            {
                                ui.tooltip(&chip_resp, reason);
                            } else {
                                ui.tooltip(
                                    &chip_resp,
                                    if checked {
                                        format!("点击从「{}」移除此项", col.label)
                                    } else {
                                        format!("点击同步到「{}」", col.label)
                                    },
                                );
                            }
                            pointer_on_hover(ui, &chip_resp);

                            if chip_resp.clicked() {
                                if let Some(failed) = self.failed_cell(&dr.row_id, &col.id).cloned()
                                {
                                    self.status_hint = Some(format!(
                                        "正在重试同步（上次失败：{}）",
                                        failed.reason
                                    ));
                                    effects.push(MatrixSideEffect::MutateRows {
                                        cell_key: Some((dr.row_id.clone(), col.id.clone())),
                                        batch: failed.retry_rows,
                                    });
                                } else if let Some(reason) = incompatible
                                    && !checked
                                {
                                    self.status_hint = Some(reason.to_string());
                                } else {
                                    self.status_hint = None;
                                    let all_col_ids: Vec<String> =
                                        columns.iter().map(|c| c.id.clone()).collect();
                                    let next_rows: Vec<MatrixRow> = dr
                                        .underlying_rows
                                        .iter()
                                        .cloned()
                                        .map(|mut r| {
                                            r.assignment = toggle_agent_on_assignment(
                                                &r.assignment,
                                                &col.id,
                                                &all_col_ids,
                                            );
                                            r
                                        })
                                        .collect();
                                    effects.push(MatrixSideEffect::MutateRows {
                                        cell_key: Some((dr.row_id.clone(), col.id.clone())),
                                        batch: next_rows,
                                    });
                                }
                            }
                        }
                    });

                let target_note = if !dr.enabled {
                    "已停用".to_string()
                } else if dr.is_global_targets {
                    "全部工具同步".to_string()
                } else {
                    format!("已选 {enabled_cols}/{}", columns.len())
                };
                ui.row().items_center().show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, target_note);
                });
            });
    }

    pub fn render_load_mode_control(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let next_mode = if dr.load_mode == LoadMode::Dynamic {
            LoadMode::Static
        } else {
            LoadMode::Dynamic
        };
        let is_dynamic = dr.load_mode == LoadMode::Dynamic;
        let mode_hover = state_layer_hover(p, false);

        let (_, mode_resp) = ui
            .row()
            .h(28.0)
            .px(10.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(if is_dynamic {
                p.info_soft
            } else {
                p.surface_container
            }))
            .border(
                1.0,
                if is_dynamic {
                    c_alpha(p.info, if p.is_dark() { 0.36 } else { 0.24 })
                } else {
                    c(p.hairline)
                },
            )
            .hover(|s| s.bg(mode_hover))
            .items_center()
            .show_with_response(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    if is_dynamic { p.info } else { p.text_secondary },
                    load_mode_short_label(dr.load_mode),
                )
                .font_weight(weight(600));
            });
        ui.tooltip(
            &mode_resp,
            if is_dynamic {
                "当前：按需加载（点击切换为常驻加载）"
            } else {
                "当前：常驻加载（点击切换为按需加载）"
            },
        );
        pointer_on_hover(ui, &mode_resp);
        if mode_resp.clicked() {
            let batch: Vec<MatrixRow> = dr
                .underlying_rows
                .iter()
                .cloned()
                .map(|mut r| {
                    r.assignment.load_mode = next_mode;
                    r
                })
                .collect();
            effects.push(MatrixSideEffect::MutateRows {
                cell_key: None,
                batch,
            });
        }
    }

    pub fn render_enable_switch_control(
        &self,
        ui: &mut Ui<'_>,
        dr: &DisplayGridRow,
        remote_mcp_table: bool,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let mut enabled_val = dr.enabled;
        if ui.switch(&mut enabled_val, "").changed() {
            let batch: Vec<MatrixRow> = dr
                .underlying_rows
                .iter()
                .cloned()
                .map(|mut r| {
                    r.assignment.enabled = enabled_val;
                    if remote_mcp_table && enabled_val {
                        r.assignment.targets = Targets::Global;
                    }
                    r
                })
                .collect();
            effects.push(MatrixSideEffect::MutateRows {
                cell_key: None,
                batch,
            });
        }
    }
}
