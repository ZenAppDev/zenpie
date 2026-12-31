use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use crate::gateway::Json;
use axum::extract::State;
use axum::http::StatusCode;
use zenpie_api::{
    AgentPoliciesDto, AgentRulesDto, Assignment, RemoteSkillMarkdownResponse, RemoteSkillSummary,
    RemoteSkillsResponse,
};
use zenpie_host::Slot;
use zenpie_x::json::{Value, json};
use zenpie_x::sync::{canonical_json_bytes, normalize_lf};
use zenpie_x::{atomic_write, atomic_write_restricted};

use super::Shared;
use super::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use super::admin::{AdminError, AdminResult};

const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SKILL_WALK_DEPTH: usize = 16;
const MAX_SKILL_WALK_ENTRIES: usize = 1024;

async fn run_io_read<T, F>(s: &Arc<Shared>, f: F) -> AdminResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Shared) -> AdminResult<T> + Send + 'static,
{
    let s = Arc::clone(s);
    tokio::task::spawn_blocking(move || {
        let _guard = s
            .remote_agent_io_lock
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        f(&s)
    })
    .await
    .map_err(|e| internal_err(format!("执行后台 IO 任务失败：{e}")))?
}

async fn run_io_write<T, F>(s: &Arc<Shared>, f: F) -> AdminResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Shared) -> AdminResult<T> + Send + 'static,
{
    let s = Arc::clone(s);
    tokio::task::spawn_blocking(move || {
        let _guard = s
            .remote_agent_io_lock
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        f(&s)
    })
    .await
    .map_err(|e| internal_err(format!("执行后台 IO 任务失败：{e}")))?
}

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["agent-rules"] => match method {
            "GET" => DispatchMatch::Handled(get_agent_rules_route(req).await),
            "PUT" => DispatchMatch::Handled(put_agent_rules_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agent-policies"] => match method {
            "GET" => DispatchMatch::Handled(get_agent_policies_route(req).await),
            "PUT" => DispatchMatch::Handled(put_agent_policies_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", id] => match method {
            "DELETE" => DispatchMatch::Handled(delete_skill_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", id, "markdown"] => match method {
            "GET" => DispatchMatch::Handled(get_skill_markdown_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn get_agent_rules_route(req: &RpcRequest) -> RpcResult {
    finish_admin(get_agent_rules(State(req.shared())).await)
}

async fn get_agent_policies_route(req: &RpcRequest) -> RpcResult {
    finish_admin(get_agent_policies(State(req.shared())).await)
}

async fn put_agent_rules_route(req: &RpcRequest) -> RpcResult {
    let body: AgentRulesDto = req.json()?;
    finish_admin(put_agent_rules_impl(req.shared(), body).await)
}

async fn put_agent_policies_route(req: &RpcRequest) -> RpcResult {
    let body: AgentPoliciesDto = req.json()?;
    finish_admin(put_agent_policies_impl(req.shared(), body).await)
}

async fn delete_skill_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(delete_skill_impl(req.shared(), id.to_string()).await)
}

async fn get_skill_markdown_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(get_skill_markdown_impl(req.shared(), id.to_string()).await)
}

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

fn internal_err(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", msg)
}

fn agent_policies_path(s: &Shared) -> PathBuf {
    s.dirs.config.join("agent-sync-policies.json")
}

pub(crate) fn agent_settings_path(s: &Shared) -> PathBuf {
    s.dirs.data.join("agent-settings.json")
}

pub(crate) fn skills_lock_path(s: &Shared) -> PathBuf {
    s.dirs.data.join("skills-lock.json")
}

fn skills_root_dir(s: &Shared) -> PathBuf {
    s.dirs.data.join("skills")
}

pub(crate) fn skills_local_dir(s: &Shared) -> PathBuf {
    skills_root_dir(s).join("local")
}

pub(crate) fn is_valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub(crate) fn is_valid_rel_file(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.ends_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel.contains('\0')
    {
        return false;
    }
    let segs: Vec<&str> = rel.split('/').collect();
    if segs.is_empty() || segs.len() > 16 {
        return false;
    }
    segs.iter().all(|seg| {
        !seg.is_empty()
            && *seg != "."
            && *seg != ".."
            && *seg != ".git"
            && *seg != ".zenpie-managed.json"
    })
}

fn is_valid_skills_rel_dir(rel: &str) -> bool {
    if !is_valid_rel_file(rel) {
        return false;
    }
    let mut parts = rel.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some("local" | "remote"), Some(_), None)
    )
}

pub(crate) async fn get_agent_rules(State(s): State<Arc<Shared>>) -> AdminResult<AgentRulesDto> {
    run_io_read(&s, |s| {
        let path = s.dirs.global_agents_md_path();
        match fs::read_to_string(&path) {
            Ok(content) => Ok(Json(AgentRulesDto {
                exists: true,
                content,
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Json(AgentRulesDto {
                exists: false,
                content: String::new(),
            })),
            Err(e) => Err(internal_err(format!("读取 AGENTS.md 失败：{e}"))),
        }
    })
    .await
}

async fn put_agent_rules_impl(s: Arc<Shared>, req: AgentRulesDto) -> AdminResult<AgentRulesDto> {
    let normalized = String::from_utf8_lossy(&normalize_lf(&req.content)).into_owned();
    let bytes_len = normalized.len();
    let saved = run_io_write(&s, move |s| {
        let path = s.dirs.global_agents_md_path();
        atomic_write(&path, normalized.as_bytes())
            .map_err(|e| internal_err(format!("保存 AGENTS.md 失败：{e}")))?;
        Ok(Json(AgentRulesDto {
            exists: true,
            content: normalized,
        }))
    })
    .await?;
    s.emit("agent_rules.updated", json!({"bytes": bytes_len}));
    Ok(saved)
}

pub(crate) async fn get_agent_policies(
    State(s): State<Arc<Shared>>,
) -> AdminResult<AgentPoliciesDto> {
    run_io_read(&s, |s| {
        let path = agent_policies_path(s);
        let (dto, _) = zenpie_x::load_json_or_quarantine::<AgentPoliciesDto>(&path);
        Ok(Json(dto))
    })
    .await
}

async fn put_agent_policies_impl(
    s: Arc<Shared>,
    mut req: AgentPoliciesDto,
) -> AdminResult<AgentPoliciesDto> {
    req.schema_version = 1;
    for id in req.policies.keys() {
        if id.trim().is_empty() {
            return Err(bad_req("Agent 标识不能为空"));
        }
    }
    let val = zenpie_x::json::to_value(&req)
        .map_err(|e| bad_req(format!("序列化 agent-sync-policies.json 失败：{e}")))?;
    let count = req.policies.len();
    let saved = run_io_write(&s, move |s| {
        let path = agent_policies_path(s);
        atomic_write(&path, &canonical_json_bytes(&val))
            .map_err(|e| internal_err(format!("保存 agent-sync-policies.json 失败：{e}")))?;
        Ok(Json(req))
    })
    .await?;
    s.emit("agent_policies.updated", json!({"count": count}));
    Ok(saved)
}

pub(crate) fn read_agent_settings_map(
    s: &Shared,
) -> Result<zenpie_x::json::Map<String, Value>, AdminError> {
    let path = agent_settings_path(s);
    match fs::read_to_string(&path) {
        Ok(raw) => zenpie_x::json::from_str::<Value>(&raw)
            .ok()
            .and_then(|mut v| v.as_object_mut().map(std::mem::take))
            .ok_or_else(|| internal_err("agent-settings.json 格式无效")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(zenpie_x::json::Map::new()),
        Err(e) => Err(internal_err(format!("读取 agent-settings.json 失败：{e}"))),
    }
}

fn dir_stats_bounded(dir: &Path) -> (usize, usize) {
    if !dir.is_dir() {
        return (0, 0);
    }
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    let mut files = 0usize;
    let mut bytes = 0usize;
    while let Some((cur, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited >= MAX_SKILL_WALK_ENTRIES {
                return (files, bytes);
            }
            visited += 1;
            let name = entry.file_name();
            if name == ".zenpie-managed.json"
                || name == ".git"
                || name
                    .to_str()
                    .is_some_and(zenpie_x::skill_folder::is_ignored_skill_runtime_entry)
            {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < MAX_SKILL_WALK_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
            } else if ft.is_file() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                files += 1;
                bytes = bytes.saturating_add(usize::try_from(meta.len()).unwrap_or(usize::MAX));
            }
        }
    }
    (files, bytes)
}

fn read_skills_lock(s: &Shared) -> Option<Value> {
    let raw = fs::read_to_string(skills_lock_path(s)).ok()?;
    zenpie_x::json::from_str::<Value>(&raw).ok()
}

fn resolve_skills_plugin_id_with_lock(
    s: &Shared,
    settings_map: &zenpie_x::json::Map<String, Value>,
    lock_val: Option<&Value>,
) -> Option<String> {
    if let Some(skills_obj) = lock_val
        .and_then(|v| v.get("skills"))
        .and_then(Value::as_object)
        && let Some(pid) = skills_obj.values().find_map(|entry| {
            entry
                .get("plugin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
        })
    {
        return Some(pid);
    }
    if let Some(pid) = settings_map.iter().find_map(|(pid, v)| {
        if pid.trim().is_empty() {
            return None;
        }
        let def = v.get("default")?.as_object()?;
        (def.get("skills").is_some_and(Value::is_array)
            || def.get("assignments").is_some_and(Value::is_array))
        .then(|| pid.clone())
    }) {
        return Some(pid);
    }
    let scan = zenpie_host::scan_root(&s.dirs.plugins(), &zenpie_host::HostPolicy::default());
    scan.plugins
        .into_iter()
        .find(|p| p.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
        .map(|p| p.manifest.id)
}

pub(crate) fn resolve_skills_plugin_id(
    s: &Shared,
    settings_map: &zenpie_x::json::Map<String, Value>,
) -> Option<String> {
    let lock_val = read_skills_lock(s);
    resolve_skills_plugin_id_with_lock(s, settings_map, lock_val.as_ref())
}

pub(crate) fn resolve_skills_plugin_id_from_disk(s: &Shared) -> Option<String> {
    let settings_map = read_agent_settings_map(s).unwrap_or_default();
    resolve_skills_plugin_id(s, &settings_map)
}

pub(crate) fn collect_skills_snapshot(s: &Shared) -> Result<RemoteSkillsResponse, AdminError> {
    let settings_map = read_agent_settings_map(s)?;
    let lock_val = read_skills_lock(s);
    let resolved_pid = resolve_skills_plugin_id_with_lock(s, &settings_map, lock_val.as_ref());
    let hub_default = resolved_pid
        .as_deref()
        .and_then(|pid| settings_map.get(pid))
        .and_then(|v| v.get("default"))
        .and_then(Value::as_object);

    let mut by_id: BTreeMap<String, RemoteSkillSummary> = BTreeMap::new();
    if let Some(arr) = hub_default
        .and_then(|d| d.get("skills"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !is_valid_skill_id(id) {
                continue;
            }
            let path = item
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| is_valid_skills_rel_dir(p))
                .map(str::to_string)
                .unwrap_or_else(|| format!("local/{id}"));
            let (file_count, total_bytes) = dir_stats_bounded(&skills_root_dir(s).join(&path));
            by_id.insert(
                id.to_string(),
                RemoteSkillSummary {
                    id: id.to_string(),
                    name: item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string(),
                    summary: item
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    origin: item
                        .get("origin")
                        .and_then(Value::as_str)
                        .unwrap_or("local")
                        .to_string(),
                    path,
                    file_count,
                    total_bytes,
                },
            );
        }
    }

    if let Some(skills_obj) = lock_val
        .as_ref()
        .and_then(|v| v.get("skills"))
        .and_then(Value::as_object)
    {
        for (id, entry) in skills_obj {
            if !is_valid_skill_id(id) || by_id.contains_key(id) {
                continue;
            }
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| is_valid_skills_rel_dir(p))
                .map(str::to_string)
                .unwrap_or_else(|| format!("remote/{id}"));
            let (file_count, total_bytes) = dir_stats_bounded(&skills_root_dir(s).join(&path));
            by_id.insert(
                id.clone(),
                RemoteSkillSummary {
                    id: id.clone(),
                    name: entry
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string(),
                    summary: entry
                        .get("summary")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    origin: "remote".into(),
                    path,
                    file_count,
                    total_bytes,
                },
            );
        }
    }

    if let Ok(entries) = fs::read_dir(skills_local_dir(s)) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_skill_id(&id)
                || id.eq_ignore_ascii_case(zenpie_agent::DYNAMIC_SKILLS_ROUTER_NAME)
                || by_id.contains_key(&id)
                || !p.join("SKILL.md").is_file()
            {
                continue;
            }
            let (file_count, total_bytes) = dir_stats_bounded(&p);
            by_id.insert(
                id.clone(),
                RemoteSkillSummary {
                    id: id.clone(),
                    name: id.clone(),
                    summary: None,
                    origin: "local".into(),
                    path: format!("local/{id}"),
                    file_count,
                    total_bytes,
                },
            );
        }
    }

    let assignments: Vec<Assignment> = hub_default
        .and_then(|d| d.get("assignments"))
        .and_then(|v| zenpie_x::json::from_value(v.clone()).ok())
        .unwrap_or_default();

    Ok(RemoteSkillsResponse {
        skills: by_id.into_values().collect(),
        assignments,
    })
}

fn write_hub_default(
    s: &Shared,
    mut update: impl FnMut(&mut zenpie_x::json::Map<String, Value>),
) -> Result<(), AdminError> {
    let mut root = read_agent_settings_map(s)?;
    root.remove("");
    let plugin_key = resolve_skills_plugin_id(s, &root).unwrap_or_else(|| "skills".to_string());
    let hub_entry = root.entry(plugin_key).or_insert_with(|| json!({}));
    if !hub_entry.is_object() {
        *hub_entry = json!({});
    }
    let hub_obj = hub_entry.as_object_mut().expect("object");
    let def_entry = hub_obj
        .entry("default".to_string())
        .or_insert_with(|| json!({}));
    if !def_entry.is_object() {
        *def_entry = json!({});
    }
    update(def_entry.as_object_mut().expect("object"));
    let bytes = zenpie_x::json::to_vec_pretty(&Value::Object(root))
        .map_err(|e| internal_err(format!("序列化 agent-settings.json 失败：{e}")))?;
    atomic_write_restricted(&agent_settings_path(s), &bytes)
        .map_err(|e| internal_err(format!("保存 agent-settings.json 失败：{e}")))?;
    if let Some(host) = &s.local_host {
        host.reload_settings_from_disk();
    }
    Ok(())
}

fn target_skill_candidate_rel_dirs(s: &Shared, id: &str) -> Vec<String> {
    let mut candidate_rel_dirs: Vec<String> = Vec::new();
    let lock_val = read_skills_lock(s);
    if let Ok(settings_map) = read_agent_settings_map(s)
        && let Some(pid) = resolve_skills_plugin_id_with_lock(s, &settings_map, lock_val.as_ref())
        && let Some(arr) = settings_map
            .get(&pid)
            .and_then(|v| v.get("default"))
            .and_then(|d| d.get("skills"))
            .and_then(Value::as_array)
        && let Some(rel) = arr
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|item| item.get("path").and_then(Value::as_str))
            .filter(|p| is_valid_skills_rel_dir(p))
    {
        candidate_rel_dirs.push(rel.to_string());
    }
    if let Some(rel) = lock_val
        .as_ref()
        .and_then(|v| v.get("skills"))
        .and_then(Value::as_object)
        .and_then(|obj| obj.get(id))
        .and_then(|entry| entry.get("path").and_then(Value::as_str))
        .filter(|p| is_valid_skills_rel_dir(p))
    {
        let rel = rel.to_string();
        if !candidate_rel_dirs.contains(&rel) {
            candidate_rel_dirs.push(rel);
        }
    }
    for fallback in [format!("local/{id}"), format!("remote/{id}")] {
        if !candidate_rel_dirs.contains(&fallback) {
            candidate_rel_dirs.push(fallback);
        }
    }
    candidate_rel_dirs
}

