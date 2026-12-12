//! Progressive disclosure helpers for `agent.plan-sync`:
//! - `gateway.mcp_description`: compact `<= 250`-char per-agent summary of enabled MCP tool plugins,
//!   external servers, and remote peers for Turn-1 discovery before lazy connection.
//! - `dynamic_skills` + `zenpie-skills` keep-name tracking: collects `load_mode == "dynamic"` skills
//!   from `skills-hub` (inline `files`, local `<data>/skills/` bundle, `load-skill` fallback, or `path`)
//!   matching `zenpie-plugins/kit`'s `agent_skills` schema.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value, json};
use zenpie_agent::LocalHost;
use zenpie_api::{McpServerInfo, PluginInfo, PluginState, ReflectedToolInfo};
use zenpie_decl::{Assignment, assignments_of};

use crate::client::AdminClient;
use crate::matrix::{
    Capability, MatrixRow, PEER_PREFIX, default_assignment, is_agent_enabled_on_assignment,
    reflected_tool_plugin_id, rows_with_peers_and_tools, tool_plugin_id,
};

/// Maximum character length of `gateway.mcp_description` (matching `agent-pi`'s 250-char budget).
pub(crate) const MCP_DESCRIPTION_MAX_CHARS: usize = 250;
/// Managed router skill directory name synthesized by `zenpie-plugins-kit` when `dynamic_skills` is non-empty.
pub(crate) const DYNAMIC_SKILLS_ROUTER_NAME: &str = "zenpie-skills";

const MCP_DESCRIPTION_PREFIX: &str = "ZenPie MCP: ";
const MAX_DYNAMIC_SKILL_FILE_BYTES: usize = 1024 * 1024;
const MAX_DYNAMIC_SKILL_TOTAL_BYTES: usize = 4 * 1024 * 1024;
const MAX_DYNAMIC_SKILL_FILES: usize = 256;
const MAX_DYNAMIC_SKILL_DIR_DEPTH: usize = 8;

fn collapse_whitespace(raw: &str) -> String {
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

/// Normalize whitespace and clamp a `gateway.mcp_description` string to `max_chars` (returning `None` if blank).
pub(crate) fn normalize_and_clamp_mcp_description(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned = collapse_whitespace(raw);
    if cleaned.is_empty() || max_chars == 0 {
        return None;
    }
    Some(truncate_chars(&cleaned, max_chars))
}

fn format_mcp_description(items: &[String], max_chars: usize) -> Option<String> {
    if items.is_empty() || max_chars == 0 {
        return None;
    }
    let mut out = MCP_DESCRIPTION_PREFIX.to_string();
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        let sep = if idx == 0 { "" } else { ", " };
        let remaining = total.saturating_sub(idx);
        let tail_reserve = format!(", … (+{remaining} more)").chars().count();
        let next_len = out.chars().count() + sep.chars().count() + item.chars().count();
        let fits = if idx + 1 == total {
            next_len <= max_chars
        } else {
            next_len + tail_reserve <= max_chars
        };
        if !fits {
            if idx == 0 {
                if total == 1 {
                    return Some(truncate_chars(&format!("{out}{item}"), max_chars));
                }
                let more = format!(" (+{} more)", total - 1);
                let budget = max_chars.saturating_sub(more.chars().count());
                let head = truncate_chars(&format!("{out}{item}"), budget);
                return Some(truncate_chars(&format!("{head}{more}"), max_chars));
            }
            out.push_str(&format!(", … (+{remaining} more)"));
            break;
        }
        out.push_str(sep);
        out.push_str(item);
    }
    Some(truncate_chars(&out, max_chars))
}

