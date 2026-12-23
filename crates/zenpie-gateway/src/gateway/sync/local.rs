use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use zenpie_x::sync::paths::is_safe_sync_segment;
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, SyncManifest, SyncState, canonical_json_bytes,
    is_hard_excluded, normalize_lf, resolve_value_paths, sanitize_value_paths, sha256_hex,
};
use zenpie_x::{atomic_write, atomic_write_restricted, remove_if_exists};

use crate::gateway::Shared;

use super::local_agent_settings::{
    AGENT_SETTINGS_PATH, UPDATE_PREFS_PATH, export_agent_settings, export_update_prefs,
    has_agent_plugin_settings, import_agent_settings, import_update_prefs,
    is_default_desktop_prefs, is_default_update_prefs,
};

const SKILLS_MANIFEST_PATH: &str = "local/skills-manifest.json";
const AGENT_SYNC_POLICIES_PATH: &str = "local/agent-sync-policies.json";
const DESKTOP_NODES_PATH: &str = "local/desktop-nodes.json";
const LOCAL_SKILLS_PREFIX: &str = "local/skills/";
const SKILL_MANAGED_MARKER: &str = ".zenpie-managed.json";
const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SKILLS_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const DESKTOP_PREFS_WHITELIST: &str = "schema_version,theme_preset,appearance_mode,ui_font,mono_font,text_scale,close_to_tray,reduce_motion,hide_accounts,sidebar_collapsed,plugin_section,installed_plugin_category,marketplace_plugin_category,last_page,last_scope,selections,filters,quota_provider_order,hidden_quota_providers";

fn read_json_file(path: &Path, label: &str) -> Result<Value, SyncError> {
    let raw = fs::read_to_string(path).map_err(|e| SyncError::Io(e.to_string()))?;
    zenpie_x::json::from_str(&raw).map_err(|e| SyncError::Invalid(format!("{label} 格式错误：{e}")))
}

fn parse_json_slice(bytes: &[u8], rel: &str) -> Result<Value, SyncError> {
    zenpie_x::json::from_slice(bytes)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))
}

