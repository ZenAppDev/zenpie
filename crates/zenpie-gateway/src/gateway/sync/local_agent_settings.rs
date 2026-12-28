use std::fs;
use std::path::Path;

use zenpie_x::json::{Map, Value};
use zenpie_x::sync::{PathContext, SyncError, canonical_json_bytes, sanitize_value_paths};
use zenpie_x::{atomic_write, atomic_write_restricted};

use crate::gateway::Shared;
use crate::gateway::remote_agent::{
    agent_settings_path, read_agent_settings_map, resolve_skills_plugin_id_from_disk,
};

pub(super) const AGENT_SETTINGS_PATH: &str = "local/agent-settings.json";
pub(super) const UPDATE_PREFS_PATH: &str = "local/update-prefs.json";

const UPDATE_PREFS_FIELDS: &[&str] = &[
    "auto_check",
    "auto_download",
    "auto_apply_when_idle",
    "auto_update_plugins",
    "auto_update_skills",
    "channel",
];

pub(super) fn read_json_obj(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    match zenpie_x::json::from_str::<Value>(&raw).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub(super) fn parse_json_slice(bytes: &[u8], rel: &str) -> Result<Value, SyncError> {
    zenpie_x::json::from_slice(bytes)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))
}

pub(super) fn copy_fields(
    dst: &mut Map<String, Value>,
    src: Option<&Map<String, Value>>,
    keys: &[&str],
    remove_missing: bool,
) {
    for &key in keys {
        match src.and_then(|m| m.get(key)) {
            Some(v) => {
                dst.insert(key.to_string(), v.clone());
            }
            None if remove_missing => {
                dst.remove(key);
            }
            None => {}
        }
    }
}

fn skills_plugin_id(s: &Shared) -> Option<String> {
    resolve_skills_plugin_id_from_disk(s)
}

fn is_non_empty_obj(v: &Value) -> bool {
    v.as_object().is_some_and(|m| !m.is_empty())
}

pub(super) fn export_update_prefs(s: &Shared) -> Option<Vec<u8>> {
    let map = read_json_obj(&s.dirs.update_prefs_path())?;
    let mut safe = Map::new();
    copy_fields(&mut safe, Some(&map), UPDATE_PREFS_FIELDS, false);
    (!safe.is_empty()).then(|| canonical_json_bytes(&Value::Object(safe)))
}

pub(super) fn export_agent_settings(
    s: &Shared,
    path_ctx: &PathContext,
) -> Result<Option<Vec<u8>>, SyncError> {
    let Some(map) = read_json_obj(&agent_settings_path(s)) else {
        return Ok(None);
    };
    let skills_pid = skills_plugin_id(s);
    let filtered: Map<String, Value> = map
        .into_iter()
        .filter(|(pid, modules)| {
            Some(pid.as_str()) != skills_pid.as_deref() && is_non_empty_obj(modules)
        })
        .collect();
    if filtered.is_empty() {
        return Ok(None);
    }
    Ok(Some(canonical_json_bytes(&sanitize_value_paths(
        &Value::Object(filtered),
        path_ctx,
    )?)))
}

pub(super) fn import_update_prefs(s: &Shared, bytes: &[u8]) -> Result<(), SyncError> {
    let val = parse_json_slice(bytes, UPDATE_PREFS_PATH)?;
    let path = s.dirs.update_prefs_path();
    let mut current = read_json_obj(&path).unwrap_or_default();
    if let Some(src) = val.as_object() {
        copy_fields(&mut current, Some(src), UPDATE_PREFS_FIELDS, true);
    }
    atomic_write(&path, &canonical_json_bytes(&Value::Object(current)))
        .map_err(|e| SyncError::Io(e.to_string()))
}

pub(super) fn import_agent_settings(s: &Shared, bytes: &[u8]) -> Result<(), SyncError> {
    let val = parse_json_slice(bytes, AGENT_SETTINGS_PATH)?;
    let Some(src) = val.as_object() else {
        return Err(SyncError::Invalid(format!(
            "{AGENT_SETTINGS_PATH} 必须是 JSON 对象"
        )));
    };
    let skills_pid = skills_plugin_id(s);
    let mut current = read_agent_settings_map(s).unwrap_or_default();
    let mut changed = false;
    for (pid, modules) in src {
        if Some(pid.as_str()) != skills_pid.as_deref() && is_non_empty_obj(modules) {
            current.insert(pid.clone(), modules.clone());
            changed = true;
        }
    }
    if changed {
        atomic_write_restricted(
            &agent_settings_path(s),
            &canonical_json_bytes(&Value::Object(current)),
        )
        .map_err(|e| SyncError::Io(e.to_string()))?;
        if let Some(host) = &s.local_host {
            host.reload_settings_from_disk();
        }
    }
    Ok(())
}

pub(super) fn has_agent_plugin_settings(s: &Shared) -> bool {
    let skills_pid = skills_plugin_id(s);
    read_json_obj(&agent_settings_path(s)).is_some_and(|map| {
        map.iter().any(|(pid, modules)| {
            Some(pid.as_str()) != skills_pid.as_deref() && is_non_empty_obj(modules)
        })
    })
}

pub(super) fn is_default_desktop_prefs(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    obj.iter().all(|(k, val)| match k.as_str() {
        "schema_version" => val.as_u64().is_some_and(|n| n <= 2),
        "theme_preset" => matches!(
            val.as_str(),
            Some("google_blue" | "google_light" | "graphite_light")
        ),
        "appearance_mode" => val.as_str() == Some("light"),
        "accent" => true,
        "text_scale" => val.as_f64().is_some_and(|n| (n - 1.0).abs() < 1e-6),
        "close_to_tray" => val.as_bool() == Some(true),
        "reduce_motion" | "hide_accounts" | "sidebar_collapsed" => val.as_bool() == Some(false),
        "plugin_section" => val.as_str() == Some("installed"),
        "installed_plugin_category" | "marketplace_plugin_category" => val.as_str() == Some("all"),
        "last_page" => val.as_str() == Some("overview"),
        "last_scope" => val.as_str() == Some("local"),
        "selections" | "filters" => val.as_object().is_some_and(Map::is_empty),
        "quota_provider_order" | "hidden_quota_providers" => {
            val.as_array().is_some_and(Vec::is_empty)
        }
        _ => false,
    })
}

pub(super) fn is_default_update_prefs(v: &Value) -> bool {
    v.as_object().is_some_and(|obj| {
        obj.iter().all(|(k, val)| match k.as_str() {
            "auto_check"
            | "auto_download"
            | "auto_apply_when_idle"
            | "auto_update_plugins"
            | "auto_update_skills" => val.as_bool() == Some(true),
            "channel" => val.as_str() == Some("stable"),
            _ => false,
        })
    })
}