async fn get_skill_markdown_impl(
    s: Arc<Shared>,
    id: String,
) -> AdminResult<RemoteSkillMarkdownResponse> {
    if !is_valid_skill_id(&id) {
        return Err(bad_req(format!("非法的技能 ID `{id}`")));
    }
    run_io_read(&s, move |s| {
        let root = skills_root_dir(s);
        for rel in target_skill_candidate_rel_dirs(s, &id) {
            let dir = root.join(&rel);
            let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
                continue;
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
                continue;
            }
            let md_path = dir.join("SKILL.md");
            let Ok(file_meta) = fs::symlink_metadata(&md_path) else {
                continue;
            };
            if file_meta.file_type().is_symlink() || !file_meta.file_type().is_file() {
                continue;
            }
            if usize::try_from(file_meta.len()).unwrap_or(usize::MAX) > MAX_SKILL_FILE_BYTES {
                return Err(bad_req("技能 SKILL.md 文件超出大小上限"));
            }
            let raw = fs::read_to_string(&md_path)
                .map_err(|e| internal_err(format!("读取技能 SKILL.md 失败：{e}")))?;
            let content = String::from_utf8_lossy(&normalize_lf(&raw)).into_owned();
            return Ok(Json(RemoteSkillMarkdownResponse { id, content }));
        }

        Err(AdminError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("未找到技能 `{id}` 的 SKILL.md 文件"),
        ))
    })
    .await
}

