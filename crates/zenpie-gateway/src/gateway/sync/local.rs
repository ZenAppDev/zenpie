use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const SKILLS_MANIFEST_PATH: &str = "local/skills-manifest.json";
const AGENT_SYNC_POLICIES_PATH: &str = "local/agent-sync-policies.json";
const DESKTOP_NODES_PATH: &str = "local/desktop-nodes.json";
const LOCAL_SKILLS_PREFIX: &str = "local/skills/";
const SKILL_MANAGED_MARKER: &str = ".zenpie-managed.json";
const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SKILLS_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const DESKTOP_PREFS_WHITELIST: &[&str] = &[
    "theme_preset",
    "appearance_mode",
    "accent",
    "ui_font",
    "mono_font",
    "text_scale",
    "close_to_tray",
    "reduce_motion",
    "hide_accounts",
    "sidebar_collapsed",
    "plugin_section",
    "installed_plugin_category",
    "marketplace_plugin_category",
    "last_page",
    "last_scope",
    "selections",
    "filters",
    "quota_provider_order",
    "hidden_quota_providers",
];
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, SyncManifest, SyncState, canonical_json_bytes,
    is_hard_excluded, normalize_lf, resolve_value_paths, sanitize_value_paths, sha256_hex,
};
use zenpie_x::{atomic_write, atomic_write_restricted};

use crate::gateway::Shared;

use super::local_agent_settings::{
    AGENT_SETTINGS_PATH, UPDATE_PREFS_PATH, export_agent_settings, export_update_prefs,
    has_agent_plugin_settings, import_agent_settings, import_update_prefs,
    is_default_desktop_prefs, is_default_update_prefs,
};

fn skills_plugin_id(s: &Shared) -> Option<String> {
    crate::gateway::remote_agent::resolve_skills_plugin_id_from_disk(s)
}

pub(super) fn export_local_files(
    s: &Shared,
    sync_cfg: &SyncConfig,
    path_ctx: &PathContext,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut files = BTreeMap::new();
    let profiles_dir = s.dirs.profiles_dir();
    if profiles_dir.is_dir() {
        let global_path = profiles_dir.join("global.json");
        if global_path.is_file() {
            let raw = fs::read_to_string(&global_path).map_err(|e| SyncError::Io(e.to_string()))?;
            let val: Value = zenpie_x::json::from_str(&raw)
                .map_err(|e| SyncError::Invalid(format!("global.json 格式错误：{e}")))?;
            let clean = sanitize_value_paths(&val, path_ctx)?;
            files.insert(
                "local/profiles/global.json".into(),
                canonical_json_bytes(&clean),
            );
        }
        let projects_dir = profiles_dir.join("projects");
        if projects_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&projects_dir)
                .map_err(|e| SyncError::Io(e.to_string()))?
                .flatten()
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if p.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|x| x.to_str()) else {
                    continue;
                };
                let raw = fs::read_to_string(&p).map_err(|e| SyncError::Io(e.to_string()))?;
                let val: Value = zenpie_x::json::from_str(&raw)
                    .map_err(|e| SyncError::Invalid(format!("{fname} 格式错误：{e}")))?;
                let clean = sanitize_value_paths(&val, path_ctx)?;
                files.insert(
                    format!("local/profiles/projects/{fname}"),
                    canonical_json_bytes(&clean),
                );
            }
        }
    }

    if sync_cfg.sync_agents_md {
        let global_agents = s.dirs.global_agents_md_path();
        if global_agents
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        {
            let raw =
                fs::read_to_string(&global_agents).map_err(|e| SyncError::Io(e.to_string()))?;
            if !raw.trim().is_empty() {
                files.insert("local/agents-md/AGENTS.md".into(), normalize_lf(&raw));
            }
        }
        let agents_md_dir = s.dirs.agents_md_dir();
        if agents_md_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&agents_md_dir)
                .map_err(|e| SyncError::Io(e.to_string()))?
                .flatten()
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = entry.path();
                let Some(fname) = p.file_name().and_then(|x| x.to_str()) else {
                    continue;
                };
                if !fname.ends_with(".md")
                    || fname.eq_ignore_ascii_case("AGENTS.md")
                    || fname.contains('/')
                    || fname.contains('\\')
                    || fname.contains("..")
                {
                    continue;
                }
                let raw = fs::read_to_string(&p).map_err(|e| SyncError::Io(e.to_string()))?;
                if !raw.trim().is_empty() {
                    files.insert(format!("local/agents-md/{fname}"), normalize_lf(&raw));
                }
            }
        }
    }

    export_skills_files(s, path_ctx, &mut files)?;

    let policies_path = agent_sync_policies_path(s);
    if policies_path.is_file() {
        let raw = fs::read_to_string(&policies_path).map_err(|e| SyncError::Io(e.to_string()))?;
        let val: Value = zenpie_x::json::from_str(&raw)
            .map_err(|e| SyncError::Invalid(format!("agent-sync-policies.json 格式错误：{e}")))?;
        let clean = sanitize_value_paths(&val, path_ctx)?;
        files.insert(
            AGENT_SYNC_POLICIES_PATH.into(),
            canonical_json_bytes(&clean),
        );
    }

    if sync_cfg.sync_peers_template {
        let nodes_path = desktop_nodes_disk_path(s);
        if nodes_path.is_file() {
            let raw = fs::read_to_string(&nodes_path).map_err(|e| SyncError::Io(e.to_string()))?;
            let val: Value = zenpie_x::json::from_str(&raw)
                .map_err(|e| SyncError::Invalid(format!("desktop-nodes.json 格式错误：{e}")))?;
            let sanitized_nodes = sanitize_desktop_nodes_value(&val)?;
            let clean = sanitize_value_paths(&sanitized_nodes, path_ctx)?;
            files.insert(DESKTOP_NODES_PATH.into(), canonical_json_bytes(&clean));
        }
    }

    if sync_cfg.sync_desktop_prefs {
        let desktop_path = s.dirs.desktop_config_path();
        if let Ok(raw) = fs::read_to_string(&desktop_path)
            && let Ok(Value::Object(map)) = zenpie_x::json::from_str::<Value>(&raw)
        {
            let mut safe = serde_json::Map::new();
            for key in DESKTOP_PREFS_WHITELIST {
                if let Some(v) = map.get(*key) {
                    safe.insert((*key).to_string(), v.clone());
                }
            }
            if !safe.is_empty() {
                files.insert(
                    "local/desktop-prefs.json".into(),
                    canonical_json_bytes(&Value::Object(safe)),
                );
            }
        }
        if let Some(bytes) = export_update_prefs(s) {
            files.insert(UPDATE_PREFS_PATH.into(), bytes);
        }
    }
    if let Some(bytes) = export_agent_settings(s, path_ctx)? {
        files.insert(AGENT_SETTINGS_PATH.into(), bytes);
    }
    Ok(files)
}

