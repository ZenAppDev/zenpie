//! 「已添加」二维 AI 工具激活矩阵行模型计算与空态入口（`ui/matrix/app_grid.rs`）。
//!
//! - 顶部三段式头部与搜索/筛选位于 `ui/matrix/mcp_header.rs`
//! - 统一圆角表格与单行渲染位于 `ui/matrix/grid_rows.rs`。

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{McpServerInfo, PeerHealth, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode};

use super::skill_meta::cached_skill_meta;
use super::{MatrixPageTab, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{
    Capability, MatrixFilter, MatrixRow, PEER_PREFIX, TOOL_PREFIX, assignment_is_unassigned,
    find_peer_service, friendly_tool_plugin_label, merge_tool_assignments,
    parse_peer_service_assignment_id, peer_display_name, reflected_tool_plugin_id,
    reflected_tool_summary, strip_removed_peer_suffix, tool_plugin_id, unified_tool_assignment_id,
};
use crate::pages::Status;
use crate::tokens::type_scale;
use crate::ui::components::{c, empty_state_card, label, scroll_column, tonal_section, weight};

pub(super) const AGENT_COL_W: f32 = 108.0;
pub(super) const TABLE_LOAD_MODE_COL_W: f32 = 96.0;
pub(super) const TABLE_SWITCH_COL_W: f32 = 96.0;
pub(super) const TABLE_ROW_PX: f32 = 20.0;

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
    pub(super) is_detached_peer: bool,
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
    } else if server.is_some_and(|s| s.oauth.as_ref().is_some_and(|o| o.enabled || o.signed_in)) {
        ("OAuth", true)
    } else {
        ("HTTP", false)
    }
}

