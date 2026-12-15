//! 远程管理面受管 Agent 规则（`AGENTS.md`）、Agent 同步策略与技能库接口。
//!
//! 仅操作 `<config>/AGENTS.md`、`<config>/agent-sync-policies.json`、
//! `<data>/skills/**`、`<data>/skills-lock.json` 与 `<data>/agent-settings.json`，
//! 绝不触碰宿主机 `~/.claude` / `~/.codex` 等原生工具目录。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_api::{
    AgentPoliciesDto, AgentRulesDto, Assignment, InstallRemoteSkillRequest,
    RemoteSkillMarkdownResponse, RemoteSkillSummary, RemoteSkillsResponse,
    UpdateRemoteSkillAssignmentsRequest, paths,
};
use zenpie_host::Slot;
use zenpie_x::sync::{canonical_json_bytes, normalize_lf};
use zenpie_x::{atomic_write, atomic_write_restricted};

use super::Shared;
use super::admin::{AdminError, AdminResult};

const MAX_SKILL_FILES: usize = 128;
const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SKILL_BUNDLE_BYTES: usize = 16 * 1024 * 1024;

static REMOTE_AGENT_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn io_guard() -> std::sync::MutexGuard<'static, ()> {
    REMOTE_AGENT_IO_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// 挂载至管理面 `/api/v1/*` 鉴权路由的远程 Agent 与技能端点。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            paths::AGENT_RULES,
            get(get_agent_rules).put(put_agent_rules),
        )
        .route(
            paths::AGENT_POLICIES,
            get(get_agent_policies).put(put_agent_policies),
        )
        .route(paths::SKILLS, get(list_skills))
        .route(paths::SKILLS_ASSIGNMENTS, put(put_skill_assignments))
        .route(paths::SKILLS_INSTALL, post(install_skill))
        .route("/api/v1/skills/{id}", delete(delete_skill))
        .route("/api/v1/skills/{id}/markdown", get(get_skill_markdown))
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

async fn get_agent_rules(State(s): State<Arc<Shared>>) -> AdminResult<AgentRulesDto> {
    let path = s.dirs.global_agents_md_path();
    let _guard = io_guard();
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
}

async fn put_agent_rules(
    State(s): State<Arc<Shared>>,
    Json(req): Json<AgentRulesDto>,
) -> AdminResult<AgentRulesDto> {
    let normalized = String::from_utf8_lossy(&normalize_lf(&req.content)).into_owned();
    let path = s.dirs.global_agents_md_path();
    let _guard = io_guard();
    atomic_write(&path, normalized.as_bytes())
        .map_err(|e| internal_err(format!("保存 AGENTS.md 失败：{e}")))?;
    s.emit("agent_rules.updated", json!({"bytes": normalized.len()}));
    Ok(Json(AgentRulesDto {
        exists: true,
        content: normalized,
    }))
}

async fn get_agent_policies(State(s): State<Arc<Shared>>) -> AdminResult<AgentPoliciesDto> {
    let path = agent_policies_path(&s);
    let _guard = io_guard();
    let (dto, _) = zenpie_x::load_json_or_quarantine::<AgentPoliciesDto>(&path);
    Ok(Json(dto))
}

async fn put_agent_policies(
    State(s): State<Arc<Shared>>,
    Json(mut req): Json<AgentPoliciesDto>,
) -> AdminResult<AgentPoliciesDto> {
    req.schema_version = 1;
    for (id, pol) in &req.policies {
        if id.trim().is_empty() {
            return Err(bad_req("Agent 标识不能为空"));
        }
        if !matches!(pol.mode.as_str(), "private" | "merge" | "full_takeover") {
            return Err(bad_req(format!(
                "Agent `{id}` 的接管模式 `{}` 非法（仅支持 private / merge / full_takeover）",
                pol.mode
            )));
        }
    }
    let val = serde_json::to_value(&req)
        .map_err(|e| bad_req(format!("序列化 agent-sync-policies.json 失败：{e}")))?;
    let path = agent_policies_path(&s);
    let _guard = io_guard();
    atomic_write(&path, &canonical_json_bytes(&val))
        .map_err(|e| internal_err(format!("保存 agent-sync-policies.json 失败：{e}")))?;
    s.emit(
        "agent_policies.updated",
        json!({"count": req.policies.len()}),
    );
    Ok(Json(req))
}

