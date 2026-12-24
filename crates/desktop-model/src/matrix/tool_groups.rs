use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{FederationMcpService, McpServerInfo, PeerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};

use super::catalog::non_empty_or;
use super::{
    Capability, MatrixRow, assignment_for_entry, assignment_is_unassigned, canonical_agent_id,
    default_assignment, rows_with_peers_and_tools, unassigned,
};

pub const PEER_PREFIX: &str = "peer:";
pub const TOOL_PREFIX: &str = "tool:";
pub const DETACHED_PLUGIN_SUFFIX: &str = "（插件未启用）";
pub const REMOVED_PEER_SUFFIX: &str = "（已移除）";

fn strip_suffix_rep<'a>(label: &'a str, suffix: &str) -> &'a str {
    let mut s = label.trim();
    while let Some(r) = s.strip_suffix(suffix) {
        s = r.trim();
    }
    s
}

pub fn strip_removed_peer_suffix(label: &str) -> &str {
    strip_suffix_rep(label, REMOVED_PEER_SUFFIX)
}
pub fn strip_detached_plugin_suffix(label: &str) -> &str {
    strip_suffix_rep(label, DETACHED_PLUGIN_SUFFIX)
}

pub fn parse_peer_service_assignment_id(id: &str) -> Option<(&str, &str)> {
    let (p, s) = id.trim().strip_prefix(PEER_PREFIX)?.split_once('/')?;
    let (p, s) = (p.trim(), s.trim());
    (!p.is_empty() && !s.is_empty()).then_some((p, s))
}

pub fn peer_service_assignment_id(peer_id: &str, service_id: &str) -> String {
    format!("{PEER_PREFIX}{}/{}", peer_id.trim(), service_id.trim())
}

pub fn peer_display_name(peer: &PeerInfo) -> &str {
    non_empty_or(&peer.name, &peer.id)
}

