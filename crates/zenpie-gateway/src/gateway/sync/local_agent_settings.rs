use std::fs;

use serde_json::Value;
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
    "channel",
];

fn skills_plugin_id(s: &Shared) -> Option<String> {
    resolve_skills_plugin_id_from_disk(s)
}

pub(super) fn export_update_prefs(s: &Shared) -> Option<Vec<u8>> {
    let update_path = s.dirs.update_prefs_path();
    let raw = fs::read_to_string(&update_path).ok()?;
    let Value::Object(map) = zenpie_x::json::from_str::<Value>(&raw).ok()? else {
        return None;
    };
    let mut safe = serde_json::Map::new();
    for key in UPDATE_PREFS_FIELDS {
        if let Some(v) = map.get(*key) {
            safe.insert((*key).to_string(), v.clone());
        }
    }
    (!safe.is_empty()).then(|| canonical_json_bytes(&Value::Object(safe)))
}

pub(super) fn export_agent_settings(
    s: &Shared,
    path_ctx: &PathContext,
) -> Result<Option<Vec<u8>>, SyncError> {
    let Ok(raw) = fs::read_to_string(agent_settings_path(s)) else {
        return Ok(None);
    };
    let Ok(Value::Object(map)) = zenpie_x::json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let skills_pid = skills_plugin_id(s);
    let mut filtered = serde_json::Map::new();
    for (pid, modules) in map {
        if Some(pid.as_str()) == skills_pid.as_deref() {
            continue;
        }
        if modules.as_object().is_some_and(|m| !m.is_empty()) {
            filtered.insert(pid, modules);
        }
    }
    if filtered.is_empty() {
        return Ok(None);
    }
    let clean = sanitize_value_paths(&Value::Object(filtered), path_ctx)?;
    Ok(Some(canonical_json_bytes(&clean)))
}

pub(super) fn import_update_prefs(s: &Shared, bytes: &[u8]) -> Result<(), SyncError> {
    let rel = UPDATE_PREFS_PATH;
    let val: Value = zenpie_x::json::from_slice(bytes)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
    let update_path = s.dirs.update_prefs_path();
    let mut current = fs::read_to_string(&update_path)
        .ok()
        .and_then(|t| zenpie_x::json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(src) = val.as_object() {
        for key in UPDATE_PREFS_FIELDS {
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
    atomic_write(&update_path, &canonical_json_bytes(&Value::Object(current)))
        .map_err(|e| SyncError::Io(e.to_string()))
}

pub(super) fn import_agent_settings(s: &Shared, bytes: &[u8]) -> Result<(), SyncError> {
    let rel = AGENT_SETTINGS_PATH;
    let val: Value = zenpie_x::json::from_slice(bytes)
        .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
    let Some(src) = val.as_object() else {
        return Err(SyncError::Invalid(format!("{rel} 必须是 JSON 对象")));
    };
    let skills_pid = skills_plugin_id(s);
    let mut current = read_agent_settings_map(s).unwrap_or_default();
    let mut changed = false;
    for (pid, modules) in src {
        if Some(pid.as_str()) == skills_pid.as_deref() {
            continue;
        }
        if let Some(modules_obj) = modules.as_object()
            && !modules_obj.is_empty()
        {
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
    }
    Ok(())
}

pub(super) fn has_agent_plugin_settings(s: &Shared) -> bool {
    let skills_pid = skills_plugin_id(s);
    fs::read_to_string(agent_settings_path(s))
        .ok()
        .and_then(|raw| zenpie_x::json::from_str::<Value>(&raw).ok())
        .is_some_and(|v| {
            v.as_object().is_some_and(|map| {
                map.iter().any(|(pid, modules)| {
                    Some(pid.as_str()) != skills_pid.as_deref()
                        && modules.as_object().is_some_and(|m| !m.is_empty())
                })
            })
        })
}

pub(super) fn is_default_desktop_prefs(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let empty_obj = |k: &str| {
        obj.get(k)
            .and_then(Value::as_object)
            .is_some_and(|m| m.is_empty())
    };
    let empty_arr = |k: &str| {
        obj.get(k)
            .and_then(Value::as_array)
            .is_some_and(|a| a.is_empty())
    };
    obj.iter().all(|(k, val)| match k.as_str() {
        "schema_version" => val.as_u64().is_some_and(|v| v <= 2),
        "theme_preset" => matches!(
            val.as_str(),
            Some("google_blue" | "google_light" | "graphite_light")
        ),
        "appearance_mode" => val.as_str() == Some("light"),
        "accent" => true,
        "ui_font" | "mono_font" => val.is_null(),
        "text_scale" => val.as_f64().is_some_and(|n| (n - 1.0).abs() < 1e-6),
        "close_to_tray" => val.as_bool() == Some(true),
        "reduce_motion" | "hide_accounts" | "sidebar_collapsed" => val.as_bool() == Some(false),
        "plugin_section" => val.as_str() == Some("installed"),
        "installed_plugin_category" | "marketplace_plugin_category" => val.as_str() == Some("all"),
        "last_page" => val.as_str() == Some("overview"),
        "last_scope" => val.as_str() == Some("local"),
        "selections" => empty_obj("selections"),
        "filters" => empty_obj("filters"),
        "quota_provider_order" => empty_arr("quota_provider_order"),
        "hidden_quota_providers" => empty_arr("hidden_quota_providers"),
        _ => false,
    })
}

pub(super) fn is_default_update_prefs(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    obj.iter().all(|(k, val)| match k.as_str() {
        "auto_check" | "auto_apply_when_idle" | "auto_update_plugins" => {
            val.as_bool() == Some(true)
        }
        "auto_download" => val.as_bool() == Some(false),
        "channel" => val.as_str() == Some("stable"),
        _ => false,
    })
}