fn read_agent_settings_map(s: &Shared) -> Result<serde_json::Map<String, Value>, AdminError> {
    let path = agent_settings_path(s);
    match fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| internal_err("agent-settings.json 格式无效")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(e) => Err(internal_err(format!("读取 agent-settings.json 失败：{e}"))),
    }
}

fn dir_stats_bounded(dir: &Path) -> (usize, usize) {
    if !dir.is_dir() {
        return (0, 0);
    }
    let mut stack = vec![dir.to_path_buf()];
    let mut files = 0usize;
    let mut bytes = 0usize;
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.file_type().is_dir() {
                stack.push(p);
            } else if meta.file_type().is_file() {
                let name = entry.file_name();
                if name == ".zenpie-managed.json" || name == ".git" {
                    continue;
                }
                files += 1;
                bytes = bytes.saturating_add(usize::try_from(meta.len()).unwrap_or(usize::MAX));
            }
        }
    }
    (files, bytes)
}

pub(crate) fn resolve_skills_plugin_id(
    s: &Shared,
    settings_map: &serde_json::Map<String, Value>,
) -> Option<String> {
    if let Ok(raw) = fs::read_to_string(skills_lock_path(s))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(skills_obj) = val.get("skills").and_then(Value::as_object)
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

/// 读取本机 `agent-settings.json` 并解析当前 `Slot::Skills` 插件 ID（供同步等模块复用）。
pub(crate) fn resolve_skills_plugin_id_from_disk(s: &Shared) -> Option<String> {
    let settings_map = read_agent_settings_map(s).unwrap_or_default();
    resolve_skills_plugin_id(s, &settings_map)
}

fn collect_skills_snapshot(s: &Shared) -> Result<RemoteSkillsResponse, AdminError> {
    let settings_map = read_agent_settings_map(s)?;
    let resolved_pid = resolve_skills_plugin_id(s, &settings_map);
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

    if let Ok(raw) = fs::read_to_string(skills_lock_path(s))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(skills_obj) = val.get("skills").and_then(Value::as_object)
    {
        for (id, entry) in skills_obj {
            if !is_valid_skill_id(id) {
                continue;
            }
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| is_valid_skills_rel_dir(p))
                .map(str::to_string)
                .unwrap_or_else(|| format!("remote/{id}"));
            let (file_count, total_bytes) = dir_stats_bounded(&skills_root_dir(s).join(&path));
            by_id
                .entry(id.clone())
                .or_insert_with(|| RemoteSkillSummary {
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
                });
        }
    }

    // 补充扫描磁盘上存在但尚未写入 agent-settings.json 的 local/<id> 目录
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
            if !is_valid_skill_id(&id) || !p.join("SKILL.md").is_file() {
                continue;
            }
            let (file_count, total_bytes) = dir_stats_bounded(&p);
            by_id.entry(id.clone()).or_insert(RemoteSkillSummary {
                id: id.clone(),
                name: id.clone(),
                summary: None,
                origin: "local".into(),
                path: format!("local/{id}"),
                file_count,
                total_bytes,
            });
        }
    }

    let assignments: Vec<Assignment> = hub_default
        .and_then(|d| d.get("assignments"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    Ok(RemoteSkillsResponse {
        skills: by_id.into_values().collect(),
        assignments,
    })
}

fn write_hub_default(
    s: &Shared,
    mut update: impl FnMut(&mut serde_json::Map<String, Value>),
) -> Result<(), AdminError> {
    let mut root = read_agent_settings_map(s)?;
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
    let bytes = serde_json::to_vec_pretty(&Value::Object(root))
        .map_err(|e| internal_err(format!("序列化 agent-settings.json 失败：{e}")))?;
    atomic_write_restricted(&agent_settings_path(s), &bytes)
        .map_err(|e| internal_err(format!("保存 agent-settings.json 失败：{e}")))
}

async fn list_skills(State(s): State<Arc<Shared>>) -> AdminResult<RemoteSkillsResponse> {
    let _guard = io_guard();
    Ok(Json(collect_skills_snapshot(&s)?))
}

async fn get_skill_markdown(
    State(s): State<Arc<Shared>>,
    AxumPath(id): AxumPath<String>,
) -> AdminResult<RemoteSkillMarkdownResponse> {
    if !is_valid_skill_id(&id) {
        return Err(bad_req(format!("非法的技能 ID `{id}`")));
    }
    let _guard = io_guard();
    let root = skills_root_dir(&s);
    let mut candidate_rel_dirs: Vec<String> = Vec::new();
    if let Ok(snap) = collect_skills_snapshot(&s)
        && let Some(found) = snap.skills.into_iter().find(|item| item.id == id)
        && is_valid_skills_rel_dir(&found.path)
    {
        candidate_rel_dirs.push(found.path);
    }
    for fallback in [format!("local/{id}"), format!("remote/{id}")] {
        if !candidate_rel_dirs.contains(&fallback) {
            candidate_rel_dirs.push(fallback);
        }
    }

    for rel in candidate_rel_dirs {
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
}

async fn put_skill_assignments(
    State(s): State<Arc<Shared>>,
    Json(req): Json<UpdateRemoteSkillAssignmentsRequest>,
) -> AdminResult<RemoteSkillsResponse> {
    let mut seen = BTreeSet::new();
    for a in &req.assignments {
        if !is_valid_skill_id(&a.id) {
            return Err(bad_req(format!("非法的技能 ID `{}`", a.id)));
        }
        if !seen.insert(a.id.clone()) {
            return Err(bad_req(format!("重复的技能分配条目 `{}`", a.id)));
        }
    }
    let val = serde_json::to_value(&req.assignments)
        .map_err(|e| bad_req(format!("序列化分配矩阵失败：{e}")))?;
    let _guard = io_guard();
    write_hub_default(&s, |def| {
        def.insert("assignments".into(), val.clone());
    })?;
    s.emit("skills.updated", json!({"what": "assignments"}));
    Ok(Json(collect_skills_snapshot(&s)?))
}

async fn install_skill(
    State(s): State<Arc<Shared>>,
    Json(req): Json<InstallRemoteSkillRequest>,
) -> AdminResult<RemoteSkillsResponse> {
    if !is_valid_skill_id(&req.id) {
        return Err(bad_req(format!("非法的技能 ID `{}`", req.id)));
    }
    if req.files.is_empty() || !req.files.contains_key("SKILL.md") {
        return Err(bad_req("技能文件包不能为空，且必须包含 SKILL.md"));
    }
    if req.files.len() > MAX_SKILL_FILES {
        return Err(bad_req(format!(
            "技能文件数超出上限（最多 {MAX_SKILL_FILES} 个）"
        )));
    }
    let mut total_bytes = 0usize;
    let mut prepared: Vec<(String, Vec<u8>)> = Vec::with_capacity(req.files.len());
    for (rel, content) in &req.files {
        if !is_valid_rel_file(rel) {
            return Err(bad_req(format!("非法技能文件路径 `{rel}`")));
        }
        let bytes = normalize_lf(content);
        if bytes.len() > MAX_SKILL_FILE_BYTES {
            return Err(bad_req(format!("技能文件 `{rel}` 超出单文件上限")));
        }
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_SKILL_BUNDLE_BYTES {
            return Err(bad_req("技能包总大小超出 16 MiB 上限"));
        }
        prepared.push((rel.clone(), bytes));
    }

    let _guard = io_guard();
    let skill_dir = skills_local_dir(&s).join(&req.id);
    if skill_dir.exists() {
        let meta = fs::symlink_metadata(&skill_dir)
            .map_err(|e| internal_err(format!("检查技能目录失败：{e}")))?;
        if meta.file_type().is_symlink() {
            return Err(bad_req("目标技能目录不得为符号链接"));
        }
        fs::remove_dir_all(&skill_dir)
            .map_err(|e| internal_err(format!("清理旧技能目录失败：{e}")))?;
    }
    for (rel, bytes) in prepared {
        let mut dest = skill_dir.clone();
        for seg in rel.split('/') {
            dest.push(seg);
        }
        atomic_write(&dest, &bytes)
            .map_err(|e| internal_err(format!("写入技能文件 `{rel}` 失败：{e}")))?;
    }

    let display_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(&req.id)
        .to_string();
    let skill_meta = json!({
        "id": req.id,
        "name": display_name,
        "summary": req.summary,
        "origin": "local",
        "path": format!("local/{}", req.id),
    });
    let assignment = json!(Assignment {
        id: req.id.clone(),
        label: display_name,
        enabled: true,
        targets: req.targets,
        load_mode: req.load_mode,
    });

    write_hub_default(&s, |def| {
        let skills_arr = def
            .entry("skills".to_string())
            .or_insert_with(|| json!([]))
            .as_array_mut();
        if let Some(arr) = skills_arr {
            arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(req.id.as_str()));
            arr.push(skill_meta.clone());
        }
        let assign_arr = def
            .entry("assignments".to_string())
            .or_insert_with(|| json!([]))
            .as_array_mut();
        if let Some(arr) = assign_arr {
            arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(req.id.as_str()));
            arr.push(assignment.clone());
        }
    })?;
    s.emit("skills.updated", json!({"what": "installed", "id": req.id}));
    Ok(Json(collect_skills_snapshot(&s)?))
}

