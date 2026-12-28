use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, put};
use zenpie_api::{
    Assignment, CapabilityPluginDto, LoadMode, MatrixCapability, MatrixRowDto, MatrixSnapshotDto,
    PluginState, ReflectedToolInfo, SaveMatrixBatchRequest, SkillOriginKind, SkillOriginMeta,
    Targets, paths,
};
use zenpie_decl::assignments_of;
use zenpie_host::Slot;
use zenpie_x::json::{Value, json};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

pub const PEER_PREFIX: &str = "peer:";
pub const TOOL_PREFIX: &str = "tool:";
const DETACHED_PLUGIN_SUFFIX: &str = "（插件未启用）";
const REMOVED_PEER_SUFFIX: &str = "（已移除）";

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

fn io_err(e: impl std::fmt::Display) -> AdminError {
    AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
}

fn strip_suffix_rep<'a>(label: &'a str, suffix: &str) -> &'a str {
    let mut s = label.trim();
    while let Some(r) = s.strip_suffix(suffix) {
        s = r.trim();
    }
    s
}

fn strip_detached_plugin_suffix(label: &str) -> &str {
    strip_suffix_rep(label, DETACHED_PLUGIN_SUFFIX)
}

fn strip_removed_peer_suffix(label: &str) -> &str {
    strip_suffix_rep(label, REMOVED_PEER_SUFFIX)
}

fn canonical_agent_id(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix("agent-").unwrap_or(t).to_ascii_lowercase()
}

pub(crate) fn is_agent_enabled_on_assignment(assignment: &Assignment, agent_id: &str) -> bool {
    let needle = canonical_agent_id(agent_id);
    assignment.enabled
        && !needle.is_empty()
        && match &assignment.targets {
            Targets::Global => true,
            Targets::Specific { agents } => agents.iter().any(|a| canonical_agent_id(a) == needle),
            _ => false,
        }
}

pub(crate) fn tool_plugin_id(id: &str) -> Option<&str> {
    id.trim()
        .strip_prefix(TOOL_PREFIX)?
        .split("::")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn unified_tool_assignment_id(plugin_id: &str) -> String {
    format!("{TOOL_PREFIX}{}", plugin_id.trim())
}

pub(crate) fn parse_peer_service_assignment_id(id: &str) -> Option<(&str, &str)> {
    let (p, s) = id.trim().strip_prefix(PEER_PREFIX)?.split_once('/')?;
    let (p, s) = (p.trim(), s.trim());
    (!p.is_empty() && !s.is_empty()).then_some((p, s))
}

pub(crate) fn peer_service_assignment_id(peer_id: &str, service_id: &str) -> String {
    format!("{PEER_PREFIX}{}/{}", peer_id.trim(), service_id.trim())
}

pub(crate) fn reflected_tool_plugin_id(tool: &ReflectedToolInfo) -> &str {
    let t = tool.plugin_id.trim();
    if t.is_empty() {
        tool_plugin_id(&tool.tool_id).unwrap_or_default()
    } else {
        t
    }
}

fn legacy_bare_names_for_plugin_tools(
    plugin_id: &str,
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<String> {
    let target = plugin_id.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let mut names = Vec::new();
    for t in reflected_tools
        .iter()
        .filter(|t| reflected_tool_plugin_id(t) == target)
    {
        let n = t.name.trim();
        if !n.is_empty() && !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    }
    names
}

fn server_id_set(settings: &Value) -> BTreeSet<String> {
    settings
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

pub(crate) fn find_peer_service<'a>(
    peers: &'a [zenpie_api::PeerInfo],
    peer_id: &str,
    service_id: &str,
) -> Option<(
    &'a zenpie_api::PeerInfo,
    &'a zenpie_api::FederationMcpService,
)> {
    let p = peers.iter().find(|p| p.id == peer_id && p.enabled)?;
    Some((p, p.mcp_services.iter().find(|s| s.id == service_id)?))
}

fn default_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        id: id.into(),
        label: label.into(),
        enabled: true,
        targets: Targets::Global,
        load_mode: LoadMode::Static,
    }
}

fn unassigned(id: &str, label: &str) -> Assignment {
    Assignment {
        enabled: !(id.starts_with(TOOL_PREFIX) || id.starts_with(PEER_PREFIX)),
        ..default_assignment(id, label)
    }
}

