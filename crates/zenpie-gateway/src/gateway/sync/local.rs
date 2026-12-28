use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use zenpie_x::json::{Map, Value, json};
use zenpie_x::sync::paths::is_safe_sync_segment;
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, SyncManifest, SyncState, canonical_json_bytes,
    is_hard_excluded, normalize_lf, resolve_value_paths, sanitize_value_paths, sha256_hex,
};
use zenpie_x::{atomic_write, atomic_write_restricted, remove_if_exists};

use super::local_agent_settings::{
    AGENT_SETTINGS_PATH, UPDATE_PREFS_PATH, copy_fields, export_agent_settings,
    export_update_prefs, has_agent_plugin_settings, import_agent_settings, import_update_prefs,
    is_default_desktop_prefs, is_default_update_prefs, parse_json_slice, read_json_obj,
};
use crate::gateway::Shared;
use crate::gateway::remote_agent::{
    agent_settings_path, is_valid_rel_file as is_valid_skill_rel_path, is_valid_skill_id,
    read_agent_settings_map, resolve_skills_plugin_id_from_disk, skills_local_dir,
    skills_lock_path,
};

const GLOBAL_PROFILE_PATH: &str = "local/profiles/global.json";
const PROJECTS_PREFIX: &str = "local/profiles/projects/";
const GLOBAL_AGENTS_MD_PATH: &str = "local/agents-md/AGENTS.md";
const AGENTS_MD_PREFIX: &str = "local/agents-md/";
const SKILLS_MANIFEST_PATH: &str = "local/skills-manifest.json";
const AGENT_SYNC_POLICIES_PATH: &str = "local/agent-sync-policies.json";
const DESKTOP_NODES_PATH: &str = "local/desktop-nodes.json";
const DESKTOP_PREFS_PATH: &str = "local/desktop-prefs.json";
const LOCAL_SKILLS_PREFIX: &str = "local/skills/";
const SKILL_MANAGED_MARKER: &str = ".zenpie-managed.json";
const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SKILLS_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const DESKTOP_PREFS_FIELDS: &[&str] = &[
    "schema_version",
    "theme_preset",
    "appearance_mode",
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

fn io_err(e: std::io::Error) -> SyncError {
    SyncError::Io(e.to_string())
}

fn read_json_file(path: &Path, label: &str) -> Result<Value, SyncError> {
    let raw = fs::read_to_string(path).map_err(io_err)?;
    zenpie_x::json::from_str(&raw).map_err(|e| SyncError::Invalid(format!("{label} 格式错误：{e}")))
}

fn write_json(path: &Path, val: &Value, restricted: bool) -> Result<(), SyncError> {
    let bytes = canonical_json_bytes(val);
    let res = if restricted {
        atomic_write_restricted(path, &bytes)
    } else {
        atomic_write(path, &bytes)
    };
    res.map_err(io_err)
}

fn rm_io(path: &Path) -> Result<(), SyncError> {
    remove_if_exists(path).map_err(io_err)
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<fs::DirEntry>, SyncError> {
    let mut entries: Vec<_> = fs::read_dir(dir).map_err(io_err)?.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn parse_utf8_lf(bytes: &[u8], rel: &str) -> Result<Vec<u8>, SyncError> {
    std::str::from_utf8(bytes)
        .map(normalize_lf)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))
}

fn desktop_nodes_disk_path(s: &Shared) -> PathBuf {
    s.dirs.data.join("desktop-nodes.json")
}

fn agent_sync_policies_path(s: &Shared) -> PathBuf {
    s.dirs.config.join("agent-sync-policies.json")
}

fn is_file_non_symlink(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
}

fn mutate_agent_settings(
    s: &Shared,
    restricted: bool,
    f: impl FnOnce(&mut Map<String, Value>) -> bool,
) -> Result<(), SyncError> {
    let mut current = read_agent_settings_map(s).unwrap_or_default();
    if f(&mut current) {
        write_json(&agent_settings_path(s), &Value::Object(current), restricted)?;
        if let Some(host) = &s.local_host {
            host.reload_settings_from_disk();
        }
    }
    Ok(())
}

fn is_safe_single_filename(fname: &str, suffix: &str) -> bool {
    if !fname.ends_with(suffix) || fname.contains(['/', '\\']) || !is_safe_sync_segment(fname) {
        return false;
    }
    let mut comps = Path::new(fname).components();
    matches!(comps.next(), Some(Component::Normal(seg)) if seg == std::ffi::OsStr::new(fname))
        && comps.next().is_none()
}

fn safe_sub_path(
    dir: PathBuf,
    fname: &str,
    suffix: &str,
    rel: &str,
    disallow_ci: Option<&str>,
) -> Result<PathBuf, SyncError> {
    if !is_safe_single_filename(fname, suffix)
        || disallow_ci.is_some_and(|d| fname.eq_ignore_ascii_case(d))
    {
        return Err(SyncError::ExcludedPath(rel.to_string()));
    }
    Ok(dir.join(fname))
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
    let dest = rel_file
        .split('/')
        .fold(skill_dir.clone(), |p, seg| p.join(seg));
    Ok((skill_dir, dest))
}

fn apply_desktop_prefs(s: &Shared, src: Option<&Map<String, Value>>) -> Result<(), SyncError> {
    let path = s.dirs.desktop_config_path();
    let mut current = match (read_json_obj(&path), src) {
        (Some(m), _) => m,
        (None, Some(_)) => Map::new(),
        (None, None) => return Ok(()),
    };
    copy_fields(&mut current, src, DESKTOP_PREFS_FIELDS, true);
    write_json(&path, &Value::Object(current), false)
}

fn check_skill_sizes(
    rel: &str,
    len: usize,
    total: &mut usize,
    import: bool,
) -> Result<(), SyncError> {
    if len > MAX_SKILL_FILE_BYTES {
        return Err(SyncError::Invalid(format!(
            "技能文件 {rel} 超过单文件同步上限（{MAX_SKILL_FILE_BYTES} 字节）"
        )));
    }
    *total = total.saturating_add(len);
    if *total > MAX_SKILLS_TOTAL_BYTES {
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

fn export_dir_matching(
    dir: &Path,
    suffix: &str,
    disallow_ci: Option<&str>,
    files_only: bool,
    mut f: impl FnMut(&Path, &str) -> Result<(), SyncError>,
) -> Result<(), SyncError> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in sorted_dir_entries(dir)? {
        if files_only && !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let p = entry.path();
        if let Some(name) = p.file_name().and_then(|x| x.to_str())
            && is_safe_single_filename(name, suffix)
            && !disallow_ci.is_some_and(|d| name.eq_ignore_ascii_case(d))
        {
            f(&p, name)?;
        }
    }
    Ok(())
}

fn export_agents_md_file(
    path: &Path,
    rel: String,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SyncError> {
    let raw = fs::read_to_string(path).map_err(io_err)?;
    if !raw.trim().is_empty() {
        files.insert(rel, normalize_lf(&raw));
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
            GLOBAL_PROFILE_PATH,
            path_ctx,
            &mut files,
        )?;
        export_dir_matching(
            &profiles_dir.join("projects"),
            ".json",
            None,
            false,
            |p, name| {
                let rel = format!("{PROJECTS_PREFIX}{name}");
                export_sanitized_json(p, name, &rel, path_ctx, &mut files)
            },
        )?;
    }
    if sync_cfg.sync_agents_md {
        let global_agents = s.dirs.global_agents_md_path();
        if is_file_non_symlink(&global_agents) {
            export_agents_md_file(&global_agents, GLOBAL_AGENTS_MD_PATH.into(), &mut files)?;
        }
        export_dir_matching(
            &s.dirs.agents_md_dir(),
            ".md",
            Some("AGENTS.md"),
            true,
            |p, name| export_agents_md_file(p, format!("{AGENTS_MD_PREFIX}{name}"), &mut files),
        )?;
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
        let raw = read_json_file(&nodes_path, "desktop-nodes.json")?;
        let clean = sanitize_value_paths(&sanitize_desktop_nodes_value(&raw)?, path_ctx)?;
        files.insert(DESKTOP_NODES_PATH.into(), canonical_json_bytes(&clean));
    }
    if sync_cfg.sync_desktop_prefs {
        if let Some(map) = read_json_obj(&s.dirs.desktop_config_path()) {
            let mut safe = Map::new();
            copy_fields(&mut safe, Some(&map), DESKTOP_PREFS_FIELDS, false);
            if !safe.is_empty() {
                files.insert(
                    DESKTOP_PREFS_PATH.into(),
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
    write_json(path, &resolved, false)?;
    Ok(resolved)
}

const KIND_PROFILE: u8 = 0;
const KIND_AGENTS_MD: u8 = 1;
const KIND_POLICIES: u8 = 2;
const KIND_NODES: u8 = 3;
const KIND_UPDATE_PREFS: u8 = 4;

fn simple_target(s: &Shared, rel: &str) -> Result<Option<(PathBuf, u8)>, SyncError> {
    Ok(match rel {
        GLOBAL_PROFILE_PATH => Some((s.dirs.profiles_dir().join("global.json"), KIND_PROFILE)),
        GLOBAL_AGENTS_MD_PATH => Some((s.dirs.global_agents_md_path(), KIND_AGENTS_MD)),
        AGENT_SYNC_POLICIES_PATH => Some((agent_sync_policies_path(s), KIND_POLICIES)),
        DESKTOP_NODES_PATH => Some((desktop_nodes_disk_path(s), KIND_NODES)),
        UPDATE_PREFS_PATH => Some((s.dirs.update_prefs_path(), KIND_UPDATE_PREFS)),
        _ => {
            if let Some(f) = rel.strip_prefix(PROJECTS_PREFIX) {
                let d = s.dirs.profiles_dir().join("projects");
                Some((safe_sub_path(d, f, ".json", rel, None)?, KIND_PROFILE))
            } else if let Some(f) = rel.strip_prefix(AGENTS_MD_PREFIX) {
                let d = s.dirs.agents_md_dir();
                Some((
                    safe_sub_path(d, f, ".md", rel, Some("AGENTS.md"))?,
                    KIND_AGENTS_MD,
                ))
            } else {
                None
            }
        }
    })
}

pub(super) fn import_local_files(
    s: &Shared,
    local_updates: &BTreeMap<String, Vec<u8>>,
    path_ctx: &PathContext,
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let (mut applied, mut pending, mut skill_bytes) = (Vec::new(), BTreeSet::new(), 0usize);
    for (rel, bytes) in local_updates {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if let Some((path, kind)) = simple_target(s, rel)? {
            match kind {
                KIND_PROFILE => {
                    let v = import_resolved_json(&path, bytes, rel, path_ctx)?;
                    collect_profile_agents(s, &v, &mut pending);
                }
                KIND_AGENTS_MD => {
                    atomic_write(&path, &parse_utf8_lf(bytes, rel)?).map_err(io_err)?;
                    collect_installed_agents(s, &mut pending);
                }
                KIND_POLICIES => {
                    let v = import_resolved_json(&path, bytes, rel, path_ctx)?;
                    collect_policy_agents(&v, &mut pending);
                }
                KIND_NODES => {
                    let sanitized = sanitize_desktop_nodes_value(&parse_json_slice(bytes, rel)?)?;
                    let mut resolved = resolve_value_paths(&sanitized, path_ctx)?;
                    let keys =
                        super::snapshot::read_desktop_node_admin_keys(&path).unwrap_or_default();
                    if !keys.is_empty()
                        && let Some(arr) = resolved.as_array_mut()
                    {
                        for obj in arr.iter_mut().filter_map(Value::as_object_mut) {
                            if let Some(id) = obj.get("id").and_then(Value::as_str)
                                && let Some(key) = keys.get(id)
                            {
                                obj.insert("admin_key".into(), json!(key));
                            }
                        }
                    }
                    write_json(&path, &resolved, true)?;
                }
                _ => import_update_prefs(s, bytes)?,
            }
        } else if rel == SKILLS_MANIFEST_PATH {
            import_skills_manifest(s, bytes, path_ctx, &mut pending)?;
        } else if let Some(rest) = rel.strip_prefix(LOCAL_SKILLS_PREFIX) {
            let (_, dest) = resolve_skill_file_path(s, rel, rest)?;
            check_skill_sizes(rel, bytes.len(), &mut skill_bytes, true)?;
            atomic_write(&dest, bytes).map_err(io_err)?;
            collect_installed_agents(s, &mut pending);
        } else if rel == DESKTOP_PREFS_PATH {
            let val = parse_json_slice(bytes, rel)?;
            let empty = Map::new();
            apply_desktop_prefs(s, Some(val.as_object().unwrap_or(&empty)))?;
        } else if rel == AGENT_SETTINGS_PATH {
            import_agent_settings(s, bytes)?;
        } else {
            continue;
        }
        applied.push(rel.clone());
    }
    Ok((applied, pending.into_iter().collect()))
}

pub(super) fn delete_local_files(
    s: &Shared,
    local_deletions: &[String],
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let (mut applied, mut pending) = (Vec::new(), BTreeSet::new());
    let skills_root = skills_local_dir(s);
    for rel in local_deletions {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if let Some((path, kind)) = simple_target(s, rel)? {
            rm_io(&path)?;
            if kind <= KIND_POLICIES {
                collect_installed_agents(s, &mut pending);
            }
        } else if let Some(rest) = rel.strip_prefix(LOCAL_SKILLS_PREFIX) {
            let (skill_dir, target) = resolve_skill_file_path(s, rel, rest)?;
            rm_io(&target)?;
            prune_empty_skill_dirs(&skills_root, &skill_dir, target.parent());
            collect_installed_agents(s, &mut pending);
        } else if rel == DESKTOP_PREFS_PATH {
            apply_desktop_prefs(s, None)?;
        } else if rel == SKILLS_MANIFEST_PATH {
            rm_io(&skills_lock_path(s))?;
            if let Some(pid) = resolve_skills_plugin_id_from_disk(s) {
                mutate_agent_settings(s, false, |m| m.remove(&pid).is_some())?;
            }
            collect_installed_agents(s, &mut pending);
        } else if rel == AGENT_SETTINGS_PATH {
            let skills_pid = resolve_skills_plugin_id_from_disk(s);
            mutate_agent_settings(s, true, |m| {
                let before = m.len();
                m.retain(|pid, _| Some(pid.as_str()) == skills_pid.as_deref());
                m.len() != before
            })?;
        } else {
            continue;
        }
        applied.push(rel.clone());
    }
    Ok((applied, pending.into_iter().collect()))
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

fn sanitize_desktop_nodes_value(val: &Value) -> Result<Value, SyncError> {
    let arr = val
        .as_array()
        .ok_or_else(|| SyncError::Invalid("desktop-nodes.json 必须是数组".into()))?;
    arr.iter()
        .map(|item| {
            let mut obj = item
                .as_object()
                .cloned()
                .ok_or_else(|| SyncError::Invalid("desktop-nodes.json 条目必须是对象".into()))?;
            obj.remove("admin_key");
            obj.remove("admin_key_storage");
            Ok(Value::Object(obj))
        })
        .collect::<Result<Vec<_>, SyncError>>()
        .map(Value::Array)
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

fn has_skills_hub_settings(s: &Shared) -> bool {
    resolve_skills_plugin_id_from_disk(s).is_some_and(|pid| {
        read_json_obj(&agent_settings_path(s)).is_some_and(|m| {
            m.get(&pid)
                .and_then(Value::as_object)
                .is_some_and(|x| !x.is_empty())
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
    let skills_pid = resolve_skills_plugin_id_from_disk(s);
    let hub_val = skills_pid
        .as_deref()
        .and_then(|pid| read_json_obj(&agent_settings_path(s))?.remove(pid))
        .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()));
    if lock_val.is_some() || hub_val.is_some() {
        let mut manifest = Map::from_iter([("schema_version".into(), json!(1))]);
        for (k, v) in [
            ("skills_lock", lock_val),
            ("skills_plugin_id", skills_pid.map(Value::String)),
            ("skills_hub", hub_val),
        ] {
            if let Some(val) = v {
                manifest.insert(k.into(), val);
            }
        }
        let clean = sanitize_value_paths(&Value::Object(manifest), path_ctx)?;
        files.insert(SKILLS_MANIFEST_PATH.into(), canonical_json_bytes(&clean));
    }
    let local_root = skills_local_dir(s);
    if local_root
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_dir())
    {
        let mut total = 0usize;
        for entry in sorted_dir_entries(&local_root)? {
            let p = entry.path();
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_dir())
                && let Some(id) = entry.file_name().to_str()
                && is_valid_skill_id(id)
                && is_safe_sync_segment(id)
            {
                walk_local_skill_dir(id, &p, "", &mut total, files)?;
            }
        }
    }
    Ok(())
}

fn walk_local_skill_dir(
    skill_id: &str,
    dir: &Path,
    prefix: &str,
    total: &mut usize,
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
        let rel_file = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if !is_valid_skill_rel_path(&rel_file) {
            continue;
        }
        if meta.file_type().is_dir() {
            walk_local_skill_dir(skill_id, &path, &rel_file, total, files)?;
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
            let raw = fs::read(&path).map_err(io_err)?;
            let out = match std::str::from_utf8(&raw) {
                Ok(t) if !raw.contains(&0) => normalize_lf(t),
                _ => raw,
            };
            check_skill_sizes(&repo_rel, out.len(), total, false)?;
            files.insert(repo_rel, out);
        }
    }
    Ok(())
}

fn import_skills_manifest(
    s: &Shared,
    bytes: &[u8],
    path_ctx: &PathContext,
    pending: &mut BTreeSet<String>,
) -> Result<(), SyncError> {
    let val = parse_json_slice(bytes, SKILLS_MANIFEST_PATH)?;
    let ctx = PathContext {
        is_windows: false,
        ..path_ctx.clone()
    };
    let resolved = resolve_value_paths(&val, &ctx)?;
    if let Some(lock_val) = resolved.get("skills_lock").filter(|v| !v.is_null()) {
        write_json(&skills_lock_path(s), lock_val, false)?;
    }
    if let Some(hub_val) = resolved.get("skills_hub").filter(|v| v.is_object())
        && let Some(pid) = resolved
            .get("skills_plugin_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or_else(|| resolve_skills_plugin_id_from_disk(s))
    {
        mutate_agent_settings(s, false, |m| {
            m.insert(pid, hub_val.clone());
            true
        })?;
    }
    collect_installed_agents(s, pending);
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

fn is_enabled_local_key(k: &str, c: &SyncConfig) -> bool {
    k.starts_with("local/profiles/")
        || k.starts_with(LOCAL_SKILLS_PREFIX)
        || matches!(
            k,
            SKILLS_MANIFEST_PATH | AGENT_SYNC_POLICIES_PATH | AGENT_SETTINGS_PATH
        )
        || (c.sync_peers_template && k == DESKTOP_NODES_PATH)
        || (c.sync_desktop_prefs && matches!(k, DESKTOP_PREFS_PATH | UPDATE_PREFS_PATH))
        || (c.sync_agents_md && k.starts_with(AGENTS_MD_PREFIX))
}

pub(super) fn remote_has_enabled_local_domain(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
) -> bool {
    remote.keys().any(|k| is_enabled_local_key(k, sync_cfg))
}

fn empty_obj(v: &Value, k: &str) -> bool {
    v.get(k)
        .and_then(Value::as_object)
        .is_none_or(Map::is_empty)
}

fn empty_arr(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_array).is_none_or(Vec::is_empty)
}

fn null_or(v: &Value, k: &str, f: impl FnOnce(&Value) -> bool) -> bool {
    v.get(k).is_none_or(|x| x.is_null() || f(x))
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
            empty_obj(&v, "settings")
                && empty_arr(&v, "zone_profiles")
                && null_or(&v, "router", |r| {
                    empty_arr(r, "routes")
                        && empty_obj(r, "aliases")
                        && null_or(r, "default_route", |_| false)
                })
        }
        "gateway/policy.json" => {
            null_or(&v, "model_policy", |mp| {
                null_or(mp, "global_max_context_tokens", |_| false)
                    && empty_obj(mp, "per_agent_max_context_tokens")
                    && empty_obj(mp, "per_agent_reasoning_effort")
            }) && v
                .get("web_search_mode")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "auto")
                && empty_obj(&v, "provider_web_search_modes")
        }
        "gateway/mcp.json" => empty_obj(&v, "settings"),
        "gateway/pipeline.json" => {
            empty_obj(&v, "settings")
                && null_or(&v, "pipeline", |p| {
                    empty_arr(p, "middlewares") && empty_arr(p, "observers")
                })
        }
        "gateway/providers.json" => ["settings", "keypools", "granted_hosts", "model_visibility"]
            .iter()
            .all(|k| empty_obj(&v, k)),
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
                && empty_arr(&v, "agent_active")
        }
        "gateway/peers-template.json" => empty_arr(&v, "peers"),
        SKILLS_MANIFEST_PATH => {
            null_or(&v, "skills_lock", |o| {
                o.as_object()
                    .is_some_and(|m| m.is_empty() || empty_obj(o, "skills"))
            }) && null_or(&v, "skills_hub", |hub| {
                hub.as_object().is_some_and(|m| {
                    m.is_empty()
                        || hub
                            .get("default")
                            .is_some_and(|d| empty_arr(d, "skills") && empty_arr(d, "assignments"))
                })
            })
        }
        AGENT_SYNC_POLICIES_PATH => empty_obj(&v, "policies"),
        AGENT_SETTINGS_PATH => v
            .as_object()
            .is_some_and(|m| m.values().all(|o| o.as_object().is_none_or(Map::is_empty))),
        DESKTOP_NODES_PATH => v.as_array().is_some_and(Vec::is_empty),
        DESKTOP_PREFS_PATH => is_default_desktop_prefs(&v),
        UPDATE_PREFS_PATH => is_default_update_prefs(&v),
        "secrets/secrets.enc.json" => empty_obj(&v, "entries"),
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
                && if p.starts_with("local/") {
                    include_local && is_enabled_local_key(p, sync_cfg)
                } else {
                    (sync_cfg.sync_peers_template || p != "gateway/peers-template.json")
                        && (sync_cfg.sync_secrets || !p.starts_with("secrets/"))
                }
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub(super) fn extract_pending_agent_active(
    gw_files: &BTreeMap<String, String>,
    pending_install: &[String],
) -> Vec<String> {
    let Some(v) = gw_files
        .get("gateway/plugins-desired.json")
        .and_then(|raw| zenpie_x::json::from_str::<Value>(raw).ok())
    else {
        return Vec::new();
    };
    let pending: BTreeSet<&str> = pending_install.iter().map(String::as_str).collect();
    v.get("agent_active")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| pending.contains(*id))
        .map(str::to_string)
        .collect()
}

pub(super) fn parse_remote_manifest(remote: &BTreeMap<String, Vec<u8>>) -> Option<SyncManifest> {
    remote
        .get("manifest.json")
        .and_then(|raw| zenpie_x::json::from_slice(raw).ok())
}

pub(super) fn refresh_local_timestamps(
    state: &mut SyncState,
    local_files: &BTreeMap<String, Vec<u8>>,
    now: u64,
    sync_plugin_id: Option<&str>,
) {
    for (path, bytes) in local_files {
        let hash = sha256_hex(bytes);
        let prev = state
            .local_file_hashes
            .get(path)
            .or_else(|| state.base_hashes.get(path));
        if prev != Some(&hash) {
            let init = state.last_synced_commit.is_none()
                && prev.is_none()
                && is_empty_default_local_file(path, bytes, sync_plugin_id);
            state.local_file_hashes.insert(path.clone(), hash);
            if init {
                state.local_file_updated_at.entry(path.clone()).or_insert(0);
            } else {
                state.local_file_updated_at.insert(path.clone(), now);
            }
        }
    }
    let removed: Vec<String> = state
        .local_file_hashes
        .keys()
        .filter(|k| !local_files.contains_key(*k))
        .cloned()
        .collect();
    for path in removed {
        state.local_file_hashes.remove(&path);
        state.local_file_updated_at.insert(path, now);
    }
}
