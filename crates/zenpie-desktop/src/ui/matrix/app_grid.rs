use super::skill_meta::cached_skill_meta;
use super::{MatrixPageTab, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{empty_state_card, scroll_column};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::matrix::{
    Capability, MatrixFilter, MatrixRow, PEER_PREFIX, TOOL_PREFIX, assignment_is_unassigned,
    find_peer_service, friendly_tool_plugin_label, merge_tool_assignments,
    parse_peer_service_assignment_id, peer_display_name, reflected_tool_plugin_id,
    reflected_tool_summary, strip_removed_peer_suffix, tool_plugin_id, unified_tool_assignment_id,
};
use desktop_model::pages::Status;
use std::collections::BTreeSet;
use zenpie_api::{McpServerInfo, PeerHealth, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignedEntryKind {
    McpServer,
    ToolPlugin,
    RemotePeer,
    Skill,
}

#[derive(Clone)]
pub struct DisplayGridRow {
    pub row_id: String,
    pub underlying_rows: Vec<MatrixRow>,
    pub kind: AssignedEntryKind,
    pub icon: IconName,
    pub title: String,
    pub source_chip: String,
    pub source_is_accent: bool,
    pub summary_line: String,
    pub health_status: Status,
    pub health_label: String,
    pub is_unhealthy: bool,
    pub is_unassigned: bool,
    pub enabled: bool,
    pub load_mode: LoadMode,
    pub is_global_targets: bool,
    pub is_detached_peer: bool,
    pub oauth_needs_login: bool,
    pub tool_plugin_id: Option<String>,
}

pub fn matches_terms(query: &str, fields: &[&str]) -> bool {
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

pub fn mcp_server_chip(server: Option<&McpServerInfo>) -> (&'static str, bool) {
    let is_curated = server
        .and_then(|s| s.source.as_ref())
        .and_then(|src| src.get("registry").or_else(|| src.get("source")))
        .and_then(zenpie_api::json::Value::as_str)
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

pub fn mcp_oauth_row_status(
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

pub fn reflected_tool_visuals(tool: Option<&ReflectedToolInfo>) -> (IconName, String, bool) {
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

pub fn tools_for_plugin<'a>(
    reflected_tools: &'a [ReflectedToolInfo],
    plugin_id: &str,
) -> Vec<&'a ReflectedToolInfo> {
    reflected_tools
        .iter()
        .filter(|t| reflected_tool_plugin_id(t) == plugin_id)
        .collect()
}

pub fn compute_display_rows(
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
                    let is_global_targets = matches!(merged.targets, Targets::Global);
                    out.push(DisplayGridRow {
                        row_id: canonical_id,
                        underlying_rows: normalized_underlying,
                        kind: AssignedEntryKind::ToolPlugin,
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
                        is_global_targets,
                        is_detached_peer: false,
                        oauth_needs_login: false,
                        tool_plugin_id: Some(t_pid.to_string()),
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
                        IconName::Cloud
                    };
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        kind: AssignedEntryKind::RemotePeer,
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
                        is_global_targets: matches!(row.assignment.targets, Targets::Global),
                        is_detached_peer: detached,
                        oauth_needs_login: false,
                        tool_plugin_id: None,
                    });
                } else if id.starts_with(PEER_PREFIX) {
                    continue;
                } else {
                    let srv = props.mcp_servers.iter().find(|s| s.id == id);
                    let (source_chip, source_is_accent) = mcp_server_chip(srv);
                    let test_res = props.mcp_test_results.get(id);
                    let now_secs = desktop_model::util::now_unix_secs();
                    let oauth_issue = srv
                        .and_then(|s| s.oauth.as_ref())
                        .and_then(|o| mcp_oauth_row_status(o, now_secs));
                    let oauth_needs_login = srv
                        .and_then(|s| s.oauth.as_ref())
                        .is_some_and(|o| o.enabled && (!o.signed_in || o.dead));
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
                    let icon = if srv.is_some_and(|s| s.command.is_some()) {
                        IconName::Terminal
                    } else {
                        IconName::Server
                    };
                    out.push(DisplayGridRow {
                        row_id: row.assignment.id.clone(),
                        underlying_rows: vec![row.clone()],
                        kind: AssignedEntryKind::McpServer,
                        icon,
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
                        is_global_targets: matches!(row.assignment.targets, Targets::Global),
                        is_detached_peer: false,
                        oauth_needs_login,
                        tool_plugin_id: None,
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
                    kind: AssignedEntryKind::Skill,
                    icon: if meta.is_remote() {
                        IconName::Sparkle
                    } else {
                        IconName::FileText
                    },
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
                    is_global_targets: matches!(row.assignment.targets, Targets::Global),
                    is_detached_peer: false,
                    oauth_needs_login: false,
                    tool_plugin_id: None,
                });
            }
        }
    }
    out
}

impl MatrixWorkbenchState {
    pub fn render_app_grid_with_rows(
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
                let ext_count = props.external_skills.len();
                let mut open_external_drawer = false;
                scroll_column(ui).pt(4.0).gap(12.0).show(|ui| {
                    self.render_external_skills_banner(ui, p, props);
                    empty_state_card(
                        ui,
                        p,
                        IconName::Sparkle,
                        "还没有纳入 ZenPie 共管的技能",
                        "点击上方「审阅并纳管」批量接管本机已有技能，或前往「精选市场」一键挑选常用开源技能。",
                        |ui| {
                            ui.row().flex_wrap().items_center().gap(10.0).show(|ui| {
                                let review_label = if ext_count > 0 {
                                    format!("审阅并纳管 ({ext_count})")
                                } else {
                                    "查看本机技能".into()
                                };
                                if ui.button(review_label).primary().clicked() {
                                    open_external_drawer = true;
                                }
                                if ui
                                    .button("浏览精选市场")
                                    .icon(IconName::Sparkle)
                                    .outline()
                                    .clicked()
                                {
                                    switch_to_directory = true;
                                }
                                if ui.button("手动添加").ghost().clicked() {
                                    open_paste_prefill = Some(None);
                                }
                            });
                        },
                    );
                });
                if open_external_drawer {
                    self.open_external_skills_drawer();
                }
            } else {
                ui.column().w_fill().pt(4.0).show(|ui| {
                    empty_state_card(
                        ui,
                        p,
                        if cap == Capability::Skills {
                            IconName::Sparkle
                        } else {
                            IconName::Server
                        },
                        if cap == Capability::Skills {
                            "还没有安装任何技能"
                        } else {
                            "还没有配置任何 MCPs"
                        },
                        if cap == Capability::Skills {
                            if props.workspace_is_local {
                                "前往「精选市场」浏览官方精选与社区技能并安全审阅安装，或点击「手动添加」导入任意 GitHub 仓库。"
                            } else {
                                "当前远程服务器尚未安装任何技能。可在「精选市场」审阅安装到该服务器，或点击「手动添加」导入仓库。"
                            }
                        } else if props.workspace_is_local {
                            "默认不预装外部 MCPs。前往「精选市场」一键接入 GitHub、Context7、Notion、Figma 等精选服务，或点击「手动添加」粘贴配置。"
                        } else {
                            "当前远程服务器尚未配置任何 MCPs。可在「精选市场」添加 HTTP / SSE 远程服务，或点击「手动添加」导入配置。"
                        },
                        |ui| {
                            ui.row().items_center().gap(10.0).show(|ui| {
                                if ui
                                    .button("浏览精选市场")
                                    .icon(IconName::Sparkle)
                                    .primary()
                                    .clicked()
                                {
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