/// Build a compact `<= 250`-char MCP capability summary assigned to `agent_id` for `gateway.mcp_description`.
///
/// Lists active extended tool plugins' callable tool names first, followed by enabled external MCP server
/// labels and assigned remote peer display names, omitting disabled/detached entries and entries outside
/// this agent's assignment targets.
pub(crate) fn build_agent_mcp_description(
    agent_id: &str,
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[(String, String)],
    reflected_tools: &[ReflectedToolInfo],
) -> Option<String> {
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
        let fallback_label = if srv.label.trim().is_empty() {
            srv.id.as_str()
        } else {
            srv.label.trim()
        };
        let assignment = match assigned.iter().find(|a| a.id == srv.id) {
            Some(a) if a.label.trim().is_empty() => Assignment {
                label: fallback_label.to_string(),
                ..a.clone()
            },
            Some(a) => a.clone(),
            None => default_assignment(&srv.id, fallback_label),
        };
        rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: mcp_hub_id.to_string(),
            assignment,
        });
    }

    let mut tool_items: Vec<String> = Vec::new();
    let mut server_items: Vec<String> = Vec::new();
    let mut peer_items: Vec<String> = Vec::new();
    let mut seen_row_ids = BTreeSet::new();

    for row in rows {
        let id = row.assignment.id.clone();
        if !seen_row_ids.insert(id.clone()) {
            continue;
        }
        if let Some(t_pid) = tool_plugin_id(&id) {
            let plugin_tools: Vec<&ReflectedToolInfo> = reflected_tools
                .iter()
                .filter(|t| reflected_tool_plugin_id(t) == t_pid)
                .collect();
            if plugin_tools.is_empty() {
                continue;
            }
            let unified_assignment = assigned.iter().find(|a| a.id == id);
            for tool in plugin_tools {
                let effective = assigned
                    .iter()
                    .find(|a| a.id == tool.tool_id)
                    .or(unified_assignment)
                    .or_else(|| assigned.iter().find(|a| a.id == tool.name))
                    .unwrap_or(&row.assignment);
                if !is_agent_enabled_on_assignment(effective, agent_id) {
                    continue;
                }
                let raw_name = if !tool.name.trim().is_empty() {
                    tool.name.trim()
                } else if let Some(title) = tool
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    title
                } else {
                    tool.tool_id.trim()
                };
                if !raw_name.is_empty() {
                    tool_items.push(raw_name.to_string());
                }
            }
        } else if let Some(peer_id) = id.strip_prefix(PEER_PREFIX) {
            if !is_agent_enabled_on_assignment(&row.assignment, agent_id) {
                continue;
            }
            let Some((_, peer_name)) = peers.iter().find(|(pid, _)| pid == peer_id) else {
                continue;
            };
            let label = if !peer_name.trim().is_empty() {
                peer_name.trim()
            } else {
                peer_id
            };
            peer_items.push(label.to_string());
        } else {
            if !is_agent_enabled_on_assignment(&row.assignment, agent_id) {
                continue;
            }
            let srv = mcp_servers.iter().find(|s| s.id == id);
            let label = if !row.assignment.label.trim().is_empty() {
                row.assignment.label.trim()
            } else if let Some(s) = srv
                && !s.label.trim().is_empty()
            {
                s.label.trim()
            } else {
                id.as_str()
            };
            if !label.is_empty() {
                server_items.push(label.to_string());
            }
        }
    }

    let mut deduped = Vec::new();
    let mut seen_lower = BTreeSet::new();
    for raw in tool_items.into_iter().chain(server_items).chain(peer_items) {
        let norm = collapse_whitespace(&raw);
        if norm.is_empty() {
            continue;
        }
        if seen_lower.insert(norm.to_ascii_lowercase()) {
            deduped.push(norm);
        }
    }

    format_mcp_description(&deduped, MCP_DESCRIPTION_MAX_CHARS)
}

pub(super) async fn load_agent_mcp_description(
    admin: &AdminClient,
    cached_plugins: Option<&[PluginInfo]>,
    agent_id: &str,
) -> Option<String> {
    let fetched;
    let plugins = match cached_plugins {
        Some(list) => list,
        None => {
            fetched = admin.plugins().await.ok()?;
            &fetched
        }
    };
    let mcp_hub_id = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.as_str())?;

    let (settings_res, servers_res, peers_res, tools_res) = tokio::join!(
        admin.settings(mcp_hub_id, "default"),
        admin.mcp_servers(),
        admin.peers(),
        admin.mcp_tools(),
    );
    let mcp_settings = settings_res.unwrap_or(Value::Null);
    let mcp_servers = servers_res.unwrap_or_default();
    let peers: Vec<(String, String)> = peers_res
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let name = if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name
            };
            (p.id, name)
        })
        .collect();
    let reflected_tools = tools_res.map(|r| r.tools).unwrap_or_default();

    build_agent_mcp_description(
        agent_id,
        mcp_hub_id,
        &mcp_settings,
        &mcp_servers,
        &peers,
        &reflected_tools,
    )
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

fn sanitize_dynamic_skill_name(raw: &str) -> Option<String> {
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

fn is_safe_skill_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel != ".zenpie-managed.json"
        && !rel.contains('\\')
        && !rel.starts_with('/')
        && !rel.contains(':')
        && !rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn sanitize_skill_files(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for (rel, val) in obj {
        if is_safe_skill_rel_path(rel)
            && let Some(text) = val.as_str()
        {
            out.insert(rel.clone(), Value::String(text.to_string()));
        }
    }
    (!out.is_empty()).then_some(out)
}

fn walk_local_skill_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    remaining_bytes: &mut usize,
    out: &mut Map<String, Value>,
) {
    if depth > MAX_DYNAMIC_SKILL_DIR_DEPTH
        || out.len() >= MAX_DYNAMIC_SKILL_FILES
        || *remaining_bytes == 0
    {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= MAX_DYNAMIC_SKILL_FILES || *remaining_bytes == 0 {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.is_empty() || name_str.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{prefix}/{name_str}")
        };
        if !is_safe_skill_rel_path(&rel) {
            continue;
        }
        if ft.is_dir() {
            walk_local_skill_dir(&entry.path(), &rel, depth + 1, remaining_bytes, out);
        } else if ft.is_file() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let len = meta.len() as usize;
            if len > MAX_DYNAMIC_SKILL_FILE_BYTES || len > *remaining_bytes {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                *remaining_bytes = remaining_bytes.saturating_sub(text.len());
                out.insert(rel, Value::String(text));
            }
        }
    }
}

