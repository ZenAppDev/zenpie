#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::collections::BTreeSet;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_api::McpServerInfo;
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub use zenpie_api::{
    DETACHED_PLUGIN_SUFFIX, REMOVED_PEER_SUFFIX, peer_service_assignment_id,
    strip_detached_plugin_suffix,
};
pub use zenpie_api::{
    PEER_PREFIX, TOOL_PREFIX, find_peer_service, friendly_tool_plugin_label,
    merge_tool_assignments, parse_peer_service_assignment_id, reflected_tool_plugin_id,
    strip_removed_peer_suffix, tool_plugin_id, unified_tool_assignment_id,
};
use zenpie_api::{PeerInfo, ReflectedToolInfo};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_decl::assignments_of;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_x::json::Value;

use super::catalog::non_empty_or;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::{
    Capability, MatrixRow, assignment_for_entry, assignment_is_unassigned, default_assignment,
    rows_with_peers_and_tools,
};

pub fn peer_display_name(peer: &PeerInfo) -> &str {
    non_empty_or(&peer.name, &peer.id)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMcpCapability {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub is_tool_plugin: bool,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn plugin_tools_for<'a>(
    tools: &'a [ReflectedToolInfo],
    pid: &str,
) -> Vec<&'a ReflectedToolInfo> {
    tools
        .iter()
        .filter(|t| reflected_tool_plugin_id(t) == pid)
        .collect()
}

fn single_tool_name(t: &ReflectedToolInfo) -> String {
    non_empty_or(t.title.as_deref().unwrap_or(""), t.name.trim()).into()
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

#[cfg(any(target_os = "windows", target_os = "macos"))]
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

#[cfg(any(target_os = "windows", target_os = "macos"))]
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
