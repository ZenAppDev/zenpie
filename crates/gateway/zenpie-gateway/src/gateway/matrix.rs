use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError};

use axum::extract::State;
use axum::http::StatusCode;
use zenpie_api::{
    Assignment, CapabilityPluginDto, MatrixCapability, MatrixRowDto, MatrixSnapshotDto,
    PluginState, ReflectedToolInfo, SaveMatrixBatchRequest, SkillOriginKind, SkillOriginMeta,
    assignment_for_entry, default_assignment, friendly_tool_plugin_label, merge_tool_assignments,
    strip_detached_plugin_suffix, strip_removed_peer_suffix, unassigned_assignment,
    unified_tool_assignment_id,
};
pub(crate) use zenpie_api::{
    PEER_PREFIX, TOOL_PREFIX, find_peer_service, is_agent_enabled_on_assignment,
    parse_peer_service_assignment_id, peer_service_assignment_id, reflected_tool_plugin_id,
    tool_plugin_id,
};
use zenpie_decl::assignments_of;
use zenpie_host::Slot;
use zenpie_x::json::{Value, json};

use super::Shared;
use super::admin::rpc::{DispatchMatch, RpcRequest, try_dispatch};
use super::admin::{AdminError, AdminResult, ok_admin, ok_json};
use crate::gateway::Json;

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

fn io_err(e: impl std::fmt::Display) -> AdminError {
    AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
}

fn upsert_assignment_with_tools(settings: &mut Value, assignment: Assignment) -> Assignment {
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
        list.retain(|a| !a.id.starts_with(&prefix));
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

fn remove_assignment_with_tools(settings: &mut Value, entry_id: &str) {
    let target = entry_id.trim();
    if target.is_empty() {
        return;
    }
    let mut list = assignments_of(settings);
    if let Some(t_pid) = tool_plugin_id(target) {
        list.retain(|a| a.id != target && tool_plugin_id(&a.id) != Some(t_pid));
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
        let label = friendly_tool_plugin_label(tpid, "", tools);
        let aid = unified_tool_assignment_id(tpid);
        let matching: Vec<&Assignment> = assigned
            .iter()
            .filter(|a| tool_plugin_id(&a.id) == Some(tpid))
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
                    assignment: assignment_for_entry(&assigned, &aid, label, unassigned_assignment),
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
                        assignment: assignment_for_entry(&assigned, id, lbl, unassigned_assignment),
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
        let mut edit = s.begin_config_edit("mcp.matrix");
        edit.config.plugin_settings.remove("");
        for (idx, plugin_id, item) in &mcp_updates {
            let entry = edit
                .config
                .plugin_settings
                .entry(plugin_id.clone())
                .or_default()
                .entry("default".into())
                .or_insert_with(|| json!({}));
            let saved_item = upsert_assignment_with_tools(entry, item.clone());
            mcp_saved.push((*idx, plugin_id.clone(), saved_item));
        }
        edit.commit()?;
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
                    let saved_item = upsert_assignment_with_tools(&mut settings, item);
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
                let saved_item = upsert_assignment_with_tools(def, item);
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

pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match (method, segs) {
        ("PUT", ["matrix", "rows", "batch"]) => {
            ok_admin(save_batch(req.shared(), try_dispatch!(req.json())).await)
        }
        (_, ["matrix", "rows", "batch"]) => DispatchMatch::MethodNotAllowed,
        ("GET", ["matrix"]) => ok_json(get_matrix(req.shared()).await.0),
        (_, ["matrix"]) => DispatchMatch::MethodNotAllowed,
        ("DELETE", ["matrix", capability, entry_id]) => ok_admin(
            remove_entry(
                req.shared(),
                (*capability).to_string(),
                (*entry_id).to_string(),
            )
            .await,
        ),
        (_, ["matrix", _, _]) => DispatchMatch::MethodNotAllowed,
        _ => DispatchMatch::NotFound,
    }
}

async fn get_matrix(s: Arc<Shared>) -> Json<MatrixSnapshotDto> {
    Json(build_matrix_snapshot(&s).await)
}

async fn save_batch(s: Arc<Shared>, req: SaveMatrixBatchRequest) -> AdminResult<Vec<MatrixRowDto>> {
    Ok(Json(apply_matrix_rows(&s, req.rows).await?))
}

async fn remove_entry(s: Arc<Shared>, cap_raw: String, entry_id: String) -> AdminResult<Value> {
    let cap = MatrixCapability::parse(&cap_raw)
        .ok_or_else(|| bad_req(format!("未知能力类型 `{cap_raw}`")))?;
    match cap {
        MatrixCapability::Mcp => {
            if let Some(mcp_id) = active_mcp_hub_id(&s) {
                let mut edit = s.begin_config_edit("mcp.matrix_removed");
                edit.config.plugin_settings.remove("");
                if let Some(entry) = edit
                    .config
                    .plugin_settings
                    .get_mut(&mcp_id)
                    .and_then(|m| m.get_mut("default"))
                {
                    remove_assignment_with_tools(entry, &entry_id);
                }
                edit.commit()?;
                s.emit("mcp.changed", json!({"removed": entry_id}));
            }
        }
        MatrixCapability::Skills => {
            if let Some(host) = &s.local_host {
                if let Some(skills_id) = host.active_skills_plugin() {
                    let mut settings = host.settings(&skills_id, "default");
                    remove_assignment_with_tools(&mut settings, &entry_id);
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
                    remove_assignment_with_tools(def, &entry_id);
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