pub(super) fn import_local_files(
    s: &Shared,
    local_updates: &BTreeMap<String, Vec<u8>>,
    path_ctx: &PathContext,
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let mut applied = Vec::new();
    let mut pending_agents: BTreeSet<String> = BTreeSet::new();
    let mut imported_skill_bytes = 0usize;

    for (rel, bytes) in local_updates {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if rel == "local/profiles/global.json" {
            let val: Value = zenpie_x::json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("global.json");
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(s, &resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/profiles/projects/") {
            if !is_safe_single_filename(fname, ".json") {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let val: Value = zenpie_x::json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("projects").join(fname);
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(s, &resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == "local/agents-md/AGENTS.md" {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.global_agents_md_path(), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/agents-md/") {
            if !is_safe_single_filename(fname, ".md") || fname.eq_ignore_ascii_case("AGENTS.md") {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.agents_md_dir().join(fname), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == SKILLS_MANIFEST_PATH {
            import_skills_manifest(s, bytes, path_ctx, &mut pending_agents)?;
            applied.push(rel.clone());
        } else if let Some(rest) = rel.strip_prefix(LOCAL_SKILLS_PREFIX) {
            import_local_skill_file(
                s,
                rel,
                rest,
                bytes,
                &mut imported_skill_bytes,
                &mut pending_agents,
            )?;
            applied.push(rel.clone());
        } else if rel == AGENT_SYNC_POLICIES_PATH {
            let val: Value = zenpie_x::json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            atomic_write(
                &agent_sync_policies_path(s),
                &canonical_json_bytes(&resolved),
            )
            .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_policy_agents(&resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == DESKTOP_NODES_PATH {
            let val: Value = zenpie_x::json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let sanitized_nodes = sanitize_desktop_nodes_value(&val)?;
            let mut resolved = resolve_value_paths(&sanitized_nodes, path_ctx)?;
            let disk_path = desktop_nodes_disk_path(s);
            let existing_keys = load_existing_desktop_node_keys(&disk_path);
            if !existing_keys.is_empty()
                && let Some(arr) = resolved.as_array_mut()
            {
                for item in arr.iter_mut() {
                    if let Some(obj) = item.as_object_mut()
                        && let Some(id) = obj.get("id").and_then(Value::as_str)
                        && let Some(key) = existing_keys.get(id)
                    {
                        obj.insert("admin_key".into(), json!(key));
                    }
                }
            }
            atomic_write_restricted(&disk_path, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            applied.push(rel.clone());
        } else if rel == "local/desktop-prefs.json" {
            let val: Value = zenpie_x::json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let desktop_path = s.dirs.desktop_config_path();
            let mut current = fs::read_to_string(&desktop_path)
                .ok()
                .and_then(|t| zenpie_x::json::from_str::<Value>(&t).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(src) = val.as_object() {
                for key in DESKTOP_PREFS_WHITELIST {
                    match src.get(*key) {
                        Some(v) => {
                            current.insert((*key).to_string(), v.clone());
                        }
                        None => {
                            current.remove(*key);
                        }
                    }
                }
            }
            atomic_write(
                &desktop_path,
                &canonical_json_bytes(&Value::Object(current)),
            )
            .map_err(|e| SyncError::Io(e.to_string()))?;
            applied.push(rel.clone());
        } else if rel == UPDATE_PREFS_PATH {
            import_update_prefs(s, bytes)?;
            applied.push(rel.clone());
        } else if rel == AGENT_SETTINGS_PATH {
            import_agent_settings(s, bytes)?;
            applied.push(rel.clone());
        }
    }
    Ok((applied, pending_agents.into_iter().collect()))
}

fn collect_installed_agents(s: &Shared, out: &mut BTreeSet<String>) {
    let scan = zenpie_host::scan_root(&s.dirs.plugins(), &zenpie_host::HostPolicy::default());
    for plugin in scan.plugins {
        if plugin
            .manifest
            .modules
            .iter()
            .any(|m| m.slot == zenpie_host::Slot::Agent)
        {
            out.insert(plugin.manifest.id);
        }
    }
    if let Ok(raw) = fs::read_to_string(agent_sync_policies_path(s))
        && let Ok(val) = zenpie_x::json::from_str::<Value>(&raw)
    {
        collect_policy_agents(&val, out);
    }
}

fn collect_profile_agents(s: &Shared, profile: &Value, out: &mut BTreeSet<String>) {
    let before = out.len();
    if let Some(arr) = profile.get("agents").and_then(Value::as_array) {
        for a in arr {
            if let Some(id) = a.as_str()
                && !id.trim().is_empty()
            {
                out.insert(id.to_string());
            }
        }
    }
    if out.len() == before {
        collect_installed_agents(s, out);
    }
}

fn is_safe_single_filename(fname: &str, required_suffix: &str) -> bool {
    if fname.is_empty()
        || !fname.ends_with(required_suffix)
        || fname.contains(['/', '\\', ':'])
        || fname.contains("..")
    {
        return false;
    }
    let mut comps = Path::new(fname).components();
    matches!(comps.next(), Some(std::path::Component::Normal(seg)) if seg == std::ffi::OsStr::new(fname))
        && comps.next().is_none()
}

fn desktop_nodes_disk_path(s: &Shared) -> PathBuf {
    s.dirs.data.join("desktop-nodes.json")
}

fn load_existing_desktop_node_keys(path: &Path) -> BTreeMap<String, String> {
    super::snapshot::read_desktop_node_admin_keys(path).unwrap_or_default()
}

fn sanitize_desktop_nodes_value(val: &Value) -> Result<Value, SyncError> {
    let arr = val
        .as_array()
        .ok_or_else(|| SyncError::Invalid("desktop-nodes.json 必须是数组".into()))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let mut obj = item
            .as_object()
            .cloned()
            .ok_or_else(|| SyncError::Invalid("desktop-nodes.json 条目必须是对象".into()))?;
        obj.remove("admin_key");
        obj.remove("admin_key_storage");
        out.push(Value::Object(obj));
    }
    Ok(Value::Array(out))
}

fn agent_sync_policies_path(s: &Shared) -> PathBuf {
    s.dirs.config.join("agent-sync-policies.json")
}

fn collect_policy_agents(policies_doc: &Value, out: &mut BTreeSet<String>) {
    if let Some(map) = policies_doc.get("policies").and_then(Value::as_object) {
        for raw_id in map.keys() {
            let agent_id = raw_id.trim();
            if !agent_id.is_empty() {
                out.insert(agent_id.to_string());
            }
        }
    }
}

use crate::gateway::remote_agent::{
    agent_settings_path, is_valid_rel_file as is_valid_skill_rel_path, is_valid_skill_id,
    read_agent_settings_map, skills_local_dir, skills_lock_path,
};

fn has_skills_hub_settings(s: &Shared) -> bool {
    let Some(pid) = skills_plugin_id(s) else {
        return false;
    };
    fs::read_to_string(agent_settings_path(s))
        .ok()
        .and_then(|raw| zenpie_x::json::from_str::<Value>(&raw).ok())
        .is_some_and(|v| {
            v.get(&pid)
                .is_some_and(|v| v.as_object().is_some_and(|m| !m.is_empty()))
        })
}

fn export_skills_files(
    s: &Shared,
    path_ctx: &PathContext,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SyncError> {
    let lock_val = if skills_lock_path(s).is_file() {
        let raw =
            fs::read_to_string(skills_lock_path(s)).map_err(|e| SyncError::Io(e.to_string()))?;
        Some(
            zenpie_x::json::from_str::<Value>(&raw)
                .map_err(|e| SyncError::Invalid(format!("skills-lock.json 格式错误：{e}")))?,
        )
    } else {
        None
    };

    let resolved_skills_pid = skills_plugin_id(s);
    let hub_val = if let Some(pid) = resolved_skills_pid.as_deref()
        && agent_settings_path(s).is_file()
    {
        let raw =
            fs::read_to_string(agent_settings_path(s)).map_err(|e| SyncError::Io(e.to_string()))?;
        let parsed = zenpie_x::json::from_str::<Value>(&raw)
            .map_err(|e| SyncError::Invalid(format!("agent-settings.json 格式错误：{e}")))?;
        parsed
            .get(pid)
            .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
            .cloned()
    } else {
        None
    };

    if lock_val.is_some() || hub_val.is_some() {
        let mut manifest = serde_json::Map::new();
        manifest.insert("schema_version".into(), json!(1));
        if let Some(lock) = lock_val {
            manifest.insert("skills_lock".into(), lock);
        }
        if let Some(pid) = resolved_skills_pid {
            manifest.insert("skills_plugin_id".into(), json!(pid));
        }
        if let Some(hub) = hub_val {
            manifest.insert("skills_hub".into(), hub);
        }
        let clean = sanitize_value_paths(&Value::Object(manifest), path_ctx)?;
        files.insert(SKILLS_MANIFEST_PATH.into(), canonical_json_bytes(&clean));
    }

    let local_root = skills_local_dir(s);
    if local_root
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_dir())
    {
        let mut skill_dirs: Vec<_> = fs::read_dir(&local_root)
            .map_err(|e| SyncError::Io(e.to_string()))?
            .flatten()
            .collect();
        skill_dirs.sort_by_key(|e| e.file_name());
        let mut total_bytes = 0usize;
        for entry in skill_dirs {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                continue;
            }
            let Some(skill_id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_skill_id(&skill_id) {
                continue;
            }
            walk_local_skill_dir(&skill_id, &entry.path(), "", &mut total_bytes, files)?;
        }
    }

    Ok(())
}

fn walk_local_skill_dir(
    skill_id: &str,
    dir: &Path,
    rel_prefix: &str,
    total_bytes: &mut usize,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SyncError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| SyncError::Io(e.to_string()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name == SKILL_MANAGED_MARKER
            || name == ".git"
            || name.contains('/')
            || name.contains('\\')
        {
            continue;
        }
        let rel_file = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if meta.file_type().is_dir() {
            if !is_valid_skill_rel_path(&rel_file) {
                continue;
            }
            walk_local_skill_dir(skill_id, &path, &rel_file, total_bytes, files)?;
        } else if meta.file_type().is_file() {
            if !is_valid_skill_rel_path(&rel_file) {
                continue;
            }
            let repo_rel = format!("{LOCAL_SKILLS_PREFIX}{skill_id}/{rel_file}");
            if is_hard_excluded(&repo_rel) {
                continue;
            }
            if meta.len() > (MAX_SKILL_FILE_BYTES as u64).saturating_mul(2) {
                return Err(SyncError::Invalid(format!(
                    "技能文件 {repo_rel} 超过单文件同步上限（{} 字节）",
                    MAX_SKILL_FILE_BYTES
                )));
            }
            let raw = fs::read(&path).map_err(|e| SyncError::Io(e.to_string()))?;
            let out_bytes = match std::str::from_utf8(&raw) {
                Ok(text) if !raw.contains(&0) => normalize_lf(text),
                _ => raw,
            };
            if out_bytes.len() > MAX_SKILL_FILE_BYTES {
                return Err(SyncError::Invalid(format!(
                    "技能文件 {repo_rel} 超过单文件同步上限（{} 字节）",
                    MAX_SKILL_FILE_BYTES
                )));
            }
            *total_bytes = total_bytes.saturating_add(out_bytes.len());
            if *total_bytes > MAX_SKILLS_TOTAL_BYTES {
                return Err(SyncError::Invalid(format!(
                    "本机自建技能总大小超过同步上限（{} 字节）",
                    MAX_SKILLS_TOTAL_BYTES
                )));
            }
            files.insert(repo_rel, out_bytes);
        }
    }
    Ok(())
}

fn import_skills_manifest(
    s: &Shared,
    bytes: &[u8],
    path_ctx: &PathContext,
    pending_agents: &mut BTreeSet<String>,
) -> Result<(), SyncError> {
    let val: Value = zenpie_x::json::from_slice(bytes)
        .map_err(|e| SyncError::Invalid(format!("{SKILLS_MANIFEST_PATH} 不是合法 JSON：{e}")))?;
    let posix_ctx = PathContext {
        is_windows: false,
        ..path_ctx.clone()
    };
    let resolved = resolve_value_paths(&val, &posix_ctx)?;

    if let Some(lock_val) = resolved.get("skills_lock").filter(|v| !v.is_null()) {
        atomic_write(&skills_lock_path(s), &canonical_json_bytes(lock_val))
            .map_err(|e| SyncError::Io(e.to_string()))?;
    }

    if let Some(hub_val) = resolved.get("skills_hub").filter(|v| v.is_object())
        && let Some(target_pid) = resolved
            .get("skills_plugin_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or_else(|| skills_plugin_id(s))
    {
        let settings_path = agent_settings_path(s);
        let mut current = read_agent_settings_map(s).unwrap_or_default();
        current.insert(target_pid, hub_val.clone());
        atomic_write(
            &settings_path,
            &canonical_json_bytes(&Value::Object(current)),
        )
        .map_err(|e| SyncError::Io(e.to_string()))?;
    }

    collect_installed_agents(s, pending_agents);
    Ok(())
}

fn import_local_skill_file(
    s: &Shared,
    full_rel: &str,
    rest: &str,
    bytes: &[u8],
    total_bytes: &mut usize,
    pending_agents: &mut BTreeSet<String>,
) -> Result<(), SyncError> {
    let Some((skill_id, rel_file)) = rest.split_once('/') else {
        return Err(SyncError::ExcludedPath(full_rel.to_string()));
    };
    if !is_valid_skill_id(skill_id) || !is_valid_skill_rel_path(rel_file) {
        return Err(SyncError::ExcludedPath(full_rel.to_string()));
    }
    if bytes.len() > MAX_SKILL_FILE_BYTES {
        return Err(SyncError::Invalid(format!(
            "技能文件 {full_rel} 超过单文件同步上限（{} 字节）",
            MAX_SKILL_FILE_BYTES
        )));
    }
    *total_bytes = total_bytes.saturating_add(bytes.len());
    if *total_bytes > MAX_SKILLS_TOTAL_BYTES {
        return Err(SyncError::Invalid(format!(
            "导入本机自建技能总大小超过同步上限（{} 字节）",
            MAX_SKILLS_TOTAL_BYTES
        )));
    }
    let mut dest = skills_local_dir(s).join(skill_id);
    for seg in rel_file.split('/') {
        dest.push(seg);
    }
    atomic_write(&dest, bytes).map_err(|e| SyncError::Io(e.to_string()))?;
    collect_installed_agents(s, pending_agents);
    Ok(())
}

pub(super) fn has_local_domain_data(s: &Shared, sync_cfg: &SyncConfig) -> bool {
    s.dirs.profiles_dir().is_dir()
        || skills_local_dir(s).is_dir()
        || skills_lock_path(s).is_file()
        || has_skills_hub_settings(s)
        || has_agent_plugin_settings(s)
        || agent_sync_policies_path(s).is_file()
        || (sync_cfg.sync_peers_template && desktop_nodes_disk_path(s).is_file())
        || (sync_cfg.sync_desktop_prefs
            && (s.dirs.desktop_config_path().is_file() || s.dirs.update_prefs_path().is_file()))
        || (sync_cfg.sync_agents_md
            && (s.dirs.global_agents_md_path().is_file() || s.dirs.agents_md_dir().is_dir()))
}

pub(super) fn remote_has_enabled_local_domain(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
) -> bool {
    remote.keys().any(|k| {
        k.starts_with("local/profiles/")
            || k == SKILLS_MANIFEST_PATH
            || k == AGENT_SYNC_POLICIES_PATH
            || (sync_cfg.sync_peers_template && k == DESKTOP_NODES_PATH)
            || k == AGENT_SETTINGS_PATH
            || k.starts_with(LOCAL_SKILLS_PREFIX)
            || (sync_cfg.sync_desktop_prefs
                && (k == "local/desktop-prefs.json" || k == UPDATE_PREFS_PATH))
            || (sync_cfg.sync_agents_md && k.starts_with("local/agents-md/"))
    })
}

pub(super) fn is_empty_default_local_file(
    rel: &str,
    bytes: &[u8],
    sync_plugin_id: Option<&str>,
) -> bool {
    let Ok(v) = zenpie_x::json::from_slice::<Value>(bytes) else {
        return false;
    };
    let empty_obj = |k: &str| {
        v.get(k)
            .and_then(Value::as_object)
            .is_none_or(|m| m.is_empty())
    };
    let empty_arr = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .is_none_or(|a| a.is_empty())
    };
    match rel {
        "gateway/router.json" => {
            empty_obj("settings")
                && empty_arr("zone_profiles")
                && v.get("router").is_none_or(|r| {
                    r.is_null()
                        || (r
                            .get("routes")
                            .and_then(Value::as_array)
                            .is_none_or(|a| a.is_empty())
                            && r.get("aliases")
                                .and_then(Value::as_object)
                                .is_none_or(|m| m.is_empty())
                            && r.get("default_route").is_none_or(Value::is_null))
                })
        }
        "gateway/policy.json" => {
            v.get("model_policy").is_none_or(|mp| {
                mp.is_null()
                    || (mp
                        .get("global_max_context_tokens")
                        .is_none_or(Value::is_null)
                        && mp
                            .get("per_agent_max_context_tokens")
                            .and_then(Value::as_object)
                            .is_none_or(|m| m.is_empty())
                        && mp
                            .get("per_agent_reasoning_effort")
                            .and_then(Value::as_object)
                            .is_none_or(|m| m.is_empty()))
            }) && v
                .get("web_search_mode")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "auto")
                && empty_obj("provider_web_search_modes")
        }
        "gateway/mcp.json" => empty_obj("settings"),
        "gateway/pipeline.json" => {
            empty_obj("settings")
                && v.get("pipeline").is_none_or(|p| {
                    p.is_null()
                        || (p
                            .get("middlewares")
                            .and_then(Value::as_array)
                            .is_none_or(|a| a.is_empty())
                            && p.get("observers")
                                .and_then(Value::as_array)
                                .is_none_or(|a| a.is_empty()))
                })
        }
        "gateway/providers.json" => {
            empty_obj("settings")
                && empty_obj("keypools")
                && empty_obj("granted_hosts")
                && empty_obj("model_visibility")
        }
        "gateway/plugins-desired.json" => {
            v.get("plugins")
                .and_then(Value::as_array)
                .is_none_or(|arr| {
                    arr.iter().all(|p| {
                        let active = p.get("active").and_then(Value::as_bool).unwrap_or(false);
                        !active
                            || sync_plugin_id
                                .is_some_and(|sid| p.get("id").and_then(Value::as_str) == Some(sid))
                    })
                })
                && empty_arr("agent_active")
        }
        "gateway/peers-template.json" => empty_arr("peers"),
        SKILLS_MANIFEST_PATH => {
            v.get("skills_lock").is_none_or(|lock| {
                lock.is_null()
                    || lock.as_object().is_some_and(|m| {
                        m.is_empty()
                            || m.get("skills")
                                .and_then(Value::as_object)
                                .is_some_and(|s| s.is_empty())
                    })
            }) && v.get("skills_hub").is_none_or(|hub| {
                hub.is_null()
                    || hub.as_object().is_some_and(|m| {
                        m.is_empty()
                            || m.get("default")
                                .and_then(Value::as_object)
                                .is_some_and(|d| {
                                    d.get("skills")
                                        .and_then(Value::as_array)
                                        .is_none_or(|a| a.is_empty())
                                        && d.get("assignments")
                                            .and_then(Value::as_array)
                                            .is_none_or(|a| a.is_empty())
                                })
                    })
            })
        }
        AGENT_SYNC_POLICIES_PATH => empty_obj("policies"),
        AGENT_SETTINGS_PATH => v.as_object().is_some_and(|m| {
            m.values()
                .all(|mods| mods.as_object().is_none_or(|o| o.is_empty()))
        }),
        DESKTOP_NODES_PATH => v.as_array().is_some_and(Vec::is_empty),
        "local/desktop-prefs.json" => is_default_desktop_prefs(&v),
        UPDATE_PREFS_PATH => is_default_update_prefs(&v),
        "secrets/secrets.enc.json" => empty_obj("entries"),
        _ => false,
    }
}

pub(super) fn effective_base_hashes(
    state: &SyncState,
    local_files: &BTreeMap<String, Vec<u8>>,
    remote_files: &BTreeMap<String, Vec<u8>>,
    sync_plugin_id: Option<&str>,
) -> BTreeMap<String, String> {
    let mut base = state.base_hashes.clone();
    if state.last_synced_commit.is_none() {
        for (rel, bytes) in local_files {
            if !base.contains_key(rel)
                && (remote_files.contains_key(rel)
                    || is_empty_default_local_file(rel, bytes, sync_plugin_id))
            {
                base.insert(rel.clone(), sha256_hex(bytes));
            }
        }
    }
    base
}

pub(super) fn filter_remote_for_scope(
    remote: &BTreeMap<String, Vec<u8>>,
    include_local: bool,
    sync_cfg: &SyncConfig,
) -> BTreeMap<String, Vec<u8>> {
    remote
        .iter()
        .filter(|(k, _)| {
            if k.as_str() == "manifest.json" {
                return false;
            }
            if k.starts_with("local/") && !include_local {
                return false;
            }
            if (k.as_str() == "local/desktop-prefs.json" || k.as_str() == UPDATE_PREFS_PATH)
                && !sync_cfg.sync_desktop_prefs
            {
                return false;
            }
            if k.starts_with("local/agents-md/") && !sync_cfg.sync_agents_md {
                return false;
            }
            if k.as_str() == "gateway/peers-template.json" && !sync_cfg.sync_peers_template {
                return false;
            }
            if k.as_str() == DESKTOP_NODES_PATH && !sync_cfg.sync_peers_template {
                return false;
            }
            if k.starts_with("secrets/") && !sync_cfg.sync_secrets {
                return false;
            }
            true
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub(super) fn extract_pending_agent_active(
    gw_files: &BTreeMap<String, String>,
    pending_install: &[String],
) -> Vec<String> {
    let Some(raw) = gw_files.get("gateway/plugins-desired.json") else {
        return Vec::new();
    };
    let Ok(v) = zenpie_x::json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let pending_set: BTreeSet<&str> = pending_install.iter().map(String::as_str).collect();
    v.get("agent_active")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| pending_set.contains(*id))
        .map(str::to_string)
        .collect()
}

pub(super) fn parse_remote_manifest(remote: &BTreeMap<String, Vec<u8>>) -> Option<SyncManifest> {
    remote
        .get("manifest.json")
        .and_then(|raw| zenpie_x::json::from_slice::<SyncManifest>(raw).ok())
}

pub(super) fn refresh_local_timestamps(
    state: &mut SyncState,
    local_files: &BTreeMap<String, Vec<u8>>,
    now: u64,
    sync_plugin_id: Option<&str>,
) {
    let mut seen = BTreeSet::new();
    for (path, bytes) in local_files {
        seen.insert(path.clone());
        let hash = sha256_hex(bytes);
        let prev = state
            .local_file_hashes
            .get(path)
            .or_else(|| state.base_hashes.get(path));
        if prev != Some(&hash) {
            let is_initial_default = state.last_synced_commit.is_none()
                && prev.is_none()
                && is_empty_default_local_file(path, bytes, sync_plugin_id);
            state.local_file_hashes.insert(path.clone(), hash);
            if is_initial_default {
                state.local_file_updated_at.entry(path.clone()).or_insert(0);
            } else {
                state.local_file_updated_at.insert(path.clone(), now);
            }
        }
    }
    let removed: Vec<String> = state
        .local_file_hashes
        .keys()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    for path in removed {
        state.local_file_hashes.remove(&path);
        state.local_file_updated_at.insert(path, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_id_and_rel_path_validators_reject_traversal_and_managed_marker() {
        assert!(is_valid_skill_id("my-skill"));
        assert!(is_valid_skill_id("code_review_2"));
        assert!(!is_valid_skill_id(""));
        assert!(!is_valid_skill_id("."));
        assert!(!is_valid_skill_id(".."));
        assert!(!is_valid_skill_id(".hidden"));
        assert!(!is_valid_skill_id("a/b"));
        assert!(!is_valid_skill_id("a\\b"));

        assert!(is_valid_skill_rel_path("SKILL.md"));
        assert!(is_valid_skill_rel_path("assets/icon.png"));
        assert!(!is_valid_skill_rel_path(""));
        assert!(!is_valid_skill_rel_path("/SKILL.md"));
        assert!(!is_valid_skill_rel_path("a/../b.md"));
        assert!(!is_valid_skill_rel_path("a\\b.md"));
        assert!(!is_valid_skill_rel_path(".zenpie-managed.json"));
        assert!(!is_valid_skill_rel_path("sub/.zenpie-managed.json"));
        assert!(!is_valid_skill_rel_path(".git/config"));
    }

    #[test]
    fn walk_local_skill_dir_normalizes_text_preserves_binary_and_skips_managed_marker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let skill_dir = tmp.path().join("demo-skill");
        fs::create_dir_all(skill_dir.join("assets")).expect("mkdir assets");
        fs::write(skill_dir.join("SKILL.md"), b"# Demo\r\nLine 2").expect("write md");
        fs::write(skill_dir.join(SKILL_MANAGED_MARKER), b"{\"managed\":true}")
            .expect("write marker");
        let png_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];
        fs::write(skill_dir.join("assets/icon.png"), &png_bytes).expect("write png");

        let mut files = BTreeMap::new();
        let mut total = 0usize;
        walk_local_skill_dir("demo-skill", &skill_dir, "", &mut total, &mut files)
            .expect("walk skill");

        assert_eq!(
            files
                .get("local/skills/demo-skill/SKILL.md")
                .map(Vec::as_slice),
            Some(b"# Demo\nLine 2\n".as_slice()),
            "UTF-8 text files must be LF-normalized"
        );
        assert_eq!(
            files.get("local/skills/demo-skill/assets/icon.png"),
            Some(&png_bytes),
            "binary assets must preserve exact bytes"
        );
        assert!(
            !files.contains_key("local/skills/demo-skill/.zenpie-managed.json"),
            ".zenpie-managed.json must never be exported"
        );
    }

    #[test]
    fn empty_default_local_files_cover_new_domains() {
        let check = |p, b| is_empty_default_local_file(p, b, None);
        assert!(check(
            "gateway/policy.json",
            br#"{"model_policy":{},"provider_web_search_modes":{},"schema_version":1,"web_search_mode":"auto"}"#
        ));
        assert!(!check(
            "gateway/policy.json",
            br#"{"model_policy":{"global_max_context_tokens":65536},"web_search_mode":"auto"}"#
        ));
        assert!(check(
            "local/agent-sync-policies.json",
            br#"{"policies":{},"schema_version":1}"#
        ));
        assert!(check(
            "local/skills-manifest.json",
            br#"{"schema_version":1,"skills_lock":{"schema_version":1,"skills":{}}}"#
        ));
        assert!(check("local/desktop-prefs.json", br#"{}"#));
        assert!(!check(
            "local/desktop-prefs.json",
            br#"{"theme_preset":"custom","text_scale":1.2}"#
        ));
        assert!(is_empty_default_local_file(
            "gateway/plugins-desired.json",
            br#"{"plugins":[{"id":"tools-git-sync","active":true}],"agent_active":[]}"#,
            Some("tools-git-sync")
        ));
    }

    #[test]
    fn unsynced_device_treats_its_copies_of_remote_files_as_the_base() {
        let mut local = BTreeMap::new();
        local.insert(
            "gateway/router.json".to_string(),
            br#"{"settings":{"request_timeout_secs":5}}"#.to_vec(),
        );
        local.insert(
            "gateway/providers.json".to_string(),
            br#"{"settings":{"tools-model-catalog":{"seeded":true}}}"#.to_vec(),
        );
        let mut remote = BTreeMap::new();
        remote.insert(
            "gateway/router.json".to_string(),
            br#"{"settings":{"request_timeout_secs":600}}"#.to_vec(),
        );

        let base = effective_base_hashes(&SyncState::default(), &local, &remote, None);

        assert_eq!(
            base.get("gateway/router.json"),
            Some(&sha256_hex(&local["gateway/router.json"]))
        );
        assert!(
            !base.contains_key("gateway/providers.json"),
            "a file only this device has is still published"
        );

        let empty_remote = BTreeMap::new();
        let synced = SyncState {
            last_synced_commit: Some("commit".into()),
            ..SyncState::default()
        };
        assert!(
            effective_base_hashes(&synced, &local, &empty_remote, None).is_empty(),
            "a device that has synced keeps real three-way comparisons"
        );
        assert!(
            effective_base_hashes(&SyncState::default(), &local, &empty_remote, None).is_empty(),
            "an empty remote is filled from this device"
        );
    }
}