pub(super) fn mcp_oauth_row_status(
    oauth: &zenpie_api::McpServerOAuthInfo,
    now_secs: u64,
) -> Option<(Status, String, bool)> {
    if !oauth.enabled && !oauth.signed_in {
        return None;
    }
    if oauth.dead || oauth.keys.iter().any(|k| k.health == "invalid") {
        return Some((Status::Error, "OAuth 已过期".into(), true));
    }
    if !oauth.signed_in {
        return Some((Status::Warn, "OAuth 待登录".into(), true));
    }
    if oauth.retry_at.is_some_and(|retry| retry > now_secs) {
        return Some((Status::Warn, "OAuth 续期冷却".into(), true));
    }
    None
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
    failed_row_ids: &[&str],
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
        let has_cell_err = failed_row_ids.contains(&id);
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
                        .any(|r| failed_row_ids.contains(&r.assignment.id.as_str()))
                        || failed_row_ids.contains(&canonical_id.as_str());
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
                        is_detached_peer: false,
                    });
                } else if let Some((peer_id, service_id)) = parse_peer_service_assignment_id(id) {
                    let active_match = find_peer_service(&props.peers, peer_id, service_id);
                    let peer_ref = props.peers.iter().find(|p| p.id == peer_id);
                    let peer_probing =
                        peer_ref.is_some_and(|p| p.enabled && p.health == PeerHealth::Probing);
                    let peer_offline =
                        peer_ref.is_some_and(|p| p.enabled && p.health == PeerHealth::Unreachable);
                    let detached = active_match.is_none() && !peer_probing && !peer_offline;
                    let peer_name = peer_ref.map(peer_display_name).unwrap_or(peer_id);
                    let display_title = match active_match {
                        Some((_, svc)) if !svc.label.trim().is_empty() => {
                            svc.label.trim().to_string()
                        }
                        _ => {
                            let cleaned = strip_removed_peer_suffix(&title);
                            if cleaned.is_empty() {
                                service_id.to_string()
                            } else {
                                cleaned.to_string()
                            }
                        }
                    };
                    let (health_status, health_label, is_unhealthy) = if has_cell_err {
                        (Status::Error, "同步失败".into(), true)
                    } else if let Some((peer, svc)) = active_match {
                        let tool_cnt = svc.tool_count.max(svc.tools.len());
                        match peer.health {
                            PeerHealth::Probing => (Status::Idle, "探测中…".into(), false),
                            PeerHealth::Unreachable => (Status::Error, "服务器离线".into(), true),
                            PeerHealth::Degraded => (Status::Warn, "连接降级".into(), true),
                            PeerHealth::Online if !row.assignment.enabled => {
                                (Status::Idle, "已停用".into(), false)
                            }
                            PeerHealth::Online if tool_cnt > 0 => {
                                (Status::Ok, format!("{tool_cnt} 个工具"), false)
                            }
                            PeerHealth::Online => (Status::Ok, "正常".into(), false),
                            _ => (Status::Idle, "探测中…".into(), false),
                        }
                    } else if peer_probing {
                        (Status::Idle, "探测中…".into(), false)
                    } else if peer_offline {
                        (Status::Error, "服务器离线".into(), true)
                    } else {
                        (Status::Error, "已移除".into(), true)
                    };
                    let summary_line = match active_match {
                        Some((peer, svc)) => {
                            if let Some(ep) = svc
                                .endpoint
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                ep.to_string()
                            } else if service_id.starts_with(TOOL_PREFIX) {
                                let tool_cnt = svc.tool_count.max(svc.tools.len());
                                if tool_cnt > 0 {
                                    format!(
                                        "来自远程服务器「{peer_name}」的扩展工具 · {tool_cnt} 个接口"
                                    )
                                } else {
                                    format!("来自远程服务器「{peer_name}」的扩展工具")
                                }
                            } else {
                                format!("来自远程服务器「{peer_name}」（{}）", peer.inference_url)
                            }
                        }
                        None if peer_probing => {
                            format!("正在连接远程服务器「{peer_name}」并获取服务目录…")
                        }
                        None if peer_offline => {
                            let url = peer_ref.map_or("", |p| p.inference_url.as_str());
                            if url.is_empty() {
                                format!("远程服务器「{peer_name}」当前离线")
                            } else {
                                format!("远程服务器「{peer_name}」当前离线（{url}）")
                            }
                        }
                        None if peer_ref.is_none() => {
                            format!("远程服务器「{peer_id}」已从列表移除")
                        }
                        None => format!("远程服务器「{peer_name}」当前未提供此 MCP 服务"),
                    };
                    let icon = if service_id.starts_with(TOOL_PREFIX) {
                        IconName::Wrench
                    } else {
                        IconName::Server
                    };
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        icon,
                        title: display_title,
                        source_chip: format!("远程 · {peer_name}"),
                        source_is_accent: !detached,
                        summary_line,
                        health_status,
                        health_label,
                        is_unhealthy,
                        is_unassigned,
                        enabled: row.assignment.enabled,
                        load_mode: row.assignment.load_mode,
                        is_detached_peer: detached,
                    });
                } else if id.starts_with(PEER_PREFIX) {
                    continue;
                } else {
                    let srv = props.mcp_servers.iter().find(|s| s.id == id);
                    let (source_chip, source_is_accent) = mcp_server_chip(srv);
                    let test_res = props.mcp_test_results.get(id);
                    let now_secs = zenpie_x::now_unix_secs();
                    let oauth_issue = srv
                        .and_then(|s| s.oauth.as_ref())
                        .and_then(|o| mcp_oauth_row_status(o, now_secs));
                    let oauth_signed_in = srv
                        .and_then(|s| s.oauth.as_ref())
                        .is_some_and(|o| o.signed_in && !o.dead);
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
                    } else if let Some(oauth_st) = oauth_issue {
                        oauth_st
                    } else if test_res.is_some_and(|r| !r.ok) {
                        (Status::Error, "连接异常".into(), true)
                    } else if missing_keys && !oauth_signed_in {
                        (Status::Warn, "待填密钥".into(), true)
                    } else if !row.assignment.enabled {
                        (Status::Idle, "已停用".into(), false)
                    } else if let Some(res) = test_res {
                        let lbl = match res.tool_count {
                            Some(n) => format!("{n} 个工具"),
                            None if oauth_signed_in => "OAuth 已授权".into(),
                            None => "正常".into(),
                        };
                        (Status::Ok, lbl, false)
                    } else if oauth_signed_in {
                        (Status::Ok, "OAuth 已授权".into(), false)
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
                        is_detached_peer: false,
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
                    is_detached_peer: false,
                });
            }
        }
    }
    out
}