fn collect_local_skill_files(skills_root: &Path, rel_dir: &str) -> Option<Map<String, Value>> {
    let trimmed = rel_dir.trim().trim_end_matches('/');
    if !is_safe_skill_rel_path(trimmed) {
        return None;
    }
    let mut target = skills_root.to_path_buf();
    for seg in trimmed.split('/') {
        target.push(seg);
    }
    if !target.is_dir() {
        return None;
    }
    let mut remaining = MAX_DYNAMIC_SKILL_TOTAL_BYTES;
    let mut out = Map::new();
    walk_local_skill_dir(&target, "", 0, &mut remaining, &mut out);
    (!out.is_empty()).then_some(out)
}

fn extract_dynamic_skill_pairs(index: &Value, skills_root: Option<&Path>) -> Vec<(String, Value)> {
    let mut seen_names = BTreeSet::new();
    let mut out = Vec::new();
    let Some(items) = index.get("skills").and_then(Value::as_array) else {
        return out;
    };
    for skill in items {
        if skill.get("load_mode").and_then(Value::as_str) != Some("dynamic") {
            continue;
        }
        let Some(orig_id) = skill
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                skill
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        else {
            continue;
        };
        let Some(name) = sanitize_dynamic_skill_name(orig_id) else {
            continue;
        };
        if !seen_names.insert(name.clone()) {
            continue;
        }
        let description = skill
            .get("description")
            .or_else(|| skill.get("summary"))
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        let raw_path = skill
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));

        let files = skill
            .get("files")
            .and_then(Value::as_object)
            .and_then(sanitize_skill_files)
            .or_else(|| {
                let root = skills_root?;
                collect_local_skill_files(root, raw_path.unwrap_or(orig_id))
            });

        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(name));
        if let Some(desc) = description {
            obj.insert("description".into(), Value::String(desc));
        }
        if let Some(bundle) = files {
            obj.insert("files".into(), Value::Object(bundle));
        } else if let Some(rel) = raw_path {
            let path_value = match skills_root {
                Some(root) if is_safe_skill_rel_path(rel.trim_end_matches('/')) => {
                    let mut p = root.to_path_buf();
                    for seg in rel.trim_end_matches('/').split('/') {
                        p.push(seg);
                    }
                    p.push("SKILL.md");
                    p.to_string_lossy().replace('\\', "/")
                }
                _ => rel.to_string(),
            };
            obj.insert("path".into(), Value::String(path_value));
        }
        out.push((orig_id.to_string(), Value::Object(obj)));
    }
    out
}

/// Extract `load_mode == "dynamic"` skills from `skills-hub.list-index` into `plan-sync` `dynamic_skills[]` items,
/// resolving bundled files from inline `files` or `<skills_root>/<path>` when available.
#[cfg(test)]
pub(crate) fn extract_dynamic_skills_with_root(
    index: &Value,
    skills_root: Option<&Path>,
) -> Vec<Value> {
    extract_dynamic_skill_pairs(index, skills_root)
        .into_iter()
        .map(|(_, val)| val)
        .collect()
}

/// Pure extractor for `dynamic_skills[]` without filesystem probing.
#[cfg(test)]
pub(crate) fn extract_dynamic_skills(index: &Value) -> Vec<Value> {
    extract_dynamic_skills_with_root(index, None)
}

/// Compute the set of managed skill directory names that must be retained during sync.
///
/// Includes all static skills plus `"zenpie-skills"` whenever `dynamic_skills` is non-empty;
/// omitting `"zenpie-skills"` when `dynamic_skills` becomes empty automatically schedules stale
/// router skill cleanup in `remove_skills`.
pub(crate) fn collect_managed_skill_keep_names(
    skills: &[Value],
    dynamic_skills: &[Value],
) -> BTreeSet<String> {
    let mut keep_names: BTreeSet<String> = skills
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    if !dynamic_skills.is_empty() {
        keep_names.insert(DYNAMIC_SKILLS_ROUTER_NAME.to_string());
    }
    keep_names
}

pub(super) async fn load_dynamic_skills_from_index(host: &LocalHost, index: &Value) -> Vec<Value> {
    let skills_root = host.dirs().data.join("skills");
    let mut pairs = extract_dynamic_skill_pairs(index, Some(&skills_root));
    for (orig_id, val) in &mut pairs {
        let Some(obj) = val.as_object_mut() else {
            continue;
        };
        if obj.contains_key("files") {
            continue;
        }
        if let Ok(loaded) = host
            .call_skills("load-skill", json!({"skill-id": orig_id}))
            .await
            && let Some(body) = loaded
                .get("body")
                .and_then(Value::as_str)
                .filter(|b| !b.trim().is_empty())
        {
            let mut files = Map::new();
            files.insert("SKILL.md".into(), Value::String(body.to_string()));
            obj.insert("files".into(), Value::Object(files));
            obj.remove("path");
        }
    }
    pairs.into_iter().map(|(_, val)| val).collect()
}