async fn delete_skill(
    State(s): State<Arc<Shared>>,
    AxumPath(id): AxumPath<String>,
) -> AdminResult<RemoteSkillsResponse> {
    if !is_valid_skill_id(&id) {
        return Err(bad_req(format!("非法的技能 ID `{id}`")));
    }
    let _guard = io_guard();
    let local_dir = skills_local_dir(&s).join(&id);
    if local_dir.exists() {
        let meta = fs::symlink_metadata(&local_dir)
            .map_err(|e| internal_err(format!("检查技能目录失败：{e}")))?;
        if !meta.file_type().is_symlink() && meta.file_type().is_dir() {
            fs::remove_dir_all(&local_dir)
                .map_err(|e| internal_err(format!("删除技能目录失败：{e}")))?;
        }
    }

    // 若存在于 skills-lock.json 中，同时清理锁条目及对应受限目录
    let lock_path = skills_lock_path(&s);
    if let Ok(raw) = fs::read_to_string(&lock_path)
        && let Ok(mut lock_val) = serde_json::from_str::<Value>(&raw)
        && let Some(skills_obj) = lock_val.get_mut("skills").and_then(Value::as_object_mut)
        && let Some(removed) = skills_obj.remove(&id)
    {
        if let Some(rel) = removed
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| is_valid_skills_rel_dir(p))
        {
            let target = skills_root_dir(&s).join(rel);
            if target.exists()
                && fs::symlink_metadata(&target).is_ok_and(|m| !m.file_type().is_symlink())
            {
                let _ = fs::remove_dir_all(&target);
            }
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&lock_val) {
            let _ = atomic_write_restricted(&lock_path, &bytes);
        }
    }

    write_hub_default(&s, |def| {
        if let Some(arr) = def.get_mut("skills").and_then(Value::as_array_mut) {
            arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
        }
        if let Some(arr) = def.get_mut("assignments").and_then(Value::as_array_mut) {
            arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id.as_str()));
        }
    })?;
    s.emit("skills.updated", json!({"what": "deleted", "id": id}));
    Ok(Json(collect_skills_snapshot(&s)?))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use axum::http::{Method, StatusCode};
    use zenpie_api::{ADMIN_HEADER, LoadMode, Targets};
    use zenpie_core::config::{AdminKeyRecord, GatewayConfig};
    use zenpie_core::crypto::{MasterKey, hash_secret};
    use zenpie_host::HostPolicy;
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_x::dirs::Dirs;

    use super::*;

    async fn spawn_test_router(app: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    async fn json_call(
        client: &reqwest::Client,
        addr: SocketAddr,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes()).expect("method");
        let mut req = client
            .request(req_method, format!("http://{addr}{uri}"))
            .header(ADMIN_HEADER, "test-admin");
        if let Some(v) = body {
            req = req
                .header("content-type", "application/json")
                .body(serde_json::to_vec(&v).expect("json"));
        }
        let resp = req.send().await.expect("send");
        let status = StatusCode::from_u16(resp.status().as_u16()).expect("status");
        let bytes = resp.bytes().await.expect("bytes");
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn remote_agent_rules_policies_and_skills_roundtrip_and_path_guard() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("dirs");
        let mut cfg = GatewayConfig::default();
        cfg.admin_keys.push(AdminKeyRecord {
            id: "k1".into(),
            label: "test".into(),
            sha256: hash_secret("test-admin"),
            created_at: 0,
        });
        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(crate::gateway::SharedInit {
            dirs: dirs.clone(),
            instance_id: "inst_remote_agent_test".into(),
            key: MasterKey::from_bytes([0x31; 32]),
            config: cfg,
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard: crash_guard,
            safe_mode: false,
        })
        .expect("shared");
        let client = shared.http_client();
        let addr = spawn_test_router(crate::gateway::admin::router(shared)).await;

        // 1. AGENTS.md read/write
        let (st, v) = json_call(&client, addr, Method::GET, paths::AGENT_RULES, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["exists"], false);

        let (st, v) = json_call(
            &client,
            addr,
            Method::PUT,
            paths::AGENT_RULES,
            Some(json!({"exists": true, "content": "# Remote\r\n- Be concise\r\n"})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["content"], "# Remote\n- Be concise\n");
        assert_eq!(
            fs::read_to_string(dirs.global_agents_md_path()).expect("disk"),
            "# Remote\n- Be concise\n"
        );

        // 2. agent-sync-policies.json read/write + validation
        let (st, _) = json_call(
            &client,
            addr,
            Method::PUT,
            paths::AGENT_POLICIES,
            Some(json!({
                "schema_version": 1,
                "policies": {
                    "agent-claude": { "mode": "invalid_mode" }
                }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, v) = json_call(
            &client,
            addr,
            Method::PUT,
            paths::AGENT_POLICIES,
            Some(json!({
                "schema_version": 1,
                "policies": {
                    "agent-claude": { "mode": "merge", "default_model": "smart" }
                }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["policies"]["agent-claude"]["default_model"], "smart");

        // 3. Skills install, path traversal rejection, assignments, and delete
        let (st, _) = json_call(
            &client,
            addr,
            Method::POST,
            paths::SKILLS_INSTALL,
            Some(json!({
                "id": "../escape",
                "files": { "SKILL.md": "# bad" }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let install_req = InstallRemoteSkillRequest {
            id: "my-remote-skill".into(),
            name: Some("Remote Skill".into()),
            summary: Some("Demo".into()),
            files: BTreeMap::from([(
                "SKILL.md".into(),
                "# Remote Skill\r\nUse cleanly.\r\n".into(),
            )]),
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        };
        let (st, v) = json_call(
            &client,
            addr,
            Method::POST,
            paths::SKILLS_INSTALL,
            Some(serde_json::to_value(&install_req).expect("val")),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["skills"][0]["id"], "my-remote-skill");
        assert_eq!(v["skills"][0]["file_count"], 1);

        let (st, v) = json_call(
            &client,
            addr,
            Method::GET,
            &paths::skill_markdown("my-remote-skill"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["id"], "my-remote-skill");
        assert_eq!(v["content"], "# Remote Skill\nUse cleanly.\n");

        let (st, _) = json_call(
            &client,
            addr,
            Method::GET,
            &paths::skill_markdown("does-not-exist"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (st, _) = json_call(
            &client,
            addr,
            Method::GET,
            &paths::skill_markdown(".hidden"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, v) = json_call(
            &client,
            addr,
            Method::DELETE,
            &paths::skill("my-remote-skill"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(v["skills"].as_array().expect("arr").is_empty());
        assert!(!dirs.data.join("skills/local/my-remote-skill").exists());
    }
}