async fn delete_skill_impl(s: Arc<Shared>, id: String) -> AdminResult<RemoteSkillsResponse> {
    if !is_valid_skill_id(&id) {
        return Err(bad_req(format!("非法的技能 ID `{id}`")));
    }
    let skill_id = id.clone();
    let snap = run_io_write(&s, move |s| {
        let local_dir = skills_local_dir(s).join(&id);
        if local_dir.exists() {
            let meta = fs::symlink_metadata(&local_dir)
                .map_err(|e| internal_err(format!("检查技能目录失败：{e}")))?;
            if !meta.file_type().is_symlink() && meta.file_type().is_dir() {
                fs::remove_dir_all(&local_dir)
                    .map_err(|e| internal_err(format!("删除技能目录失败：{e}")))?;
            }
        }

        let lock_path = skills_lock_path(s);
        if let Ok(raw) = fs::read_to_string(&lock_path)
            && let Ok(mut lock_val) = zenpie_x::json::from_str::<Value>(&raw)
            && let Some(skills_obj) = lock_val.get_mut("skills").and_then(Value::as_object_mut)
            && let Some(removed) = skills_obj.remove(&id)
        {
            if let Some(rel) = removed
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| is_valid_skills_rel_dir(p))
            {
                let target = skills_root_dir(s).join(rel);
                if target.exists()
                    && fs::symlink_metadata(&target).is_ok_and(|m| !m.file_type().is_symlink())
                {
                    let _ = fs::remove_dir_all(&target);
                }
            }
            if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&lock_val) {
                let _ = atomic_write_restricted(&lock_path, &bytes);
            }
        }

        write_hub_default(s, |def| {
            if let Some(arr) = def.get_mut("skills").and_then(Value::as_array_mut) {
                arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
            }
            if let Some(arr) = def.get_mut("assignments").and_then(Value::as_array_mut) {
                arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
            }
        })?;
        Ok(Json(collect_skills_snapshot(s)?))
    })
    .await?;
    s.emit("skills.updated", json!({"what": "deleted", "id": skill_id}));
    Ok(snap)
}
