use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, put};
use serde_json::{Value, json};
use zenpie_api::{
    Assignment, CapabilityPluginDto, LoadMode, MatrixCapability, MatrixRowDto, MatrixSnapshotDto,
    PluginState, SaveMatrixBatchRequest, SkillOriginKind, SkillOriginMeta, Targets, paths,
};
use zenpie_decl::assignments_of;
use zenpie_host::Slot;

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

pub const PEER_PREFIX: &str = "peer:";
pub const TOOL_PREFIX: &str = "tool:";

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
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
    id.strip_prefix(TOOL_PREFIX)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn parse_peer_service_assignment_id(id: &str) -> Option<(&str, &str)> {
    let (p, s) = id.trim().strip_prefix(PEER_PREFIX)?.split_once('/')?;
    let (p, s) = (p.trim(), s.trim());
    (!p.is_empty() && !s.is_empty()).then_some((p, s))
}

pub(crate) fn peer_service_assignment_id(peer_id: &str, service_id: &str) -> String {
    format!("{PEER_PREFIX}{}/{}", peer_id.trim(), service_id.trim())
}

pub(crate) fn reflected_tool_plugin_id(tool: &zenpie_api::ReflectedToolInfo) -> &str {
    tool.plugin_id.trim()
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

pub(crate) fn mcp_rows_with_servers(
    plugin_id: &str,
    settings: &Value,
    servers: &[zenpie_api::McpServerInfo],
    peers: &[zenpie_api::PeerInfo],
    reflected_tools: &[zenpie_api::ReflectedToolInfo],
) -> Vec<MatrixRowDto> {
    let assigned = assignments_of(settings);
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for srv in servers {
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
    let mut tool_plugins: BTreeMap<String, String> = BTreeMap::new();
    for t in reflected_tools {
        let pid = reflected_tool_plugin_id(t);
        if !pid.is_empty() {
            tool_plugins
                .entry(pid.to_string())
                .or_insert_with(|| pid.strip_prefix("tools-").unwrap_or(pid).to_string());
        }
    }
    for (tpid, label) in tool_plugins {
        let aid = format!("{TOOL_PREFIX}{tpid}");
        if seen.insert(aid.clone()) {
            rows.push(MatrixRowDto {
                capability: MatrixCapability::Mcp,
                plugin_id: plugin_id.into(),
                assignment: assignment_for_entry(&assigned, &aid, &label, unassigned),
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
            out.insert(
                id.clone(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Remote {
                        source_label,
                        repository: repo,
                        commit_sha: sha,
                    },
                    display_path: format!("skills/remote/{id}"),
                    summary,
                },
            );
        }
    }
    let local_dir = super::remote_agent::skills_local_dir(s);
    if let Ok(rd) = std::fs::read_dir(&local_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || out.contains_key(&name) || !entry.path().is_dir() {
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
    if let Some(mcp_id) = s.bus.active(Slot::Mcp).map(|a| a.plugin_id) {
        let settings = super::state::synthesize_router_settings(&cfg, &s.bus, &mcp_id, "default");
        rows.extend(mcp_rows_with_servers(
            &mcp_id, &settings, &servers, &peers, &reflected,
        ));
    }
    if let Some(host) = &s.local_host
        && let Some(skills_id) = host.active_skills_plugin()
    {
        let settings = host.settings(&skills_id, "default");
        for a in assignments_of(&settings) {
            rows.push(MatrixRowDto {
                capability: MatrixCapability::Skills,
                plugin_id: skills_id.clone(),
                assignment: a,
            });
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
    let mut mcp_changed = false;
    let mut skills_changed = false;
    for row in &rows {
        match row.capability {
            MatrixCapability::Mcp => {
                let plugin_id = row.plugin_id.clone();
                let item = row.assignment.clone();
                s.mutate_config("mcp.matrix", |cfg| {
                    let entry = cfg
                        .plugin_settings
                        .entry(plugin_id)
                        .or_default()
                        .entry("default".into())
                        .or_insert_with(|| json!({}));
                    let mut list = assignments_of(entry);
                    match list.iter_mut().find(|a| a.id == item.id) {
                        Some(slot) => *slot = item,
                        None => list.push(item),
                    }
                    if !entry.is_object() {
                        *entry = json!({});
                    }
                    entry["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
                    Ok(())
                })?;
                mcp_changed = true;
            }
            MatrixCapability::Skills => {
                if let Some(host) = &s.local_host {
                    let mut settings = host.settings(&row.plugin_id, "default");
                    let mut list = assignments_of(&settings);
                    match list.iter_mut().find(|a| a.id == row.assignment.id) {
                        Some(slot) => *slot = row.assignment.clone(),
                        None => list.push(row.assignment.clone()),
                    }
                    if !settings.is_object() {
                        settings = json!({});
                    }
                    settings["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
                    host.set_settings(&row.plugin_id, "default", settings)
                        .map_err(|e| bad_req(e.to_string()))?;
                } else {
                    let mut current = super::remote_agent::read_agent_settings_map(s)?;
                    let pid = row.plugin_id.clone();
                    let entry = current.entry(pid).or_insert_with(|| json!({}));
                    let def = entry
                        .as_object_mut()
                        .ok_or_else(|| bad_req("skills 设置格式异常"))?
                        .entry("default".to_string())
                        .or_insert_with(|| json!({}));
                    let mut list = assignments_of(def);
                    match list.iter_mut().find(|a| a.id == row.assignment.id) {
                        Some(slot) => *slot = row.assignment.clone(),
                        None => list.push(row.assignment.clone()),
                    }
                    def["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
                    let bytes = zenpie_x::json::to_vec_pretty(&Value::Object(current))
                        .map_err(|e| bad_req(e.to_string()))?;
                    zenpie_x::atomic_write(&super::remote_agent::agent_settings_path(s), &bytes)
                        .map_err(|e| {
                            AdminError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "io_error",
                                e.to_string(),
                            )
                        })?;
                }
                skills_changed = true;
            }
        }
    }
    if mcp_changed {
        s.emit("mcp.changed", json!({"matrix": true}));
    }
    if skills_changed {
        s.emit("skills.changed", json!({"matrix": true}));
    }
    Ok(rows)
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::MATRIX, get(get_matrix))
        .route(paths::MATRIX_ROWS, put(save_row))
        .route(paths::MATRIX_ROWS_BATCH, put(save_batch))
        .route(
            "/api/v1/matrix/{capability}/{entry_id}",
            delete(remove_entry),
        )
}

async fn get_matrix(State(s): State<Arc<Shared>>) -> Json<MatrixSnapshotDto> {
    Json(build_matrix_snapshot(&s).await)
}

async fn save_row(
    State(s): State<Arc<Shared>>,
    Json(row): Json<MatrixRowDto>,
) -> AdminResult<MatrixRowDto> {
    let mut out = apply_matrix_rows(&s, vec![row]).await?;
    Ok(Json(out.pop().unwrap_or_else(|| unreachable!())))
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
            if let Some(mcp_id) = s.bus.active(Slot::Mcp).map(|a| a.plugin_id) {
                s.mutate_config("mcp.matrix_removed", |cfg| {
                    if let Some(entry) = cfg
                        .plugin_settings
                        .get_mut(&mcp_id)
                        .and_then(|m| m.get_mut("default"))
                    {
                        let mut list = assignments_of(entry);
                        list.retain(|a| a.id != entry_id);
                        entry["assignments"] =
                            zenpie_x::json::to_value(list).unwrap_or(Value::Null);
                    }
                    Ok(())
                })?;
                s.emit("mcp.changed", json!({"removed": entry_id}));
            }
        }
        MatrixCapability::Skills => {
            if let Some(host) = &s.local_host
                && let Some(skills_id) = host.active_skills_plugin()
            {
                let mut settings = host.settings(&skills_id, "default");
                let mut list = assignments_of(&settings);
                list.retain(|a| a.id != entry_id);
                if !settings.is_object() {
                    settings = json!({});
                }
                settings["assignments"] = zenpie_x::json::to_value(list).unwrap_or(Value::Null);
                host.set_settings(&skills_id, "default", settings)
                    .map_err(|e| bad_req(e.to_string()))?;
                s.emit("skills.changed", json!({"removed": entry_id}));
            }
        }
    }
    Ok(Json(json!({"ok": true})))
}
