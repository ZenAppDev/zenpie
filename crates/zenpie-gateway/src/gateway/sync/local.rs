//! 本机 `local/*` 规范文件导出/导入及三方比较基线裁剪实现。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;
use zenpie_x::atomic_write;
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, SyncState, canonical_json_bytes, is_hard_excluded,
    normalize_lf, resolve_value_paths, sanitize_value_paths, sha256_hex,
};

use crate::gateway::Shared;

/// 导出本机 `local/profiles/*`、`local/agents-md/*` 与跨设备 `local/desktop-prefs.json`（硬排除窗口坐标）。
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
            let val: Value = serde_json::from_str(&raw)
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
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| SyncError::Invalid(format!("{fname} 格式错误：{e}")))?;
                let clean = sanitize_value_paths(&val, path_ctx)?;
                files.insert(
                    format!("local/profiles/projects/{fname}"),
                    canonical_json_bytes(&clean),
                );
            }
        }
    }

    // 受管 AGENTS.md 全局与模板指令规则（13 规范 §3.1，统一 LF 换行；绝不直接读取/改写原生 Agent 文件）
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

    // 跨设备桌面偏好（硬排除窗口坐标 { x, y, width, height }，13 规范 §3.2）
    if sync_cfg.sync_desktop_prefs {
        let desktop_path = s.dirs.desktop_config_path();
        if let Ok(raw) = fs::read_to_string(&desktop_path)
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
        {
            let mut safe = serde_json::Map::new();
            for key in ["theme", "sidebar_collapsed", "last_page", "preferred_scope"] {
                if let Some(v) = map.get(key) {
                    safe.insert(key.to_string(), v.clone());
                }
            }
            if !safe.is_empty() {
                files.insert(
                    "local/desktop-prefs.json".into(),
                    canonical_json_bytes(&Value::Object(safe)),
                );
            }
        }
    }
    Ok(files)
}

/// 导入 `local/*` 到 `~/.zenpie/config/`；若更新了 Profile 或 `AGENTS.md`，仅返回受影响 Agent id 列表标记为 `PendingSync`，
/// 绝不直接修改 `~/.claude` / `~/.codex` 等原生配置文件（13 规范 §3.2 / §6.2 / `E2E-SYNC-005`）。
pub(super) fn import_local_files(
    s: &Shared,
    local_updates: &BTreeMap<String, Vec<u8>>,
    path_ctx: &PathContext,
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let mut applied = Vec::new();
    let mut pending_agents: BTreeSet<String> = BTreeSet::new();

    for (rel, bytes) in local_updates {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if rel == "local/profiles/global.json" {
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("global.json");
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(&resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/profiles/projects/") {
            if !fname.ends_with(".json") || fname.contains('/') || fname.contains("..") {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("projects").join(fname);
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(&resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == "local/agents-md/AGENTS.md" {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.global_agents_md_path(), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_or_default_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/agents-md/") {
            if fname.is_empty()
                || !fname.ends_with(".md")
                || fname.eq_ignore_ascii_case("AGENTS.md")
                || fname.contains('/')
                || fname.contains('\\')
                || fname.contains("..")
            {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.agents_md_dir().join(fname), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_or_default_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == "local/desktop-prefs.json" {
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            // 仅合并非坐标跨设备字段，保留本机窗口坐标不动
            let desktop_path = s.dirs.desktop_config_path();
            let mut current = fs::read_to_string(&desktop_path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(src) = val.as_object() {
                for key in ["theme", "sidebar_collapsed", "last_page", "preferred_scope"] {
                    if let Some(v) = src.get(key) {
                        current.insert(key.to_string(), v.clone());
                    }
                }
            }
            atomic_write(
                &desktop_path,
                &canonical_json_bytes(&Value::Object(current)),
            )
            .map_err(|e| SyncError::Io(e.to_string()))?;
            applied.push(rel.clone());
        }
    }
    Ok((applied, pending_agents.into_iter().collect()))
}

fn collect_installed_or_default_agents(s: &Shared, out: &mut BTreeSet<String>) {
    let mut found = false;
    if let Ok(entries) = fs::read_dir(s.dirs.plugins()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() || !p.join("plugin.toml").is_file() {
                continue;
            }
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && let Some(agent_id) = name.strip_prefix("agent-")
                && !agent_id.is_empty()
            {
                out.insert(agent_id.to_string());
                found = true;
            }
        }
    }
    if !found {
        for default_agent in ["claude", "codex"] {
            out.insert(default_agent.to_string());
        }
    }
}

fn collect_profile_agents(profile: &Value, out: &mut BTreeSet<String>) {
    if let Some(arr) = profile.get("agents").and_then(Value::as_array) {
        for a in arr {
            if let Some(id) = a.as_str()
                && !id.trim().is_empty()
            {
                out.insert(id.to_string());
            }
        }
    }
    if out.is_empty() {
        // 默认通知常见受管 Agent 待审阅 SyncPlan Diff
        for default_agent in ["claude", "codex"] {
            out.insert(default_agent.to_string());
        }
    }
}

pub(super) fn has_local_domain_data(s: &Shared, sync_cfg: &SyncConfig) -> bool {
    s.dirs.profiles_dir().is_dir()
        || (sync_cfg.sync_desktop_prefs && s.dirs.desktop_config_path().is_file())
        || (sync_cfg.sync_agents_md
            && (s.dirs.global_agents_md_path().is_file() || s.dirs.agents_md_dir().is_dir()))
}

pub(super) fn remote_has_enabled_local_domain(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
) -> bool {
    remote.keys().any(|k| {
        k.starts_with("local/profiles/")
            || (sync_cfg.sync_desktop_prefs && k == "local/desktop-prefs.json")
            || (sync_cfg.sync_agents_md && k.starts_with("local/agents-md/"))
    })
}

fn is_empty_default_local_file(rel: &str, bytes: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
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
        "gateway/router.json" => empty_obj("settings") && empty_arr("zone_profiles"),
        "gateway/mcp.json" => empty_obj("settings"),
        "gateway/pipeline.json" => empty_obj("settings"),
        "gateway/providers.json" => {
            empty_obj("settings") && empty_obj("keypools") && empty_obj("granted_hosts")
        }
        "gateway/plugins-desired.json" => {
            v.get("plugins")
                .and_then(Value::as_array)
                .is_none_or(|arr| {
                    arr.iter()
                        .all(|p| !p.get("active").and_then(Value::as_bool).unwrap_or(false))
                })
        }
        "gateway/peers-template.json" => empty_arr("peers"),
        "secrets/secrets.enc.json" => empty_obj("entries"),
        _ => false,
    }
}

/// 首次接入已有仓库（`last_synced_commit.is_none()`）时，将本机仍处于“空白默认态”的文件视作与基线一致，
/// 避免新设备首次拉取把空配置误报为三方并发冲突；但若本机确有用户改动，仍严格保留冲突保护。
pub(super) fn effective_base_hashes(
    state: &SyncState,
    local_files: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, String> {
    let mut base = state.base_hashes.clone();
    if state.last_synced_commit.is_none() {
        for (rel, bytes) in local_files {
            if !base.contains_key(rel) && is_empty_default_local_file(rel, bytes) {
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
            if k.as_str() == "local/desktop-prefs.json" && !sync_cfg.sync_desktop_prefs {
                return false;
            }
            if k.starts_with("local/agents-md/") && !sync_cfg.sync_agents_md {
                return false;
            }
            if k.as_str() == "gateway/peers-template.json" && !sync_cfg.sync_peers_template {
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