fn assignment_for_entry(
    assigned: &[Assignment],
    id: &str,
    fallback_label: &str,
    missing: fn(&str, &str) -> Assignment,
) -> Assignment {
    match assigned.iter().find(|a| a.id == id) {
        Some(a) if a.label.trim().is_empty() => Assignment {
            label: fallback_label.into(),
            ..a.clone()
        },
        Some(a) => a.clone(),
        None => missing(id, fallback_label),
    }
}

fn friendly_tool_plugin_label(plugin_id: &str, tools: &[&ReflectedToolInfo]) -> String {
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
        let title = single.title.as_deref().map(str::trim).unwrap_or("");
        if !title.is_empty() {
            return title.into();
        }
        let name = single.name.trim();
        if !name.is_empty() {
            return name.into();
        }
    }
    plugin_id.strip_prefix("tools-").unwrap_or(plugin_id).into()
}

fn merge_tool_assignments(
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

fn upsert_assignment_with_tools(
    settings: &mut Value,
    assignment: Assignment,
    reflected: &[ReflectedToolInfo],
) -> Assignment {
    let mut clean = assignment;
    if tool_plugin_id(&clean.id).is_some() {
        clean.label = strip_detached_plugin_suffix(&clean.label).into();
    } else if clean.id.starts_with(PEER_PREFIX) {
        clean.label = strip_removed_peer_suffix(&clean.label).into();
    }
    let mut list = assignments_of(settings);
    if let Some(t_pid) = tool_plugin_id(&clean.id)
        && clean.id == unified_tool_assignment_id(t_pid)
    {
        let prefix = format!("{TOOL_PREFIX}{t_pid}::");
        let bare = legacy_bare_names_for_plugin_tools(t_pid, reflected);
        let server_ids = server_id_set(settings);
        list.retain(|a| {
            !a.id.starts_with(&prefix) && (server_ids.contains(&a.id) || !bare.contains(&a.id))
        });
    }
    match list.iter_mut().find(|a| a.id == clean.id) {
        Some(slot) => *slot = clean.clone(),
        None => list.push(clean.clone()),
    }
    if !settings.is_object() {
        *settings = json!({});
    }
    settings["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
    clean
}

fn remove_assignment_with_tools(
    settings: &mut Value,
    entry_id: &str,
    reflected: &[ReflectedToolInfo],
) {
    let target = entry_id.trim();
    if target.is_empty() {
        return;
    }
    let mut list = assignments_of(settings);
    if let Some(t_pid) = tool_plugin_id(target) {
        let bare = legacy_bare_names_for_plugin_tools(t_pid, reflected);
        let server_ids = server_id_set(settings);
        list.retain(|a| {
            a.id != target
                && tool_plugin_id(&a.id) != Some(t_pid)
                && (server_ids.contains(&a.id) || !bare.contains(&a.id))
        });
    } else {
        list.retain(|a| a.id != target);
    }
    if !settings.is_object() {
        *settings = json!({});
    }
    settings["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
}

fn active_mcp_hub_id(s: &Shared) -> Option<String> {
    s.bus
        .active(Slot::Mcp)
        .map(|a| a.plugin_id)
        .or_else(|| s.active_slot_plugin_id(Slot::Mcp))
        .filter(|id| !id.trim().is_empty())
}

fn resolve_mcp_hub_id(s: &Shared, requested: &str) -> Result<String, AdminError> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    active_mcp_hub_id(s).ok_or_else(|| bad_req("尚未启用 MCP 核心组件"))
}

fn resolve_skills_hub_id(s: &Shared, requested: &str) -> Result<String, AdminError> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    match &s.local_host {
        Some(host) => host.active_skills_plugin(),
        None => super::remote_agent::resolve_skills_plugin_id_from_disk(s),
    }
    .filter(|id| !id.trim().is_empty())
    .ok_or_else(|| bad_req("尚未启用技能库核心组件"))
}

pub(crate) fn mcp_rows_with_servers(
    plugin_id: &str,
    settings: &Value,
    servers: &[zenpie_api::McpServerInfo],
    peers: &[zenpie_api::PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRowDto> {
    let assigned = assignments_of(settings);
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut server_ids = server_id_set(settings);
    for srv in servers {
        server_ids.insert(srv.id.clone());
        if !seen.insert(srv.id.clone()) {
            continue;
        }
        let label = if srv.label.trim().is_empty() {
            &srv.id
        } else {
            &srv.label
        };
        rows.push(MatrixRowDto {
            capability: MatrixCapability::Mcp,
            plugin_id: plugin_id.into(),
            assignment: assignment_for_entry(&assigned, &srv.id, label, default_assignment),
        });
    }
    let mut tool_order: Vec<&str> = Vec::new();
    let mut tools_by_plugin: std::collections::HashMap<&str, Vec<&ReflectedToolInfo>> =
        std::collections::HashMap::new();
    for tool in reflected_tools {
        let pid = reflected_tool_plugin_id(tool);
        if pid.is_empty() {
            continue;
        }
        tools_by_plugin
            .entry(pid)
            .or_insert_with(|| {
                tool_order.push(pid);
                Vec::new()
            })
            .push(tool);
    }
    for tpid in tool_order {
        let tools = &tools_by_plugin[tpid];
        let label = friendly_tool_plugin_label(tpid, tools);
        let aid = unified_tool_assignment_id(tpid);
        let matching: Vec<&Assignment> = assigned
            .iter()
            .filter(|a| {
                tool_plugin_id(&a.id) == Some(tpid)
                    || (!server_ids.contains(&a.id) && tools.iter().any(|t| t.name == a.id))
            })
            .collect();
        for m in &matching {
            seen.insert(m.id.clone());
        }
        if seen.insert(aid.clone()) || !matching.is_empty() {
            let prefer = tools.len() > 1 || matching.iter().any(|a| a.id.contains("::"));
            rows.push(MatrixRowDto {
                capability: MatrixCapability::Mcp,
                plugin_id: plugin_id.into(),
                assignment: merge_tool_assignments(&aid, &label, &matching, prefer),
            });
        }
    }
    for peer in peers.iter().filter(|p| p.enabled) {
        for svc in &peer.mcp_services {
            let aid = peer_service_assignment_id(&peer.id, &svc.id);
            if seen.insert(aid.clone()) {
                let label = if svc.label.trim().is_empty() {
                    &svc.id
                } else {
                    &svc.label
                };
                rows.push(MatrixRowDto {
                    capability: MatrixCapability::Mcp,
                    plugin_id: plugin_id.into(),
                    assignment: assignment_for_entry(&assigned, &aid, label, unassigned),
                });
            }
        }
    }
    for a in assigned {
        if seen.insert(a.id.clone()) {
            rows.push(MatrixRowDto {
                capability: MatrixCapability::Mcp,
                plugin_id: plugin_id.into(),
                assignment: a,
            });
        }
    }
    rows
}

fn format_skill_display_path(raw: Option<&str>, fallback: String) -> String {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) if p.starts_with("skills/") => p.to_string(),
        Some(p) => format!("skills/{p}"),
        None => fallback,
    }
}

pub(crate) fn load_skill_meta_from_disk(s: &Shared) -> BTreeMap<String, SkillOriginMeta> {
    let mut out = BTreeMap::new();
    let lock_bytes = std::fs::read(super::remote_agent::skills_lock_path(s)).ok();
    let lock_val: Value = lock_bytes
        .and_then(|b| zenpie_x::json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    if let Some(entries) = lock_val.get("skills").and_then(Value::as_object) {
        for (id, v) in entries {
            let repo = v
                .get("repository")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let sha = v
                .get("commit_sha")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let source_label = v
                .get("source_label")
                .and_then(Value::as_str)
                .map(str::to_string);
            let summary = v
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let display_path = format_skill_display_path(
                v.get("path").and_then(Value::as_str),
                format!("skills/{id}"),
            );
            out.insert(
                id.clone(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Remote {
                        source_label,
                        repository: repo,
                        commit_sha: sha,
                    },
                    display_path,
                    summary,
                },
            );
        }
    }
    let settings_skills: Option<Vec<Value>> = if let Some(host) = &s.local_host
        && let Some(skills_id) = host.active_skills_plugin()
    {
        host.settings(&skills_id, "default")
            .get("skills")
            .and_then(Value::as_array)
            .cloned()
    } else if let Ok(map) = super::remote_agent::read_agent_settings_map(s)
        && let Some(skills_id) = super::remote_agent::resolve_skills_plugin_id(s, &map)
    {
        map.get(&skills_id)
            .and_then(|v| v.get("default"))
            .and_then(|d| d.get("skills"))
            .and_then(Value::as_array)
            .cloned()
    } else {
        None
    };
    if let Some(items) = settings_skills {
        for item in items {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            if out.contains_key(id) {
                continue;
            }
            let summary = item
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let display_path = format_skill_display_path(
                item.get("path").and_then(Value::as_str),
                format!("skills/local/{id}"),
            );
            out.insert(
                id.to_string(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Local,
                    display_path,
                    summary,
                },
            );
        }
    }
    let local_dir = super::remote_agent::skills_local_dir(s);
    if let Ok(rd) = std::fs::read_dir(&local_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || name.eq_ignore_ascii_case(zenpie_agent::DYNAMIC_SKILLS_ROUTER_NAME)
                || out.contains_key(&name)
                || !entry.path().is_dir()
            {
                continue;
            }
            out.insert(
                name.clone(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Local,
                    display_path: format!("skills/local/{name}"),
                    summary: String::new(),
                },
            );
        }
    }
    out
}

pub(crate) async fn build_matrix_snapshot(s: &Arc<Shared>) -> MatrixSnapshotDto {
    let plugins = s.plugin_infos();
    let mut capabilities = Vec::new();
    for p in &plugins {
        if let Some(slot) = p
            .slots
            .iter()
            .find(|sl| sl.slot == "mcp" || sl.slot == "skills")
        {
            capabilities.push(CapabilityPluginDto {
                id: p.id.clone(),
                name: p.name.clone(),
                slot: slot.slot.clone(),
                active: matches!(p.state, PluginState::Active { .. }),
            });
        }
    }
    let mut rows = Vec::new();
    let cfg = s.config();
    let reflected = super::tools_reflect::list_reflected_tools(State(Arc::clone(s)))
        .await
        .0
        .tools;
    let servers = super::mcp_servers::list_servers(State(Arc::clone(s)))
        .await
        .map(|j| j.0)
        .unwrap_or_default();
    let peers = s.list_peers();
    if let Some(mcp_id) = active_mcp_hub_id(s) {
        let settings = super::state::synthesize_router_settings(&cfg, &s.bus, &mcp_id, "default");
        rows.extend(mcp_rows_with_servers(
            &mcp_id, &settings, &servers, &peers, &reflected,
        ));
    }
    if let Some(host) = &s.local_host {
        if let Some(skills_id) = host.active_skills_plugin() {
            let settings = host.settings(&skills_id, "default");
            let assigned = assignments_of(&settings);
            let mut seen = BTreeSet::new();
            if let Some(items) = settings.get("skills").and_then(Value::as_array) {
                for item in items {
                    let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    else {
                        continue;
                    };
                    if !seen.insert(id.to_string()) {
                        continue;
                    }
                    let lbl = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id);
                    rows.push(MatrixRowDto {
                        capability: MatrixCapability::Skills,
                        plugin_id: skills_id.clone(),
                        assignment: assignment_for_entry(&assigned, id, lbl, unassigned),
                    });
                }
            }
            for a in assigned {
                if seen.insert(a.id.clone()) {
                    rows.push(MatrixRowDto {
                        capability: MatrixCapability::Skills,
                        plugin_id: skills_id.clone(),
                        assignment: a,
                    });
                }
            }
        }
    } else if let Ok(remote) = {
        let _guard = s
            .remote_agent_io_lock
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        super::remote_agent::collect_skills_snapshot(s)
    } {
        let skills_id = super::remote_agent::resolve_skills_plugin_id_from_disk(s)
            .unwrap_or_else(|| "skills".to_string());
        let mut seen = BTreeSet::new();
        for sk in &remote.skills {
            if !seen.insert(sk.id.clone()) {
                continue;
            }
            let lbl = if sk.name.trim().is_empty() {
                sk.id.as_str()
            } else {
                sk.name.as_str()
            };
            rows.push(MatrixRowDto {
                capability: MatrixCapability::Skills,
                plugin_id: skills_id.clone(),
                assignment: assignment_for_entry(
                    &remote.assignments,
                    &sk.id,
                    lbl,
                    default_assignment,
                ),
            });
        }
        for a in remote.assignments {
            if seen.insert(a.id.clone()) {
                rows.push(MatrixRowDto {
                    capability: MatrixCapability::Skills,
                    plugin_id: skills_id.clone(),
                    assignment: a,
                });
            }
        }
    }
    let agents = if let Some(host) = &s.local_host {
        host.detected_agent_ids()
    } else {
        Vec::new()
    };
    let skill_meta = load_skill_meta_from_disk(s);
    MatrixSnapshotDto {
        capabilities,
        rows,
        agents,
        reflected_tools: reflected,
        skill_meta,
    }
}