pub fn find_peer_service<'a>(
    peers: &'a [PeerInfo],
    peer_id: &str,
    service_id: &str,
) -> Option<(&'a PeerInfo, &'a FederationMcpService)> {
    let p = peers.iter().find(|p| p.id == peer_id && p.enabled)?;
    Some((p, p.mcp_services.iter().find(|s| s.id == service_id)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMcpCapability {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub is_tool_plugin: bool,
}

pub fn tool_plugin_id(assignment_id: &str) -> Option<&str> {
    assignment_id
        .trim()
        .strip_prefix(TOOL_PREFIX)?
        .split("::")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn unified_tool_assignment_id(plugin_id: &str) -> String {
    format!("{TOOL_PREFIX}{}", plugin_id.trim())
}

pub fn reflected_tool_plugin_id(tool: &ReflectedToolInfo) -> &str {
    let t = tool.plugin_id.trim();
    if t.is_empty() {
        tool_plugin_id(&tool.tool_id).unwrap_or_default()
    } else {
        t
    }
}

pub(super) fn plugin_tools_for<'a>(
    tools: &'a [ReflectedToolInfo],
    pid: &str,
) -> Vec<&'a ReflectedToolInfo> {
    tools
        .iter()
        .filter(|t| reflected_tool_plugin_id(t) == pid)
        .collect()
}

pub fn legacy_bare_names_for_plugin_tools(
    plugin_id: &str,
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<String> {
    let target = plugin_id.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let mut names = Vec::new();
    for t in plugin_tools_for(reflected_tools, target) {
        let n = t.name.trim();
        if !n.is_empty() && !names.iter().any(|x| x == n) {
            names.push(n.into());
        }
    }
    names
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NormalizedToolGroup {
    pub id: String,
    pub plugin_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detached: bool,
    pub assignment: Assignment,
    #[serde(default)]
    pub legacy_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct NormalizedToolGroupsReply {
    #[serde(default)]
    pub groups: Vec<NormalizedToolGroup>,
    #[serde(default)]
    pub normalized_assignments: Vec<Assignment>,
}

pub fn build_tool_groups_normalize_call(
    settings: &Value,
    reflected_tools: &[ReflectedToolInfo],
    upsert: Option<&Assignment>,
    legacy_ids: &[String],
) -> Value {
    let tools_json: Vec<Value> = reflected_tools
        .iter()
        .map(|t| {
            json!({
                "plugin_id": t.plugin_id, "tool_id": t.tool_id, "plugin_name": t.plugin_name,
                "plugin_description": t.plugin_description, "category_label": t.category_label,
                "name": t.name, "title": t.title, "description": t.description,
            })
        })
        .collect();
    let mut call = json!({ "action": "mcp-tool-groups-normalize", "settings": settings, "reflected_tools": tools_json });
    if let Some(up) = upsert
        && let Ok(v) = zenpie_x::json::to_value(up)
    {
        call["upsert"] = v;
    }
    if !legacy_ids.is_empty() {
        call["legacy_ids"] = json!(legacy_ids);
    }
    call
}

pub fn parse_tool_groups_normalize_response(val: &Value) -> Option<NormalizedToolGroupsReply> {
    let reply: NormalizedToolGroupsReply = zenpie_x::json::from_value(val.clone()).ok()?;
    if reply.groups.is_empty() && reply.normalized_assignments.is_empty() {
        val.get("normalized_assignments")?;
    }
    Some(reply)
}

fn single_tool_name(t: &ReflectedToolInfo) -> String {
    non_empty_or(t.title.as_deref().unwrap_or(""), t.name.trim()).into()
}

pub fn friendly_tool_plugin_label(
    plugin_id: &str,
    plugin_name: &str,
    tools: &[&ReflectedToolInfo],
) -> String {
    let cleaned = strip_detached_plugin_suffix(plugin_name);
    if !cleaned.is_empty() && cleaned != plugin_id {
        return cleaned.into();
    }
    if let Some(cat) = tools.iter().find_map(|t| {
        t.category_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) {
        return cat.into();
    }
    if let Some(pn) = tools.iter().find_map(|t| {
        let s = strip_detached_plugin_suffix(&t.plugin_name);
        (!s.is_empty() && s != plugin_id).then_some(s)
    }) {
        return pn.into();
    }
    if let [single] = tools {
        return single_tool_name(single);
    }
    plugin_id.strip_prefix("tools-").unwrap_or(plugin_id).into()
}

pub fn reflected_tool_summary(_plugin_id: &str, tools: &[&ReflectedToolInfo]) -> String {
    if tools.is_empty() {
        return "所属扩展工具插件当前未启用，可在右侧详情中打开插件配置或移除旧条目".into();
    }
    if let Some(d) = tools
        .iter()
        .map(|t| t.plugin_description.trim())
        .find(|s| !s.is_empty())
    {
        return d.into();
    }
    match tools {
        [s] => {
            let sn = single_tool_name(s);
            non_empty_or(&s.description, non_empty_or(&s.plugin_name, &sn)).into()
        }
        many => format!(
            "包含 {} 等 {} 项能力，一次分配同步生效",
            many.iter()
                .map(|t| single_tool_name(t))
                .collect::<Vec<_>>()
                .join("、"),
            many.len()
        ),
    }
}

pub fn merge_tool_assignments(
    canonical_id: &str,
    default_label: &str,
    candidates: &[&Assignment],
    prefer_unified_label: bool,
) -> Assignment {
    if candidates.is_empty() {
        return unassigned(canonical_id, default_label);
    }
    let prefix = format!("{canonical_id}::");
    let per_tool: Vec<&Assignment> = candidates
        .iter()
        .copied()
        .filter(|a| a.id.starts_with(&prefix))
        .collect();
    let exact = candidates.iter().copied().find(|a| a.id == canonical_id);
    if per_tool.is_empty()
        && let Some(e) = exact
    {
        let cleaned = strip_detached_plugin_suffix(&e.label);
        let label = if cleaned.is_empty() || prefer_unified_label {
            default_label
        } else {
            cleaned
        };
        return Assignment {
            id: canonical_id.into(),
            label: label.into(),
            ..e.clone()
        };
    }
    let pool = if per_tool.is_empty() {
        candidates.to_vec()
    } else {
        per_tool
    };
    let enabled = pool.iter().any(|a| a.enabled);
    let active: Vec<&Assignment> = if enabled {
        pool.into_iter().filter(|a| a.enabled).collect()
    } else {
        pool
    };
    let targets = if active.iter().any(|a| matches!(a.targets, Targets::Global)) {
        Targets::Global
    } else {
        let mut union = BTreeSet::new();
        for a in &active {
            if let Targets::Specific { agents } = &a.targets {
                union.extend(
                    agents
                        .iter()
                        .map(|x| canonical_agent_id(x))
                        .filter(|x| !x.is_empty()),
                );
            }
        }
        Targets::Specific {
            agents: union.into_iter().collect(),
        }
    };
    let load_mode = if active.iter().any(|a| a.load_mode == LoadMode::Dynamic) {
        LoadMode::Dynamic
    } else {
        LoadMode::Static
    };
    let label = if prefer_unified_label {
        default_label.into()
    } else {
        exact
            .into_iter()
            .chain(active)
            .map(|a| strip_detached_plugin_suffix(&a.label))
            .find(|s| !s.is_empty())
            .unwrap_or(default_label)
            .into()
    };
    Assignment {
        id: canonical_id.into(),
        label,
        enabled,
        targets,
        load_mode,
    }
}

pub fn mcp_rows_with_servers(
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    let mut rows = rows_with_peers_and_tools(
        Capability::Mcp,
        mcp_hub_id,
        mcp_settings,
        peers,
        reflected_tools,
    );
    let assigned = assignments_of(mcp_settings);
    for srv in mcp_servers {
        if rows.iter().any(|r| r.assignment.id == srv.id) {
            continue;
        }
        rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: mcp_hub_id.into(),
            assignment: assignment_for_entry(
                &assigned,
                &srv.id,
                non_empty_or(&srv.label, &srv.id),
                default_assignment,
            ),
        });
    }
    rows
}

pub fn active_mcp_capabilities(
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
    known_agents: &[String],
) -> Vec<ActiveMcpCapability> {
    let rows = mcp_rows_with_servers(
        mcp_hub_id,
        mcp_settings,
        mcp_servers,
        peers,
        reflected_tools,
    );
    let (mut out, mut seen) = (Vec::new(), BTreeSet::new());
    for row in rows {
        if assignment_is_unassigned(&row.assignment, known_agents) {
            continue;
        }
        let id = row.assignment.id;
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(t_pid) = tool_plugin_id(&id) {
            let tools = plugin_tools_for(reflected_tools, t_pid);
            if tools.is_empty() {
                continue;
            }
            let pname = tools
                .iter()
                .map(|t| t.plugin_name.trim())
                .find(|s| !s.is_empty())
                .unwrap_or("");
            let cleaned = strip_detached_plugin_suffix(&row.assignment.label);
            let label = if cleaned.is_empty() {
                friendly_tool_plugin_label(t_pid, pname, &tools)
            } else {
                cleaned.into()
            };
            let detail = reflected_tool_summary(t_pid, &tools);
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: true,
            });
        } else if let Some((pid, sid)) = parse_peer_service_assignment_id(&id) {
            let Some((peer, svc)) = find_peer_service(peers, pid, sid) else {
                continue;
            };
            let label = non_empty_or(
                &svc.label,
                non_empty_or(strip_removed_peer_suffix(&row.assignment.label), sid),
            )
            .into();
            let detail = svc
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || format!("远程服务器 · {}", peer_display_name(peer)),
                    str::to_string,
                );
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: false,
            });
        } else if !id.starts_with(PEER_PREFIX) {
            let srv = mcp_servers.iter().find(|s| s.id == id);
            let label = non_empty_or(
                &row.assignment.label,
                non_empty_or(srv.map_or("", |s| s.label.as_str()), &id),
            )
            .into();
            let detail = srv
                .map(McpServerInfo::endpoint)
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: false,
            });
        }
    }
    out
}
