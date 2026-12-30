use std::collections::BTreeSet;

use zenpie_api::{McpServerInfo, PeerInfo, ReflectedToolInfo};
use zenpie_decl::assignments_of;
use zenpie_x::json::{Map, Value};

pub use zenpie_agent::DYNAMIC_SKILLS_ROUTER_NAME;

use crate::gateway::matrix::{
    PEER_PREFIX, find_peer_service, is_agent_enabled_on_assignment,
    parse_peer_service_assignment_id, reflected_tool_plugin_id, tool_plugin_id,
};

pub const MCP_DESCRIPTION_MAX_CHARS: usize = 250;
const MCP_DESCRIPTION_PREFIX: &str = "ZenPie MCP: ";

pub fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

pub fn normalize_and_clamp_mcp_description(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned = collapse_whitespace(raw);
    (!cleaned.is_empty() && max_chars > 0).then(|| truncate_chars(&cleaned, max_chars))
}

fn format_mcp_description(items: &[String], max_chars: usize) -> Option<String> {
    if items.is_empty() || max_chars == 0 {
        return None;
    }
    let mut out = MCP_DESCRIPTION_PREFIX.to_string();
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        let sep = if idx == 0 { "" } else { ", " };
        let tail = format!(", … (+{} more)", total - idx);
        let next_len = out.chars().count() + sep.chars().count() + item.chars().count();
        let fits = if idx + 1 == total {
            next_len <= max_chars
        } else {
            next_len + tail.chars().count() <= max_chars
        };
        if !fits {
            if idx == 0 {
                if total == 1 {
                    return Some(truncate_chars(&format!("{out}{item}"), max_chars));
                }
                let more = format!(" (+{} more)", total - 1);
                let head = truncate_chars(
                    &format!("{out}{item}"),
                    max_chars.saturating_sub(more.chars().count()),
                );
                return Some(truncate_chars(&format!("{head}{more}"), max_chars));
            }
            out.push_str(&tail);
            break;
        }
        out.push_str(sep);
        out.push_str(item);
    }
    Some(truncate_chars(&out, max_chars))
}

fn first_nonempty<'a>(cands: &[&'a str]) -> Option<&'a str> {
    cands.iter().copied().map(str::trim).find(|s| !s.is_empty())
}

pub fn build_agent_mcp_description(
    agent_id: &str,
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
) -> Option<String> {
    let rows = crate::gateway::matrix::mcp_rows_with_servers(
        mcp_hub_id,
        mcp_settings,
        mcp_servers,
        peers,
        reflected_tools,
    );
    let assigned = assignments_of(mcp_settings);
    let (mut tools, mut servers, mut peer_items) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen_ids = BTreeSet::new();
    for row in rows {
        let id = &row.assignment.id;
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        if let Some(t_pid) = tool_plugin_id(id) {
            let unified = assigned.iter().find(|a| a.id == *id);
            for t in reflected_tools
                .iter()
                .filter(|t| reflected_tool_plugin_id(t) == t_pid)
            {
                let eff = assigned
                    .iter()
                    .find(|a| a.id == t.tool_id)
                    .or(unified)
                    .or_else(|| assigned.iter().find(|a| a.id == t.name))
                    .unwrap_or(&row.assignment);
                if is_agent_enabled_on_assignment(eff, agent_id)
                    && let Some(n) =
                        first_nonempty(&[&t.name, t.title.as_deref().unwrap_or(""), &t.tool_id])
                {
                    tools.push(n.to_string());
                }
            }
        } else if let Some((pid, sid)) = parse_peer_service_assignment_id(id) {
            if is_agent_enabled_on_assignment(&row.assignment, agent_id)
                && let Some((_, svc)) = find_peer_service(peers, pid, sid)
            {
                peer_items.push(
                    first_nonempty(&[&svc.label, sid])
                        .unwrap_or(sid)
                        .to_string(),
                );
            }
        } else if !id.starts_with(PEER_PREFIX)
            && is_agent_enabled_on_assignment(&row.assignment, agent_id)
        {
            let sl = mcp_servers
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.label.as_str())
                .unwrap_or("");
            if let Some(lbl) = first_nonempty(&[&row.assignment.label, sl, id]) {
                servers.push(lbl.to_string());
            }
        }
    }
    let (mut deduped, mut seen_lc) = (Vec::new(), BTreeSet::new());
    for raw in tools.into_iter().chain(servers).chain(peer_items) {
        let norm = collapse_whitespace(&raw);
        if !norm.is_empty() && seen_lc.insert(norm.to_ascii_lowercase()) {
            deduped.push(norm);
        }
    }
    format_mcp_description(&deduped, MCP_DESCRIPTION_MAX_CHARS)
}

fn is_safe_dynamic_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != DYNAMIC_SKILLS_ROUTER_NAME
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn sanitize_dynamic_skill_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_safe_dynamic_skill_name(trimmed) {
        return Some(trimmed.to_string());
    }
    let mut out = String::with_capacity(trimmed.len().min(128));
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 128 {
            break;
        }
    }
    let cleaned = out.trim_matches('-').to_string();
    is_safe_dynamic_skill_name(&cleaned).then_some(cleaned)
}

pub fn is_safe_skill_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel != ".zenpie-managed.json"
        && !rel.contains(['\\', ':'])
        && !rel.starts_with('/')
        && !rel
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
}

pub fn sanitize_skill_files(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let out: Map<String, Value> = obj
        .iter()
        .filter_map(|(r, v)| {
            is_safe_skill_rel_path(r)
                .then(|| {
                    v.as_str()
                        .map(|t| (r.clone(), Value::String(t.to_string())))
                })
                .flatten()
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

pub fn collect_managed_skill_keep_names(
    skills: &[Value],
    dynamic_skills: &[Value],
    progressive_skills: bool,
) -> BTreeSet<String> {
    let mut keep: BTreeSet<String> = skills
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    if progressive_skills {
        if !dynamic_skills.is_empty() {
            keep.insert(DYNAMIC_SKILLS_ROUTER_NAME.to_string());
        }
    } else {
        keep.extend(dynamic_skills.iter().filter_map(|s| {
            s.get("files")
                .and_then(Value::as_object)
                .filter(|f| !f.is_empty())
                .and_then(|_| s.get("name").and_then(Value::as_str).map(str::to_string))
        }));
    }
    keep
}