fn write_canonical(path: &Path, val: &Value) -> Result<(), SyncError> {
    atomic_write(path, &canonical_json_bytes(val)).map_err(|e| SyncError::Io(e.to_string()))
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<fs::DirEntry>, SyncError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| SyncError::Io(e.to_string()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

fn parse_utf8_lf(bytes: &[u8], rel: &str) -> Result<Vec<u8>, SyncError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
    Ok(normalize_lf(text))
}

fn resolve_skill_file_path(
    s: &Shared,
    full_rel: &str,
    rest: &str,
) -> Result<(PathBuf, PathBuf), SyncError> {
    let Some((skill_id, rel_file)) = rest.split_once('/') else {
        return Err(SyncError::ExcludedPath(full_rel.to_string()));
    };
    if !is_valid_skill_id(skill_id)
        || !is_safe_sync_segment(skill_id)
        || !is_valid_skill_rel_path(rel_file)
        || !rel_file.split('/').all(is_safe_sync_segment)
    {
        return Err(SyncError::ExcludedPath(full_rel.to_string()));
    }
    let skill_dir = skills_local_dir(s).join(skill_id);
    let mut dest = skill_dir.clone();
    for seg in rel_file.split('/') {
        dest.push(seg);
    }
    Ok((skill_dir, dest))
}

fn skills_plugin_id(s: &Shared) -> Option<String> {
    crate::gateway::remote_agent::resolve_skills_plugin_id_from_disk(s)
}

fn apply_desktop_prefs(
    s: &Shared,
    src: Option<&serde_json::Map<String, Value>>,
) -> Result<(), SyncError> {
    let desktop_path = s.dirs.desktop_config_path();
    let existing = read_json_file(&desktop_path, "desktop-prefs.json")
        .ok()
        .and_then(|v| v.as_object().cloned());
    let mut current = match (existing, src) {
        (Some(m), _) => m,
        (None, Some(_)) => serde_json::Map::new(),
        (None, None) => return Ok(()),
    };
    for key in DESKTOP_PREFS_WHITELIST.split(',') {
        if let Some(v) = src.and_then(|m| m.get(key)) {
            current.insert(key.to_string(), v.clone());
        } else {
            current.remove(key);
        }
    }
    write_canonical(&desktop_path, &Value::Object(current))
}

fn check_skill_sizes(
    rel: &str,
    len: usize,
    total_bytes: &mut usize,
    import: bool,
) -> Result<(), SyncError> {
    if len > MAX_SKILL_FILE_BYTES {
        return Err(SyncError::Invalid(format!(
            "技能文件 {rel} 超过单文件同步上限（{MAX_SKILL_FILE_BYTES} 字节）"
        )));
    }
    *total_bytes = total_bytes.saturating_add(len);
    if *total_bytes > MAX_SKILLS_TOTAL_BYTES {
        let label = if import {
            "导入本机自建技能"
        } else {
            "本机自建技能"
        };
        return Err(SyncError::Invalid(format!(
            "{label}总大小超过同步上限（{MAX_SKILLS_TOTAL_BYTES} 字节）"
        )));
    }
    Ok(())
}

fn export_sanitized_json(
    path: &Path,
    label: &str,
    rel: &str,
    path_ctx: &PathContext,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SyncError> {
    if path.is_file() {
        let clean = sanitize_value_paths(&read_json_file(path, label)?, path_ctx)?;
        files.insert(rel.to_string(), canonical_json_bytes(&clean));
    }
    Ok(())
}

pub(super) fn export_local_files(
    s: &Shared,
    sync_cfg: &SyncConfig,
    path_ctx: &PathContext,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut files = BTreeMap::new();
    let profiles_dir = s.dirs.profiles_dir();
    if profiles_dir.is_dir() {
        export_sanitized_json(
            &profiles_dir.join("global.json"),
            "global.json",
            "local/profiles/global.json",
            path_ctx,
            &mut files,
        )?;
        let projects_dir = profiles_dir.join("projects");
        if projects_dir.is_dir() {
            for entry in sorted_dir_entries(&projects_dir)? {
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|x| x.to_str())
                    && is_safe_single_filename(fname, ".json")
                {
                    let rel = format!("local/profiles/projects/{fname}");
                    export_sanitized_json(&p, fname, &rel, path_ctx, &mut files)?;
                }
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
            for entry in sorted_dir_entries(&agents_md_dir)? {
                if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|x| x.to_str())
                    && is_safe_single_filename(fname, ".md")
                    && !fname.eq_ignore_ascii_case("AGENTS.md")
                {
                    let raw = fs::read_to_string(&p).map_err(|e| SyncError::Io(e.to_string()))?;
                    if !raw.trim().is_empty() {
                        files.insert(format!("local/agents-md/{fname}"), normalize_lf(&raw));
                    }
                }
            }
        }
    }

    export_skills_files(s, path_ctx, &mut files)?;
    export_sanitized_json(
        &agent_sync_policies_path(s),
        "agent-sync-policies.json",
        AGENT_SYNC_POLICIES_PATH,
        path_ctx,
        &mut files,
    )?;

    let nodes_path = desktop_nodes_disk_path(s);
    if sync_cfg.sync_peers_template && nodes_path.is_file() {
        let val = read_json_file(&nodes_path, "desktop-nodes.json")?;
        let clean = sanitize_value_paths(&sanitize_desktop_nodes_value(&val)?, path_ctx)?;
        files.insert(DESKTOP_NODES_PATH.into(), canonical_json_bytes(&clean));
    }

    if sync_cfg.sync_desktop_prefs {
        if let Ok(raw) = fs::read_to_string(s.dirs.desktop_config_path())
            && let Ok(Value::Object(map)) = zenpie_x::json::from_str::<Value>(&raw)
        {
            let safe: serde_json::Map<String, Value> = DESKTOP_PREFS_WHITELIST
                .split(',')
                .filter_map(|k| map.get(k).map(|v| (k.to_string(), v.clone())))
                .collect();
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

fn import_resolved_json(
    path: &Path,
    bytes: &[u8],
    rel: &str,
    path_ctx: &PathContext,
) -> Result<Value, SyncError> {
    let resolved = resolve_value_paths(&parse_json_slice(bytes, rel)?, path_ctx)?;
    write_canonical(path, &resolved)?;
    Ok(resolved)
}

fn safe_sub_path(
    dir: PathBuf,
    fname: &str,
    suffix: &str,
    rel: &str,
    disallow_upper: Option<&str>,
) -> Result<PathBuf, SyncError> {
    if !is_safe_single_filename(fname, suffix)
        || disallow_upper.is_some_and(|d| fname.eq_ignore_ascii_case(d))
    {
        return Err(SyncError::ExcludedPath(rel.to_string()));
    }
    Ok(dir.join(fname))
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
            let v = import_resolved_json(
                &s.dirs.profiles_dir().join("global.json"),
                bytes,
                rel,
                path_ctx,
            )?;
            collect_profile_agents(s, &v, &mut pending_agents);
        } else if let Some(fname) = rel.strip_prefix("local/profiles/projects/") {
            let dest = safe_sub_path(
                s.dirs.profiles_dir().join("projects"),
                fname,
                ".json",
                rel,
                None,
            )?;
            let v = import_resolved_json(&dest, bytes, rel, path_ctx)?;
            collect_profile_agents(s, &v, &mut pending_agents);
        } else if rel == "local/agents-md/AGENTS.md" {
            atomic_write(&s.dirs.global_agents_md_path(), &parse_utf8_lf(bytes, rel)?)
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_agents(s, &mut pending_agents);
        } else if let Some(fname) = rel.strip_prefix("local/agents-md/") {
            let dest = safe_sub_path(s.dirs.agents_md_dir(), fname, ".md", rel, Some("AGENTS.md"))?;
            atomic_write(&dest, &parse_utf8_lf(bytes, rel)?)
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_agents(s, &mut pending_agents);
        } else if rel == SKILLS_MANIFEST_PATH {
            import_skills_manifest(s, bytes, path_ctx, &mut pending_agents)?;
        } else if let Some(rest) = rel.strip_prefix(LOCAL_SKILLS_PREFIX) {
            import_local_skill_file(
                s,
                rel,
                rest,
                bytes,
                &mut imported_skill_bytes,
                &mut pending_agents,
            )?;
        } else if rel == AGENT_SYNC_POLICIES_PATH {
            let v = import_resolved_json(&agent_sync_policies_path(s), bytes, rel, path_ctx)?;
            collect_policy_agents(&v, &mut pending_agents);
        } else if rel == DESKTOP_NODES_PATH {
            let sanitized_nodes = sanitize_desktop_nodes_value(&parse_json_slice(bytes, rel)?)?;
            let mut resolved = resolve_value_paths(&sanitized_nodes, path_ctx)?;
            let disk_path = desktop_nodes_disk_path(s);
            let existing_keys =
                super::snapshot::read_desktop_node_admin_keys(&disk_path).unwrap_or_default();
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
        } else if rel == "local/desktop-prefs.json" {
            let val = parse_json_slice(bytes, rel)?;
            apply_desktop_prefs(s, Some(val.as_object().unwrap_or(&serde_json::Map::new())))?;
        } else if rel == UPDATE_PREFS_PATH {
            import_update_prefs(s, bytes)?;
        } else if rel == AGENT_SETTINGS_PATH {
            import_agent_settings(s, bytes)?;
        } else {
            continue;
        }
        applied.push(rel.clone());
    }
    Ok((applied, pending_agents.into_iter().collect()))
}

fn simple_delete_target(s: &Shared, rel: &str) -> Result<Option<(PathBuf, bool)>, SyncError> {
    Ok(match rel {
        "local/profiles/global.json" => Some((s.dirs.profiles_dir().join("global.json"), true)),
        "local/agents-md/AGENTS.md" => Some((s.dirs.global_agents_md_path(), true)),
        AGENT_SYNC_POLICIES_PATH => Some((agent_sync_policies_path(s), true)),
        DESKTOP_NODES_PATH => Some((desktop_nodes_disk_path(s), false)),
        UPDATE_PREFS_PATH => Some((s.dirs.update_prefs_path(), false)),
        _ => {
            if let Some(f) = rel.strip_prefix("local/profiles/projects/") {
                Some((
                    safe_sub_path(
                        s.dirs.profiles_dir().join("projects"),
                        f,
                        ".json",
                        rel,
                        None,
                    )?,
                    true,
                ))
            } else if let Some(f) = rel.strip_prefix("local/agents-md/") {
                Some((
                    safe_sub_path(s.dirs.agents_md_dir(), f, ".md", rel, Some("AGENTS.md"))?,
                    true,
                ))
            } else {
                None
            }
        }
    })
}

pub(super) fn delete_local_files(
    s: &Shared,
    local_deletions: &[String],
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let mut applied = Vec::new();
    let mut pending_agents: BTreeSet<String> = BTreeSet::new();
    let skills_root = skills_local_dir(s);
    for rel in local_deletions {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if let Some((path, mark_agents)) = simple_delete_target(s, rel)? {
            remove_if_exists(&path).map_err(|e| SyncError::Io(e.to_string()))?;
            if mark_agents {
                collect_installed_agents(s, &mut pending_agents);
            }
        } else if let Some(rest) = rel.strip_prefix(LOCAL_SKILLS_PREFIX) {
            let (skill_dir, target) = resolve_skill_file_path(s, rel, rest)?;
            remove_if_exists(&target).map_err(|e| SyncError::Io(e.to_string()))?;
            prune_empty_skill_dirs(&skills_root, &skill_dir, target.parent());
            collect_installed_agents(s, &mut pending_agents);
        } else if rel == "local/desktop-prefs.json" {
            apply_desktop_prefs(s, None)?;
        } else if rel == SKILLS_MANIFEST_PATH {
            remove_if_exists(&skills_lock_path(s)).map_err(|e| SyncError::Io(e.to_string()))?;
            if let Some(pid) = skills_plugin_id(s) {
                let mut current = read_agent_settings_map(s).unwrap_or_default();
                if current.remove(&pid).is_some() {
                    write_canonical(&agent_settings_path(s), &Value::Object(current))?;
                }
            }
            collect_installed_agents(s, &mut pending_agents);
        } else if rel == AGENT_SETTINGS_PATH {
            let skills_pid = skills_plugin_id(s);
            let mut current = read_agent_settings_map(s).unwrap_or_default();
            let before = current.len();
            current.retain(|pid, _| Some(pid.as_str()) == skills_pid.as_deref());
            if current.len() != before {
                atomic_write_restricted(
                    &agent_settings_path(s),
                    &canonical_json_bytes(&Value::Object(current)),
                )
                .map_err(|e| SyncError::Io(e.to_string()))?;
            }
        } else {
            continue;
        }
        applied.push(rel.clone());
    }
    Ok((applied, pending_agents.into_iter().collect()))
}

fn prune_empty_skill_dirs(skills_root: &Path, skill_dir: &Path, start: Option<&Path>) {
    let mut cur = start;
    while let Some(dir) = cur.filter(|d| *d != skills_root && d.starts_with(skills_root)) {
        if dir == skill_dir {
            let entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
            if entries.len() == 1 && entries[0].file_name().to_str() == Some(SKILL_MANAGED_MARKER) {
                let _ = remove_if_exists(&dir.join(SKILL_MANAGED_MARKER));
            }
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn collect_installed_agents(s: &Shared, out: &mut BTreeSet<String>) {
    let scan = zenpie_host::scan_root(&s.dirs.plugins(), &zenpie_host::HostPolicy::default());
    out.extend(
        scan.plugins
            .into_iter()
            .filter(|p| {
                p.manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == zenpie_host::Slot::Agent)
            })
            .map(|p| p.manifest.id),
    );
    if let Ok(val) = read_json_file(&agent_sync_policies_path(s), "agent-sync-policies.json") {
        collect_policy_agents(&val, out);
    }
}

fn collect_profile_agents(s: &Shared, profile: &Value, out: &mut BTreeSet<String>) {
    let before = out.len();
    out.extend(
        profile
            .get("agents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string),
    );
    if out.len() == before {
        collect_installed_agents(s, out);
    }
}

fn is_safe_single_filename(fname: &str, required_suffix: &str) -> bool {
    if !fname.ends_with(required_suffix)
        || fname.contains(['/', '\\'])
        || !is_safe_sync_segment(fname)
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

fn sanitize_desktop_nodes_value(val: &Value) -> Result<Value, SyncError> {
    let arr = val
        .as_array()
        .ok_or_else(|| SyncError::Invalid("desktop-nodes.json 必须是数组".into()))?;
    let out =
        arr.iter()
            .map(|item| {
                let mut obj = item.as_object().cloned().ok_or_else(|| {
                    SyncError::Invalid("desktop-nodes.json 条目必须是对象".into())
                })?;
                obj.remove("admin_key");
                obj.remove("admin_key_storage");
                Ok(Value::Object(obj))
            })
            .collect::<Result<Vec<_>, SyncError>>()?;
    Ok(Value::Array(out))
}

fn agent_sync_policies_path(s: &Shared) -> PathBuf {
    s.dirs.config.join("agent-sync-policies.json")
}

fn collect_policy_agents(policies_doc: &Value, out: &mut BTreeSet<String>) {
    if let Some(map) = policies_doc.get("policies").and_then(Value::as_object) {
        out.extend(
            map.keys()
                .map(|k| k.trim())
                .filter(|k| !k.is_empty())
                .map(str::to_string),
        );
    }
}

use crate::gateway::remote_agent::{
    agent_settings_path, is_valid_rel_file as is_valid_skill_rel_path, is_valid_skill_id,
    read_agent_settings_map, skills_local_dir, skills_lock_path,
};

fn has_skills_hub_settings(s: &Shared) -> bool {
    skills_plugin_id(s).is_some_and(|pid| {
        read_json_file(&agent_settings_path(s), "agent-settings.json").is_ok_and(|v| {
            v.get(&pid)
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty())
        })
    })
}

fn export_skills_files(
    s: &Shared,
    path_ctx: &PathContext,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SyncError> {
    let lock_path = skills_lock_path(s);
    let lock_val = lock_path
        .is_file()
        .then(|| read_json_file(&lock_path, "skills-lock.json"))
        .transpose()?;
    let resolved_skills_pid = skills_plugin_id(s);
    let settings_path = agent_settings_path(s);
    let hub_val = match resolved_skills_pid.as_deref() {
        Some(pid) if settings_path.is_file() => {
            read_json_file(&settings_path, "agent-settings.json")?
                .get(pid)
                .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
                .cloned()
        }
        _ => None,
    };

    if lock_val.is_some() || hub_val.is_some() {
        let mut manifest = serde_json::Map::from_iter([("schema_version".into(), json!(1))]);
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
        let mut total_bytes = 0usize;
        for entry in sorted_dir_entries(&local_root)? {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            if let Some(skill_id) = entry.file_name().to_str()
                && is_valid_skill_id(skill_id)
                && is_safe_sync_segment(skill_id)
            {
                walk_local_skill_dir(skill_id, &entry.path(), "", &mut total_bytes, files)?;
            }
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
    for entry in sorted_dir_entries(dir)? {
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
            || name.contains(['/', '\\'])
            || !is_safe_sync_segment(&name)
        {
            continue;
        }
        let rel_file = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        if !is_valid_skill_rel_path(&rel_file) {
            continue;
        }
        if meta.file_type().is_dir() {
            walk_local_skill_dir(skill_id, &path, &rel_file, total_bytes, files)?;
        } else if meta.file_type().is_file() {
            let repo_rel = format!("{LOCAL_SKILLS_PREFIX}{skill_id}/{rel_file}");
            if is_hard_excluded(&repo_rel) {
                continue;
            }
            if meta.len() > (MAX_SKILL_FILE_BYTES as u64).saturating_mul(2) {
                return Err(SyncError::Invalid(format!(
                    "技能文件 {repo_rel} 超过单文件同步上限（{MAX_SKILL_FILE_BYTES} 字节）"
                )));
            }
            let raw = fs::read(&path).map_err(|e| SyncError::Io(e.to_string()))?;
            let out_bytes = match std::str::from_utf8(&raw) {
                Ok(text) if !raw.contains(&0) => normalize_lf(text),
                _ => raw,
            };
            check_skill_sizes(&repo_rel, out_bytes.len(), total_bytes, false)?;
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
    let val = parse_json_slice(bytes, SKILLS_MANIFEST_PATH)?;
    let posix_ctx = PathContext {
        is_windows: false,
        ..path_ctx.clone()
    };
    let resolved = resolve_value_paths(&val, &posix_ctx)?;

    if let Some(lock_val) = resolved.get("skills_lock").filter(|v| !v.is_null()) {
        write_canonical(&skills_lock_path(s), lock_val)?;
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
        let mut current = read_agent_settings_map(s).unwrap_or_default();
        current.insert(target_pid, hub_val.clone());
        write_canonical(&agent_settings_path(s), &Value::Object(current))?;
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
    let (_, dest) = resolve_skill_file_path(s, full_rel, rest)?;
    check_skill_sizes(full_rel, bytes.len(), total_bytes, true)?;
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

fn empty_obj_field(v: &Value, k: &str) -> bool {
    v.get(k)
        .and_then(Value::as_object)
        .is_none_or(|m| m.is_empty())
}

fn empty_arr_field(v: &Value, k: &str) -> bool {
    v.get(k)
        .and_then(Value::as_array)
        .is_none_or(|a| a.is_empty())
}

fn is_null_or_empty_obj(v: Option<&Value>, sub_key: &str) -> bool {
    v.is_none_or(|o| {
        o.is_null()
            || o.as_object()
                .is_some_and(|m| m.is_empty() || empty_obj_field(o, sub_key))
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
    match rel {
        "gateway/router.json" => {
            empty_obj_field(&v, "settings")
                && empty_arr_field(&v, "zone_profiles")
                && v.get("router").is_none_or(|r| {
                    r.is_null()
                        || (empty_arr_field(r, "routes")
                            && empty_obj_field(r, "aliases")
                            && r.get("default_route").is_none_or(Value::is_null))
                })
        }
        "gateway/policy.json" => {
            v.get("model_policy").is_none_or(|mp| {
                mp.is_null()
                    || (mp
                        .get("global_max_context_tokens")
                        .is_none_or(Value::is_null)
                        && empty_obj_field(mp, "per_agent_max_context_tokens")
                        && empty_obj_field(mp, "per_agent_reasoning_effort"))
            }) && v
                .get("web_search_mode")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "auto")
                && empty_obj_field(&v, "provider_web_search_modes")
        }
        "gateway/mcp.json" => empty_obj_field(&v, "settings"),
        "gateway/pipeline.json" => {
            empty_obj_field(&v, "settings")
                && v.get("pipeline").is_none_or(|p| {
                    p.is_null()
                        || (empty_arr_field(p, "middlewares") && empty_arr_field(p, "observers"))
                })
        }
        "gateway/providers.json" => ["settings", "keypools", "granted_hosts", "model_visibility"]
            .iter()
            .all(|k| empty_obj_field(&v, k)),
        "gateway/plugins-desired.json" => {
            v.get("plugins")
                .and_then(Value::as_array)
                .is_none_or(|arr| {
                    arr.iter().all(|p| {
                        !p.get("active").and_then(Value::as_bool).unwrap_or(false)
                            || sync_plugin_id
                                .is_some_and(|sid| p.get("id").and_then(Value::as_str) == Some(sid))
                    })
                })
                && empty_arr_field(&v, "agent_active")
        }
        "gateway/peers-template.json" => empty_arr_field(&v, "peers"),
        SKILLS_MANIFEST_PATH => {
            is_null_or_empty_obj(v.get("skills_lock"), "skills")
                && v.get("skills_hub").is_none_or(|hub| {
                    hub.is_null()
                        || hub.as_object().is_some_and(|m| {
                            m.is_empty()
                                || hub.get("default").is_some_and(|d| {
                                    empty_arr_field(d, "skills")
                                        && empty_arr_field(d, "assignments")
                                })
                        })
                })
        }
        AGENT_SYNC_POLICIES_PATH => empty_obj_field(&v, "policies"),
        AGENT_SETTINGS_PATH => v.as_object().is_some_and(|m| {
            m.values()
                .all(|o| o.as_object().is_none_or(|x| x.is_empty()))
        }),
        DESKTOP_NODES_PATH => v.as_array().is_some_and(Vec::is_empty),
        "local/desktop-prefs.json" => is_default_desktop_prefs(&v),
        UPDATE_PREFS_PATH => is_default_update_prefs(&v),
        "secrets/secrets.enc.json" => empty_obj_field(&v, "entries"),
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
                && remote_files.contains_key(rel)
                && is_empty_default_local_file(rel, bytes, sync_plugin_id)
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
            let p = k.as_str();
            p != "manifest.json"
                && (include_local || !p.starts_with("local/"))
                && (sync_cfg.sync_desktop_prefs
                    || (p != "local/desktop-prefs.json" && p != UPDATE_PREFS_PATH))
                && (sync_cfg.sync_agents_md || !p.starts_with("local/agents-md/"))
                && (sync_cfg.sync_peers_template
                    || (p != "gateway/peers-template.json" && p != DESKTOP_NODES_PATH))
                && (sync_cfg.sync_secrets || !p.starts_with("secrets/"))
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
        for ok in ["my-skill", "code_review_2"] {
            assert!(is_valid_skill_id(ok));
        }
        for bad in ["", ".", "..", ".hidden", "a/b", "a\\b"] {
            assert!(!is_valid_skill_id(bad));
        }
        for ok in ["SKILL.md", "assets/icon.png"] {
            assert!(is_valid_skill_rel_path(ok));
        }
        for bad in [
            "",
            "/SKILL.md",
            "a/../b.md",
            "a\\b.md",
            ".zenpie-managed.json",
            "sub/.zenpie-managed.json",
            ".git/config",
        ] {
            assert!(!is_valid_skill_rel_path(bad));
        }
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
        for (p, b, expect) in [
            (
                "gateway/policy.json",
                br#"{"model_policy":{},"provider_web_search_modes":{},"schema_version":1,"web_search_mode":"auto"}"#.as_slice(),
                true,
            ),
            (
                "gateway/policy.json",
                br#"{"model_policy":{"global_max_context_tokens":65536},"web_search_mode":"auto"}"#,
                false,
            ),
            ("local/agent-sync-policies.json", br#"{"policies":{},"schema_version":1}"#, true),
            (
                "local/skills-manifest.json",
                br#"{"schema_version":1,"skills_lock":{"schema_version":1,"skills":{}}}"#,
                true,
            ),
            ("local/desktop-prefs.json", br#"{}"#, true),
            ("local/desktop-prefs.json", br#"{"theme_preset":"custom","text_scale":1.2}"#, false),
        ] {
            assert_eq!(check(p, b), expect, "{p}");
        }
        assert!(is_empty_default_local_file(
            "gateway/plugins-desired.json",
            br#"{"plugins":[{"id":"tools-git-sync","active":true}],"agent_active":[]}"#,
            Some("tools-git-sync")
        ));
    }

    #[test]
    fn unsynced_device_only_fabricates_base_for_empty_default_overlapping_files() {
        let local = BTreeMap::from([
            ("gateway/router.json".into(), br#"{"settings":{"request_timeout_secs":5}}"#.to_vec()),
            (
                "gateway/policy.json".into(),
                br#"{"model_policy":{},"provider_web_search_modes":{},"schema_version":1,"web_search_mode":"auto"}"#.to_vec(),
            ),
        ]);
        let remote = BTreeMap::from([
            (
                "gateway/router.json".into(),
                br#"{"settings":{"request_timeout_secs":600}}"#.to_vec(),
            ),
            (
                "gateway/policy.json".into(),
                br#"{"model_policy":{"global_max_context_tokens":65536},"web_search_mode":"auto"}"#
                    .to_vec(),
            ),
        ]);
        let base = effective_base_hashes(&SyncState::default(), &local, &remote, None);
        assert!(!base.contains_key("gateway/router.json"));
        assert_eq!(
            base.get("gateway/policy.json"),
            Some(&sha256_hex(&local["gateway/policy.json"]))
        );
        let empty = BTreeMap::new();
        let synced = SyncState {
            last_synced_commit: Some("commit".into()),
            ..SyncState::default()
        };
        assert!(effective_base_hashes(&synced, &local, &empty, None).is_empty());
        assert!(effective_base_hashes(&SyncState::default(), &local, &empty, None).is_empty());
    }
}