impl MatrixWorkbenchState {
    pub(super) fn render_app_grid_with_rows(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
        precomputed_rows: Option<Vec<DisplayGridRow>>,
    ) {
        let p = &props.palette;
        let cap = props.capability;
        let filter = if cap == Capability::Mcp
            && !props.workspace_is_local
            && self.active_filter(cap) == MatrixFilter::Unassigned
        {
            MatrixFilter::All
        } else {
            self.active_filter(cap)
        };

        let all_display_rows = precomputed_rows.unwrap_or_else(|| {
            let failed_row_ids: Vec<&str> = self
                .failed_cells
                .keys()
                .map(|(rid, _)| rid.as_str())
                .collect();
            compute_display_rows(props, &failed_row_ids)
        });

        let has_any_rows = !all_display_rows.is_empty();
        let filtered_rows: Vec<DisplayGridRow> = {
            let query = self.active_query(cap);
            all_display_rows
                .into_iter()
                .filter(|r| match filter {
                    MatrixFilter::All => true,
                    MatrixFilter::Unhealthy => r.is_unhealthy,
                    MatrixFilter::Unassigned => r.is_unassigned,
                })
                .filter(|r| {
                    matches_terms(
                        query,
                        &[&r.row_id, &r.title, &r.source_chip, &r.summary_line],
                    )
                })
                .collect()
        };

        let mut open_paste_prefill: Option<Option<String>> = None;
        let mut switch_to_directory = false;
        let mut inspect_entry_id: Option<String> = None;

        let show_external_skills = cap == Capability::Skills
            && props.workspace_is_local
            && (!props.external_skills.is_empty() || props.external_skills_loading);

        if !has_any_rows {
            if show_external_skills {
                scroll_column(ui).pt(4.0).gap(14.0).children(|ui| {
                    tonal_section(ui, p)
                        .p(16.0)
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.column().w_fill().min_w(220.0).gap(2.0).children(|ui| {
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
                                            "可直接点击下方「挪入共管（推荐）」接管本机已有技能，或前往「技能市场」/ 点击「手动添加」导入 GitHub 仓库。",
                                        );
                                    });
                                    ui.row().items_center().gap(8.0).children(|ui| {
                                        if ui.button("浏览市场").outline().clicked() {
                                            switch_to_directory = true;
                                        }
                                        if ui.button("手动添加").ghost().clicked() {
                                            open_paste_prefill = Some(None);
                                        }
                                    });
                                });
                        });
                    self.render_external_skills_section(ui, p, props);
                });
            } else {
                ui.column().w_fill().pt(4.0).children(|ui| {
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
                            if props.workspace_is_local {
                                "前往「技能市场」一键浏览精选开源技能与社区目录，或点击「手动添加」粘贴 owner/repo 仓库地址。"
                            } else {
                                "当前远程服务器尚未安装任何技能。可在「技能市场」挑选并审阅后安装到该服务器，或点击「手动添加」粘贴 owner/repo 仓库地址。"
                            }
                        } else if props.workspace_is_local {
                            "默认不预装任何 MCPs。可在「MCP市场」按需添加远程 MCPs、点击「手动添加」粘贴 HTTP/stdio 配置，或在「插件管理」安装工具插件后自动出现在此列表。"
                        } else {
                            "当前远程服务器尚未添加任何 MCPs。可在「MCP市场」添加 HTTP / SSE 远程 MCPs，或点击「手动添加」粘贴远程服务配置。"
                        },
                        |ui| {
                            ui.row().items_center().gap(10.0).children(|ui| {
                                if ui.button("浏览市场").primary().clicked() {
                                    switch_to_directory = true;
                                }
                                if ui.button("手动添加").outline().clicked() {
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

        self.render_unified_table(
            ui,
            p,
            props,
            &filtered_rows,
            filter,
            show_external_skills,
            effects,
            &mut inspect_entry_id,
            &mut switch_to_directory,
        );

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