async fn apply_matrix_rows(
    s: &Arc<Shared>,
    rows: Vec<MatrixRowDto>,
) -> Result<Vec<MatrixRowDto>, AdminError> {
    let needs_reflected = rows.iter().any(|r| {
        r.capability == MatrixCapability::Mcp && tool_plugin_id(&r.assignment.id).is_some()
    });
    let reflected = if needs_reflected {
        super::tools_reflect::list_reflected_tools(State(Arc::clone(s)))
            .await
            .0
            .tools
    } else {
        Vec::new()
    };
    let mut saved_rows: Vec<Option<MatrixRowDto>> = vec![None; rows.len()];
    let mut mcp_updates: Vec<(usize, String, Assignment)> = Vec::new();
    let mut skills_updates: Vec<(usize, String, Assignment)> = Vec::new();
    for (idx, row) in rows.into_iter().enumerate() {
        match row.capability {
            MatrixCapability::Mcp => {
                let plugin_id = resolve_mcp_hub_id(s, &row.plugin_id)?;
                mcp_updates.push((idx, plugin_id, row.assignment));
            }
            MatrixCapability::Skills => {
                let plugin_id = resolve_skills_hub_id(s, &row.plugin_id)?;
                skills_updates.push((idx, plugin_id, row.assignment));
            }
        }
    }
    let mcp_changed = !mcp_updates.is_empty();
    if mcp_changed {
        let mut mcp_saved = Vec::with_capacity(mcp_updates.len());
        s.mutate_config("mcp.matrix", |cfg| {
            cfg.plugin_settings.remove("");
            for (idx, plugin_id, item) in &mcp_updates {
                let entry = cfg
                    .plugin_settings
                    .entry(plugin_id.clone())
                    .or_default()
                    .entry("default".into())
                    .or_insert_with(|| json!({}));
                let saved_item = upsert_assignment_with_tools(entry, item.clone(), &reflected);
                mcp_saved.push((*idx, plugin_id.clone(), saved_item));
            }
            Ok(())
        })?;
        for (idx, plugin_id, saved_item) in mcp_saved {
            saved_rows[idx] = Some(MatrixRowDto {
                capability: MatrixCapability::Mcp,
                plugin_id,
                assignment: saved_item,
            });
        }
    }
    let skills_changed = !skills_updates.is_empty();
    if skills_changed {
        if let Some(host) = &s.local_host {
            let mut by_plugin: BTreeMap<String, Vec<(usize, Assignment)>> = BTreeMap::new();
            for (idx, plugin_id, item) in skills_updates {
                by_plugin.entry(plugin_id).or_default().push((idx, item));
            }
            for (plugin_id, items) in by_plugin {
                let mut settings = host.settings(&plugin_id, "default");
                let mut batch_saved = Vec::with_capacity(items.len());
                for (idx, item) in items {
                    let saved_item = upsert_assignment_with_tools(&mut settings, item, &[]);
                    batch_saved.push((idx, saved_item));
                }
                host.set_settings(&plugin_id, "default", settings)
                    .map_err(|e| bad_req(e.to_string()))?;
                for (idx, saved_item) in batch_saved {
                    saved_rows[idx] = Some(MatrixRowDto {
                        capability: MatrixCapability::Skills,
                        plugin_id: plugin_id.clone(),
                        assignment: saved_item,
                    });
                }
            }
        } else {
            let _guard = s
                .remote_agent_io_lock
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let mut current = super::remote_agent::read_agent_settings_map(s)?;
            current.remove("");
            let mut batch_saved = Vec::with_capacity(skills_updates.len());
            for (idx, plugin_id, item) in skills_updates {
                let entry = current
                    .entry(plugin_id.clone())
                    .or_insert_with(|| json!({}));
                let def = entry
                    .as_object_mut()
                    .ok_or_else(|| bad_req("skills 设置格式异常"))?
                    .entry("default".to_string())
                    .or_insert_with(|| json!({}));
                let saved_item = upsert_assignment_with_tools(def, item, &[]);
                batch_saved.push((idx, plugin_id, saved_item));
            }
            let bytes = zenpie_x::json::to_vec_pretty(&Value::Object(current))
                .map_err(|e| bad_req(e.to_string()))?;
            zenpie_x::atomic_write_restricted(&super::remote_agent::agent_settings_path(s), &bytes)
                .map_err(io_err)?;
            for (idx, plugin_id, saved_item) in batch_saved {
                saved_rows[idx] = Some(MatrixRowDto {
                    capability: MatrixCapability::Skills,
                    plugin_id,
                    assignment: saved_item,
                });
            }
        }
    }
    if mcp_changed {
        s.emit("mcp.changed", json!({"matrix": true}));
    }
    if skills_changed {
        s.emit("skills.changed", json!({"matrix": true}));
    }
    Ok(saved_rows.into_iter().flatten().collect())
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::MATRIX, get(get_matrix))
        .route(paths::MATRIX_ROWS_BATCH, put(save_batch))
        .route(
            "/api/v1/matrix/{capability}/{entry_id}",
            delete(remove_entry),
        )
}

async fn get_matrix(State(s): State<Arc<Shared>>) -> Json<MatrixSnapshotDto> {
    Json(build_matrix_snapshot(&s).await)
}

async fn save_batch(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SaveMatrixBatchRequest>,
) -> AdminResult<Vec<MatrixRowDto>> {
    Ok(Json(apply_matrix_rows(&s, req.rows).await?))
}

async fn remove_entry(
    State(s): State<Arc<Shared>>,
    Path((cap_raw, entry_id)): Path<(String, String)>,
) -> AdminResult<Value> {
    let cap = MatrixCapability::parse(&cap_raw)
        .ok_or_else(|| bad_req(format!("未知能力类型 `{cap_raw}`")))?;
    match cap {
        MatrixCapability::Mcp => {
            if let Some(mcp_id) = active_mcp_hub_id(&s) {
                let reflected = if tool_plugin_id(&entry_id).is_some() {
                    super::tools_reflect::list_reflected_tools(State(Arc::clone(&s)))
                        .await
                        .0
                        .tools
                } else {
                    Vec::new()
                };
                s.mutate_config("mcp.matrix_removed", |cfg| {
                    cfg.plugin_settings.remove("");
                    if let Some(entry) = cfg
                        .plugin_settings
                        .get_mut(&mcp_id)
                        .and_then(|m| m.get_mut("default"))
                    {
                        remove_assignment_with_tools(entry, &entry_id, &reflected);
                    }
                    Ok(())
                })?;
                s.emit("mcp.changed", json!({"removed": entry_id}));
            }
        }
        MatrixCapability::Skills => {
            if let Some(host) = &s.local_host {
                if let Some(skills_id) = host.active_skills_plugin() {
                    let mut settings = host.settings(&skills_id, "default");
                    remove_assignment_with_tools(&mut settings, &entry_id, &[]);
                    host.set_settings(&skills_id, "default", settings)
                        .map_err(|e| bad_req(e.to_string()))?;
                    s.emit("skills.changed", json!({"removed": entry_id}));
                }
            } else {
                let _guard = s
                    .remote_agent_io_lock
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut current = super::remote_agent::read_agent_settings_map(&s)?;
                current.remove("");
                if let Some(skills_id) = super::remote_agent::resolve_skills_plugin_id(&s, &current)
                    && let Some(def) = current
                        .get_mut(&skills_id)
                        .and_then(Value::as_object_mut)
                        .and_then(|m| m.get_mut("default"))
                {
                    remove_assignment_with_tools(def, &entry_id, &[]);
                    let bytes = zenpie_x::json::to_vec_pretty(&Value::Object(current))
                        .map_err(|e| bad_req(e.to_string()))?;
                    zenpie_x::atomic_write_restricted(
                        &super::remote_agent::agent_settings_path(&s),
                        &bytes,
                    )
                    .map_err(io_err)?;
                    s.emit("skills.changed", json!({"removed": entry_id}));
                }
            }
        }
    }
    Ok(Json(json!({"ok": true})))
}
